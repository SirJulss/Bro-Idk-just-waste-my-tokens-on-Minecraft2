//! The meadow is a view of Heimat's edited voxels. Its worker lists never enter
//! the mesh cache, the shadow geometry or the simulation.
// The old shell and its density curve remain available to the software
// studies and the regression workload. The live path only uses the wood,
// colour rules and the optional block comparison.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "reference shell for CPU comparisons")
)]
pub(super) mod canopy;
pub(super) mod foliage;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "leaf counts for CPU comparisons")
)]
pub(super) mod grove;
mod placement;
mod ring;

use super::{failure, worlds::World};
use crate::{Failure, settings::PlantSettings, stage::Engine};
use cp_render::{
    gpu::GpuContext,
    voxel::{PlantRect, VoxelRenderer},
};
use placement::{Rules, build};
use ring::Ring;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shapes {
    sway: f32,
    short: Vec<Ribbon>,
    bushy: Vec<Ribbon>,
    tall: Vec<Ribbon>,
    white: Vec<Ribbon>,
    yellow: Vec<Ribbon>,
    pink: Vec<Ribbon>,
    foxglove: Vec<Ribbon>,
    fern: Vec<Ribbon>,
    fringe: Vec<Ribbon>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ribbon {
    base: [f32; 3],
    width: [f32; 3],
    rise: [f32; 3],
    taper: f32,
    rgb: [f32; 3],
    window: [f32; 4],
    #[serde(default)]
    texture: Texture,
}

// Stored in PlantRect.colour.w, decoded by fs_plant.
#[derive(Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Texture {
    #[default]
    Blade = 0,
    Flower = 1,
    Bell = 2,
    Buttercup = 3,
    Clover = 4,
    Fern = 5,
    Stem = 6,
}

fn table(source: &str) -> Result<(Vec<PlantRect>, u32), Failure> {
    let shapes: Shapes = toml::from_str(source).map_err(failure)?;
    if !(0.0..=0.5).contains(&shapes.sway) {
        return Err(failure("invalid blade sway"));
    }
    let rows = [
        shapes.short,
        shapes.bushy,
        shapes.tall,
        shapes.white,
        shapes.yellow,
        shapes.pink,
        shapes.foxglove,
        shapes.fern,
        shapes.fringe,
    ];
    let stride = rows[0].len();
    if !(1..=16).contains(&stride) || rows.iter().any(|row| row.len() != stride) {
        return Err(failure(
            "plant shapes require equal counts of 1 to 16 ribbons",
        ));
    }
    let mut rects = Vec::with_capacity(rows.len() * stride);
    for row in rows {
        for r in row {
            if !r
                .base
                .into_iter()
                .chain(r.width)
                .chain(r.rise)
                .all(|x| (-1.0..=1.0).contains(&x))
                || !(0.0..=2.0).contains(&r.taper)
                || !r.rgb.iter().all(|v| (0.0..=1.0).contains(v))
                || !r.window.iter().all(|v| (0.0..=1.0).contains(v))
            {
                return Err(failure("invalid plant ribbon"));
            }
            let extend = |[x, y, z]: [f32; 3], w| [x, y, z, w];
            let green = matches!(r.texture, Texture::Blade | Texture::Fern | Texture::Stem);
            rects.push(PlantRect {
                root: extend(r.base, r.taper),
                across: extend(r.width, shapes.sway),
                along: extend(r.rise, f32::from(green)),
                colour: extend(r.rgb, r.texture as u8 as f32),
                window: r.window,
            });
        }
    }
    Ok((rects, stride as u32))
}

/// The pipeline and content are prepared at startup because the menu can
/// switch tiers during play. Only enabled tiers get a ring or schedule work.
pub(super) struct Meadow {
    rules: Arc<Rules>,
    jobs: cp_jobs::JobSpawner,
    settings: Option<PlantSettings>,
    pub(super) ring: Option<Ring>,
}

impl Meadow {
    pub(super) fn load(
        engine: &Engine,
        world: &World,
        renderer: &mut VoxelRenderer,
        gpu: &GpuContext,
    ) -> Result<Self, Failure> {
        let path = engine
            .assets
            .packs()
            .iter()
            .map(|dir| dir.join("plants/shapes.toml"))
            .find(|path| path.is_file())
            .ok_or_else(|| failure("missing plants/shapes.toml"))?;
        let (rects, stride) = table(&std::fs::read_to_string(&path).map_err(failure)?)
            .map_err(|e| failure(format!("{}: {e}", path.display())))?;
        let rules = Arc::new(Rules::load(engine, world)?);
        renderer
            .prepare_plants(gpu, &rects, stride)
            .map_err(failure)?;
        Ok(Self {
            rules,
            jobs: engine.jobs.spawner(),
            settings: None,
            ring: None,
        })
    }

