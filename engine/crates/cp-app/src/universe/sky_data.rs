//! The post-TAA sky and map share the displayed frame and its unjittered camera.
use super::failure;
use crate::{Failure, scene::stream_glue::default_cache_dir, stage::Engine};
use cp_core::math::DVec3;
use cp_render::{
    gpu::GpuContext,
    map::MapOverlay,
    sky::{MAG_ZERO_FLUX, SkyRenderer, StarVertex},
    wgpu,
};
use cp_universe::{
    CATALOGUE_VERSION, ColorLut, GALAXY_BAKE_VERSION, HOME_POSITION, HOME_SYSTEM_ID, PARSEC,
    SOLAR_CONSTANT, StarCatalogue,
};
use std::{
    io::{Read, Write},
    path::Path,
    sync::OnceLock,
};
/// How far (pc) from the galactic centre, in the plane and perpendicular to it, the closest
/// approach of a ray through the map's galaxy volume may lie for the ray to take the bulge's
/// colour (it falls to 1/e there): the catalogue's bulge, of 500 pc scale, outshines the inner
/// disc out to about 2 kpc in the plane, and everything above the thin disc out to the volume's
/// edge at 5 kpc.
const BULGE_TINT_EXTENT_PC: [f32; 2] = [2000.0, 6000.0];
pub(super) struct Extras {
    pub sky: SkyRenderer,
    pub map: MapOverlay,
    pub stars: Vec<cp_universe::SkyStar>,
}
pub(super) fn star_vertex(s: &cp_universe::SkyStar) -> StarVertex {
    StarVertex {
        offset_pc: (s.direction * (s.distance / PARSEC)).as_vec3().to_array(),
        flux_rgb: s
            .color
            .map(|c| c * MAG_ZERO_FLUX * 10f32.powf(-0.4 * s.magnitude as f32)),
    }
}
impl Extras {
    /// Logical GPU bytes in static sky textures, catalogue, frame and overlay
    /// buffers, and map bins. The three subtotals are disjoint.
    #[must_use]
    pub fn resident_bytes(&self) -> (u64, u64, u64) {
        let (textures, buffers, bins) = self.sky.resident_bytes();
        (textures, buffers + self.map.resident_bytes(), bins)
    }

    pub fn load(g: &GpuContext, e: &Engine, format: wgpu::TextureFormat) -> Result<Self, Failure> {
        let star_worker = std::thread::spawn(|| {
            StarCatalogue::new(cp_universe::HOME_SYSTEM_SEED).observed_sky(
                &HOME_POSITION,
                17.0,
                &ColorLut::new(),
            )
        });
        let mut sky = SkyRenderer::new(g).map_err(failure)?;
        let map = MapOverlay::new(g, format).map_err(failure)?;
        const SIZE: u32 = 1024;
        let dir = default_cache_dir().and_then(|p| p.parent().map(|d| d.join("sky")));
        let path = dir.as_ref().map(|d| {
            d.join(format!(
                "{}-{CATALOGUE_VERSION}-{GALAXY_BAKE_VERSION}-{SIZE}.bin",
                HOME_SYSTEM_ID.0
            ))
        });
        let texels = path
            .as_deref()
            .and_then(|p| read_glow(p, SIZE))
            .unwrap_or_else(|| {
                let rows: Vec<OnceLock<Vec<[f32; 4]>>> =
                    (0..SIZE).map(|_| OnceLock::new()).collect();
                e.jobs.par_for(SIZE as usize, 4, |i| {
                    let mut row = vec![[0.0; 4]; SIZE as usize];
                    cp_universe::bake_sky_rows(
                        &HOME_POSITION,
                        SIZE,
                        i as u32..i as u32 + 1,
                        &mut row,
                    );
                    for p in &mut row {
                        for c in &mut p[..3] {
                            *c *= (4.0 / SOLAR_CONSTANT) as f32
                        }
                    }
                    let _ = rows[i].set(row);
                });
                let texels: Vec<_> = rows
                    .into_iter()
                    .flat_map(|r| r.into_inner().expect("all sky rows baked"))
                    .collect();
                if let Some(p) = path.as_deref() {
                    let _ = write_glow(p, &texels);
                }
                texels
            });
        sky.set_glow(g, SIZE, &texels).map_err(failure)?;
        let mut volume = vec![[0.0; 2]; 256 * 64 * 256];
        cp_universe::bake_volume([256, 64, 256], &mut volume);
        for p in &mut volume {
            p[0] *= (4.0 / SOLAR_CONSTANT) as f32
        }
        sky.set_galaxy_volume(g, [256, 64, 256], &volume)
            .map_err(failure)?;
        // The colour law of bake version 3: a warm bulge in a blue-white disc.
        let rgb = |c: [f64; 3]| c.map(|v| v as f32);
        sky.set_galaxy_tint(
            rgb(cp_universe::galaxy::DISC_COLOR),
            rgb(cp_universe::galaxy::BULGE_COLOR),
            BULGE_TINT_EXTENT_PC,
        );
        let stars = star_worker
            .join()
            .map_err(|_| Failure::new("star catalogue worker failed"))?;
        let vertices: Vec<_> = stars.iter().map(star_vertex).collect();
        sky.set_stars(g, &vertices).map_err(failure)?;
        Ok(Self { sky, map, stars })
    }
    pub fn star_direction(&self, id: cp_core::ids::SystemId) -> Option<DVec3> {
        self.stars.iter().find(|s| s.id == id).map(|s| s.direction)
    }
}
fn read_glow(p: &Path, size: u32) -> Option<Vec<[f32; 4]>> {
    let f = std::fs::File::open(p).ok()?;
    let len = u64::from(size).pow(2) * 16;
    if f.metadata().ok()?.len() != len {
        return None;
    }
    let mut bytes = Vec::with_capacity(len as usize);
    f.take(len).read_to_end(&mut bytes).ok()?;
    if bytes.len() != len as usize {
        return None;
    }
    Some(
        bytes
            .as_chunks::<16>()
            .0
            .iter()
            .map(|chunk| {
                core::array::from_fn(|i| {
                    f32::from_le_bytes(chunk[i * 4..i * 4 + 4].try_into().expect("four bytes"))
                })
            })
            .collect(),
    )
}
fn write_glow(p: &Path, data: &[[f32; 4]]) -> std::io::Result<()> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?
    }
    let temp = p.with_extension(format!("{}.tmp", std::process::id()));
    let mut f = std::io::BufWriter::new(
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)?,
    );
    for c in data.iter().flatten() {
        f.write_all(&c.to_le_bytes())?
    }
    f.flush()?;
    drop(f);
    if let Err(err) = std::fs::rename(&temp, p) {
        let _ = std::fs::remove_file(temp);
        return Err(err);
    }
    Ok(())
}
