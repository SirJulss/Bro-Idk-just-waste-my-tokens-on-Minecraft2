//! The coasts of the covered far levels against the level-0 world (UNIVERSUM.md L29).
use super::*;
use crate::palette::numbered_palette;
use cp_voxel::region_volume;

/// Columns per axis of a surveyed window and samples of the fine ground per axis of a column.
const COLUMNS: i64 = 64;
const SAMPLES: i64 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ground {
    Sea,
    Beach,
    Land,
}

/// The top cells that `source` draws in the window of `face` from the column `start` on, rows
/// along the face's first axis.
fn drawn(source: &CubeHillsSource, level: u8, face: Face, start: [i64; 2]) -> Vec<Ground> {
    let palette = numbered_palette();
    let reference = source.frame.reference(face);
    let rows = [-600, 1400].map(|t| (reference + t).div_euclid(1 << level));
    let lo = CubeFrame::to_lattice(face, [start[0], rows[0], start[1]]);
    let last = [start[0] + COLUMNS - 1, rows[1], start[1] + COLUMNS - 1];
    let hi = CubeFrame::to_lattice(face, last);
    let min: [i64; 3] = core::array::from_fn(|k| lo[k].min(hi[k]));
    let max: [i64; 3] = core::array::from_fn(|k| lo[k].max(hi[k]) + 1);
    let region = IAabb::new(min.map(|v| v as i32).into(), max.map(|v| v as i32).into());
    let mut cells = vec![BlockStateId::UNCHANGED; region_volume(region)];
    source.fill(level, region, &mut cells, &|| false).unwrap();
    let region = checked_request(level, region, &cells);
    let top = |i: i64| {
        let (x, z) = (start[0] + i % COLUMNS, start[1] + i / COLUMNS);
        let state = (rows[0]..=rows[1]).rev().find_map(|h| {
            let [x, y, z] = CubeFrame::to_lattice(face, [x, h, z]);
            Some(cells[region.index(x, y, z)]).filter(|state| !state.is_air())
        });
        let state = state.expect("every column has ground or water");
        if state == palette.water {
            Ground::Sea
        } else if state == palette.sand || state == palette.gravel {
            Ground::Beach
        } else {
            Ground::Land
        }
    };
    (0..COLUMNS * COLUMNS).map(top).collect()
}

/// The steps between sea and no sea from one column to the next along both axes.
fn coast_length(sea: &[bool]) -> usize {
    let width = COLUMNS as usize;
    let along = sea.chunks(width).flat_map(|row| row.windows(2));
    let along = along.filter(|pair| pair[0] != pair[1]).count();
    let across = sea.iter().zip(&sea[width..]);
    along + across.filter(|(a, b)| a != b).count()
}

/// A covered cell stands over every fine column it touches, but it is land, beach or sea as the
/// fine world is there: taking its highest ground for its kind made the land grow by 13 to 25 %
/// of a face on levels 8 and 9, tore the coasts into specks and lost the beaches.
#[test]
#[allow(clippy::print_stdout)]
fn far_coasts_follow_the_fine_world() {
    let base = super::tests::heimat(false);
    let covered = base.covered();
    let offset = base.frame.offset();
    let cells = f64::from((COLUMNS * COLUMNS) as i32);
    for level in FAR_CANOPY_MIN_LEVEL..=covered.cover_through {
        let (mut beaches, mut fine_beaches) = (0.0, 0.0);
        // Windows around places with a coast; from level 9 on one window spans most of a face.
        for (face, at) in [
            (Face::PosZ, [9000, 6000]),
            (Face::NegZ, [3000, 2000]),
            (Face::PosX, [-6000, 0]),
        ] {
            let edge = base.frame.half_edge_i() >> level;
            let start = at.map(|v: i64| {
                let reach = edge - COLUMNS / 2 - 1;
                (offset >> level) + (v >> level).clamp(-reach, reach) - COLUMNS / 2
            });
            let cover = drawn(&covered, level, face, start);
            // The shares of sea and beach in the fine world under every drawn cell.
            let fine: Vec<[f64; 2]> = (0..COLUMNS * COLUMNS)
                .map(|i| {
                    let a = covered.drawn_span(level, start[0] + i % COLUMNS);
                    let b = covered.drawn_span(level, start[1] + i / COLUMNS);
                    let at = |(from, to): (f64, f64), k: i64| {
                        from + (to - from) * (k as f64 + 0.5) / SAMPLES as f64
                    };
                    let mut shares = [0.0; 2];
                    for k in 0..SAMPLES * SAMPLES {
                        let (a, b) = (at(a, k % SAMPLES), at(b, k / SAMPLES));
                        let (p, delta) = base.frame.column_point(face, a, b);
                        let height = base.field.surface(0, p, delta);
                        let beach = height >= 0.0 && height <= base.field.beach_height(p);
                        shares[0] += f64::from(u8::from(height < 0.0));
                        shares[1] += f64::from(u8::from(beach));
                    }
                    shares.map(|share| share / (SAMPLES * SAMPLES) as f64)
                })
                .collect();
            let sea: Vec<bool> = cover.iter().map(|&g| g == Ground::Sea).collect();
            let fine_sea: Vec<bool> = fine.iter().map(|f| f[0] >= 0.5).collect();
            let share = |sea: &[bool]| sea.iter().filter(|&&s| s).count() as f64 / cells;
            let true_share = fine.iter().map(|f| f[0]).sum::<f64>() / cells;
            let same = sea.iter().zip(&fine_sea).filter(|(a, b)| a == b).count();
            let agree = same as f64 / cells;
            let (length, fine_length) = (coast_length(&sea), coast_length(&fine_sea));
            let found = format!(
                "level {level} {face:?}: sea {:.3} (fine {true_share:.3}), {agree:.3} of the \
                 cells agree, coast {length} (fine {fine_length})",
                share(&sea)
            );
            println!("{found}");
            // Levels 8 and 9 drop the detail of the field: small islands and bays are missing.
            let (off, least) = if level < 8 {
                (0.01, 0.94)
            } else {
                (0.05, 0.85)
            };
            assert!((share(&sea) - true_share).abs() < off, "{found}");
            assert!(agree > least, "{found}");
            assert!(length <= fine_length, "{found}");
            beaches += cover.iter().filter(|&&g| g == Ground::Beach).count() as f64;
            fine_beaches += fine.iter().map(|f| f[1]).sum::<f64>();
        }
        let ratio = beaches / fine_beaches;
        println!("level {level}: beaches {ratio:.2} of the fine world's");
        assert!((0.75..1.35).contains(&ratio), "level {level}: {ratio:.2}");
    }
}