    pub(super) fn configure(&mut self, settings: Option<PlantSettings>) {
        if self.settings != settings {
            self.ring = settings
                .map(|s| Ring::new(self.jobs.clone(), self.rules.clone(), s.radius_m, s.density));
            self.settings = settings;
        }
    }

    pub(super) fn upload(
        &mut self,
        renderer: &mut VoxelRenderer,
        gpu: &GpuContext,
        home: &World,
        time: f32,
    ) -> Result<(), Failure> {
        if let (Some(ring), Some(settings)) = (&mut self.ring, self.settings) {
            let list = ring.take_changed().then(|| ring.instances());
            renderer
                .update_plants(gpu, home.object, settings.radius_m, time, list)
                .map_err(failure)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shapes_have_complete_rows_and_finite_coordinates() {
        let source = include_str!("../../../../content/base/plants/shapes.toml");
        let (rows, stride) = table(source).unwrap();
        assert_eq!(rows.len(), 9 * stride as usize);
        assert!(
            rows.chunks_exact(stride as usize)
                .take(3)
                .all(|row| row.iter().all(|r| r.along[3] == 1.))
        );
        let invalid = source.replacen("taper = 0.7,", "taper = nan,", 1);
        assert!(toml::from_str::<Shapes>(&invalid).is_ok());
        assert!(table(&invalid).is_err());
    }

    #[test]
    fn meadow_shapes_keep_broad_blades_tilted_heads_and_segmented_fronds() {
        let source = include_str!("../../../../content/base/plants/shapes.toml");
        let data: Shapes = toml::from_str(source).unwrap();
        for tuft in [&data.short, &data.bushy, &data.tall] {
            let roots = tuft.iter().filter(|r| r.base[1] < 0.);
            assert_eq!(roots.clone().count(), 11);
            assert!(
                roots
                    .map(|r| r.width.iter().map(|x| x * x).sum::<f32>().sqrt())
                    .all(|width| (0.04..=0.08).contains(&width))
            );
            assert_eq!(tuft.iter().filter(|r| r.window[1] > 0.).count(), 3);
            for (i, ribbon) in tuft.iter().enumerate() {
                if ribbon.window[3] == 1. {
                    assert!((0.35..=0.70).contains(&(ribbon.base[1] + ribbon.rise[1])));
                    assert!(ribbon.taper >= 0.4);
                } else {
                    let tip = &tuft[i + 1];
                    assert_eq!(tip.rgb, ribbon.rgb);
                    assert_eq!(tip.window[1], ribbon.window[3]);
                    for axis in 0..3 {
                        assert!(
                            (ribbon.base[axis] + ribbon.rise[axis] - tip.base[axis]).abs() < 0.0002
                        );
                        assert!(
                            (ribbon.width[axis] * ribbon.taper - tip.width[axis]).abs() < 0.0002
                        );
                    }
                }
            }
        }
        // Blades over a step are as narrow as the meadow's, of uneven length, and hang down at
        // most a third of the block, most of them much less.
        let width = |r: &Ribbon| r.width.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!(
            data.fringe
                .iter()
                .all(|r| (0.04..=0.08).contains(&width(r)))
        );
        assert!(data.fringe.iter().map(width).sum::<f32>() <= 1.);
        let drop = |r: &Ribbon| -(r.base[1] + r.rise[1]);
        assert!(data.fringe.iter().all(|r| drop(r) <= 0.34));
        let short = data.fringe.iter().filter(|r| drop(r) < 0.2).count();
        assert!(2 * short >= data.fringe.len());
        for (cluster, kind) in [
            (&data.white, Texture::Flower),
            (&data.yellow, Texture::Buttercup),
            (&data.pink, Texture::Clover),
        ] {
            let heads = cluster.iter().filter(|r| r.texture == kind);
            let total = heads.clone().count();
            let tilted = heads
                .filter(|r| r.rise[1] > r.rise[0].hypot(r.rise[2]))
                .count();
            assert!(total >= 2 && tilted * 2 >= total && tilted < total);
        }
        assert!(
            data.foxglove
                .iter()
                .filter(|r| r.texture == Texture::Bell)
                .count()
                >= 7
        );
        let (fronds, remainder) = data.fern.as_chunks::<2>();
        assert!(remainder.is_empty());
        for [start, end] in fronds {
            assert!(start.texture == Texture::Fern && end.texture == Texture::Fern);
            assert!(start.rise[1] > 0. && end.rise[1] < 0.);
            assert_eq!(start.window[3], end.window[1]);
            for axis in 0..3 {
                assert!((start.base[axis] + start.rise[axis] - end.base[axis]).abs() < 0.0002);
            }
        }
    }
}
