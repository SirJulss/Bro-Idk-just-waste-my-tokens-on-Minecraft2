//! Positioned file I/O (STREAMING.md §7.9): every read and write names its byte offset.
//!
//! Positioned calls never depend on a file cursor, so they need no lock around the I/O and no
//! memory mapping (no `memmap2`, no unsafe code). They do not make one handle concurrent,
//! though. On Windows the I/O manager serialises every read and write on a handle opened without
//! `FILE_FLAG_OVERLAPPED`, which `std::fs` never sets: threads sharing one [`File`] take turns,
//! and a read waits for a write in flight on the same handle (measured on the baseline machine:
//! a 4 KiB read behind a 4 MiB write took about 1 ms instead of about 1 us). The pack store
//! therefore never lets a get share a handle with the writer or with another get (`pack.rs`).
//! On Windows `seek_read` and `seek_write` also move the cursor as a side effect; the only
//! cursor-based reads of this crate, the scan of an unsealed pack, seek first, so that is
//! harmless.

use std::fs::File;
use std::io;

#[cfg(not(any(unix, windows)))]
compile_error!("cp-save's pack store needs positioned file I/O (Unix or Windows)");

/// Reads exactly `buf.len()` bytes starting at byte `offset` of `file`.
///
/// Fails with [`io::ErrorKind::UnexpectedEof`] when the file ends before `buf` is full.
#[cfg(unix)]
pub(crate) fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
}

/// Writes all of `buf` starting at byte `offset` of `file`.
#[cfg(unix)]
pub(crate) fn write_all_at(file: &File, buf: &[u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, buf, offset)
}

/// `ERROR_HANDLE_EOF`: a positioned read that starts at or beyond the end of the file.
#[cfg(windows)]
const ERROR_HANDLE_EOF: i32 = 38;

/// Reads exactly `buf.len()` bytes starting at byte `offset` of `file`.
///
/// Fails with [`io::ErrorKind::UnexpectedEof`] when the file ends before `buf` is full.
#[cfg(windows)]
pub(crate) fn read_exact_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        match file.seek_read(buf, offset) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(read) => {
                buf = &mut buf[read..];
                offset += read as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.raw_os_error() == Some(ERROR_HANDLE_EOF) => {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Writes all of `buf` starting at byte `offset` of `file`.
#[cfg(windows)]
pub(crate) fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        match file.seek_write(buf, offset) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => {
                buf = &buf[written..];
                offset += written as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;

    #[test]
    fn positioned_writes_and_reads_ignore_the_cursor() {
        let path = std::env::temp_dir().join(format!("cp-save-io-{}.bin", std::process::id()));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        write_all_at(&file, b"world", 6).unwrap();
        write_all_at(&file, b"hello ", 0).unwrap();
        let mut buf = [0_u8; 11];
        read_exact_at(&file, &mut buf, 0).unwrap();
        assert_eq!(&buf, b"hello world");
        let mut tail = [0_u8; 5];
        read_exact_at(&file, &mut tail, 6).unwrap();
        assert_eq!(&tail, b"world");
        // Reading past the end is an UnexpectedEof, never a short success.
        let mut beyond = [0_u8; 4];
        let error = read_exact_at(&file, &mut beyond, 9).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        let error = read_exact_at(&file, &mut beyond, 100).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        drop(file);
        std::fs::remove_file(&path).unwrap();
    }
}
