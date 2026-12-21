//! Face queries shared by the world view, ground maps and vegetation.

use super::{LandSource, Rim};
use crate::{PaletteRole, TREE_MAX_RADIUS};
use cp_core::face::Face;

impl LandSource {
    /// Highest L0 ground, span or fluid top in metres above the reference
    /// plane. Clamp to the last chart column beyond an edge. Excludes trees.
    #[must_use]
    pub fn column_top(&self, face: Face, a: f64, b: f64) -> f64 {
        let r = self.frame.half_edge_i() as i32;
        let index = |v: f64| (v.floor() as i32).clamp(-r, r - 1);
        let column = self
            .column(face, index(a), index(b))
            .expect("clamped chart coordinates are on this face");
        let spans = column.spans.iter().flatten().map(|s| s[1]);
        let water = column.water.iter().flatten().map(|w| w.reach.level_m);
        f64::from(spans.chain(water).fold(column.top_m, i32::max))
    }

    /// L0 ground height in metres above the reference face at chart
    /// coordinates in body metres. Excludes water, trees and detached spans.
    /// The sampled height at a column centre rounds to that column's top.
    #[must_use]
    pub fn surface_height(&self, face: Face, a: f64, b: f64) -> f64 {
        let (p, edge_distance) = self.frame.column_point(face, a, b);
        let h = self.height(0, p);
        if self.def.rim == Rim::Sea && h <= -0.5 && edge_distance > 0. && edge_distance < 1. {
            // A K3 support can replace the last submerged column's top.
            let [x, z] = [a, b].map(|v| v.floor() as i64 + self.frame.offset());
            let top = self.ground(0, face, x, z);
            if self.surface_row(0, face, x, z, top) != top {
                return 0.;
            }
        }
        h
    }

    /// A level, dry clearing near the +Z face centre, in chart metres.
    /// Check the authored site first, then search the 8 m planting grid.
    /// With no suitable meadow in the window, use the central column.
    #[must_use]
    pub fn start_point(&self) -> (Face, f64, f64) {
        *self.spawn.get_or_init(|| {
            let face = Face::PosZ;
            let centre = (face, 0.5, 0.5);
            if !self
                .def
                .landforms
                .iter()
                .any(|f| f.skin.top == PaletteRole::Grass)
            {
                return centre;
            }
            if let Some([u, v, ..]) = self.start_meadow() {
                return (face, u, v);
            }
            let rings = ((self.frame.half_edge_i() - 3).min(4096) / 8) as i32;
            if self.clearing(face, 0, 0, 1) {
                return centre;
            }
            for ring in 1..=rings {
                for k in -ring..ring {
                    for (i, j) in [(k, -ring), (ring, k), (-k, ring), (-ring, -k)] {
                        let (u, v) = (8 * i, 8 * j);
                        if self.clearing(face, u, v, 1) {
                            return (face, f64::from(u) + 0.5, f64::from(v) + 0.5);
                        }
                    }
                }
            }
            centre
        })
    }

    /// Authored site and aim in +Z chart metres, only if the clearing is usable.
    #[must_use]
    pub fn start_meadow(&self) -> Option<[f64; 4]> {
        let site @ [u, v, ..] = self.def.start?;
        self.clearing(Face::PosZ, u, v, 12)
            .then(|| site.map(|k| f64::from(k) + 0.5))
    }

    fn clearing(&self, face: Face, u: i32, v: i32, radius: i32) -> bool {
        let a = f64::from(u) + 0.5;
        let b = f64::from(v) + 0.5;
        let h = self.surface_height(face, a, b);
        if !(4.0..=40.0).contains(&h) {
            return false;
        }
        let top = (h - 0.5).ceil() as i32;
        for i in u - radius..=u + radius {
            for j in v - radius..=v + radius {
                if radius > 1 && (i - u).pow(2) + (j - v).pow(2) > radius * radius {
                    continue;
                }
                let Some(c) = self.column(face, i, j) else {
                    return false;
                };
                if c.top_m != top
                    || c.surface != PaletteRole::Grass
                    || c.water[0].is_some()
                    || c.spans.iter().flatten().any(|s| s[1] > top)
                {
                    return false;
                }
            }
        }
        let margin = if self.has_growth() {
            super::trees::grown::MAX_RADIUS
        } else {
            TREE_MAX_RADIUS
        } + radius;
        let window = |k| [k - margin, k + margin + 1];
        self.trees_in(face, window(u), window(v)).is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        LandDef, LandSource, Pool,
        trials::{HOME, build, heimat},
    };
    use crate::PaletteRole;
    use cp_core::{
        face::Face,
        hash::Rng,
        ids::BlockStateId,
        math::{IAabb, IVec3},
    };
    use cp_voxel::BaseSource;

    #[test]
    fn start_meadow_is_level_and_clear_for_twelve_metres() {
        let src = heimat();
        let (face, a, b) = src.start_point();
        let [x, y, ..] = src.start_meadow().unwrap();
        assert_eq!((face, a, b), (Face::PosZ, x, y));
        let (u, v) = (a.floor() as i32, b.floor() as i32);
        let row = src.column(face, u, v).unwrap().top_m;
        let origin = IVec3::new(u - 12, v - 12, 20480 + row - 1) + IVec3::splat(HOME.grid_offset);
        let mut cells = vec![BlockStateId::AIR; 25 * 25 * 4];
        src.fill(
            0,
            IAabb::from_min_size(origin, IVec3::new(25, 25, 4)),
            &mut cells,
            &|| false,
        )
        .unwrap();
        for i in -12i32..=12 {
            for j in -12i32..=12 {
                if i * i + j * j <= 144 {
                    let index = (12 + i + 25 * 4 * (12 + j)) as usize;
                    assert_eq!(cells[index], src.palette(face).grass, "{i} {j}");
                    assert!((1..4).all(|k| cells[index + 25 * k].is_air()));
                }
            }
        }
        assert!(
            src.trees_in(face, [u - 10, u + 11], [v - 10, v + 11])
                .is_empty()
        );
    }

    #[test]
    fn meadow_looks_across_an_enclosed_lake() {
        let src = heimat();
        let [_, _, x, y] = src.start_meadow().unwrap();
        let column = src.column(Face::PosZ, x as i32, y.floor() as i32).unwrap();
        assert!(column.water[0].is_some());
        // A continuous dry perimeter rules out a connection to the ocean.
        let dry =
            |u, v| src.surface_height(Face::PosZ, f64::from(u) + 0.5, f64::from(v) + 0.5) > 0.5;
        assert!((324.0..1024.).contains(&x) && (-609.0..-81.).contains(&y));
        assert!((324..=1024).all(|u| dry(u, -609) && dry(u, -81)));
        assert!((-609..=-81).all(|v| dry(324, v) && dry(1024, v)));
    }

    #[test]
    fn queries_track_the_same_l0_columns_on_both_sources() {
        let src = heimat();
        let view = src.cover_from_three();
        let mut rng = Rng::new(1, 42);
        assert_eq!(src.identity().key, LandSource::KEY);
        assert_eq!(src.deepest_open_ground(), 0.);
        for face in Face::ALL {
            assert_eq!(
                src.palettes().faces[face.index()].grass,
                src.palette(face).grass
            );
            for i in 0..96 {
                let mut coord = || rng.range_f64(-20480., 20480.).floor() as i32;
                let u = [coord(), -20480, 20479][i % 3];
                let v = coord();
                let c = src.column(face, u, v).unwrap();
                let (a, b) = (f64::from(u) + 0.5, f64::from(v) + 0.5);
                let h = src.surface_height(face, a, b);
                assert_eq!((h - 0.5).ceil() as i32, c.top_m);
                assert_eq!(view.surface_height(face, a, b), h);
                assert_eq!(src.tint(face, a, b), view.tint(face, a, b));
            }
        }
        let mut dry = LandDef::default();
        dry.macro_form.datum = -180.;
        let dry = build(12, HOME, dry);
        assert_eq!(dry.water_level(Face::PosY, 20., 60.), None);
        assert!(dry.deepest_open_ground() <= dry.surface_height(Face::PosY, 20., 60.));
    }

    #[test]
    fn ground_map_climate_and_crowns_follow_the_land() {
        let src = heimat();
        let mut rng = Rng::new(8, 41);
        let mut found = [false; 4];
        for i in 0..4096 {
            let a = rng.range_f64(-20480., 20480.);
            let b = rng.range_f64(-20480., 20480.);
            let [dry, canopy, alpine, alpha] = src.tint(Face::ALL[i % 6], a, b);
            assert_eq!(alpha, 255);
            found[0] |= dry > 160;
            found[1] |= dry < 96;
            found[2] |= canopy > 128;
            found[3] |= alpine > 200;
            let seam = src.tint(Face::PosX, 20485., b);
            assert_eq!(seam, src.tint(Face::PosY, b, 20485.));
            assert_eq!(seam[1], 0);
        }
        assert_eq!(found, [true; 4]);
    }

    #[test]
    fn start_has_dry_ground_and_headroom_even_with_a_central_pool() {
        let src = heimat();
        let mut def = LandDef {
            start: Some([1, 1, 2, 1]),
            rim: super::Rim::Sea,
            ..LandDef::default()
        };
        def.macro_form.datum = 20.;
        def.landforms[0].skin.top = PaletteRole::Grass;
        def.pools.push(Pool {
            face: Face::PosZ,
            u: [-72, 72],
            v: [-72, 72],
            level_m: 1200,
        });
        let flooded = build(14159, HOME, def);
        assert_eq!(flooded.start_meadow(), None);
        assert_eq!(flooded.water_level(Face::PosZ, 0.5, 0.5), Some(1200));
        assert_eq!(flooded.water_level(Face::PosZ, 72., 0.5), Some(0));
        for land in [src, flooded] {
            let (face, a, b) = land.start_point();
            assert_eq!(face, Face::PosZ);
            assert_eq!(land.cover_from_three().start_point(), (face, a, b));
            let (u, v) = (a.floor() as i32, b.floor() as i32);
            let col = land.column(face, u, v).unwrap();
            assert_eq!(col.surface, PaletteRole::Grass);
            assert!(col.water[0].is_none());
            let pos = IVec3::new(u, v, 20480 + col.top_m - 1) + IVec3::splat(HOME.grid_offset);
            let mut cells = [BlockStateId::AIR; 3];
            land.fill(
                0,
                IAabb::from_min_size(pos, IVec3::new(1, 1, 3)),
                &mut cells,
                &|| false,
            )
            .unwrap();
            assert_eq!(cells[0], land.palette(face).grass);
            assert!(cells[1].is_air() && cells[2].is_air());
        }
    }

    #[test]
    fn mirror_reports_the_drawn_planes_away_from_the_sea_joint() {
        let src = heimat();
        let view = src.cover_from_three();
        for source in [&src, &view] {
            let mirror = source
                .far_mirror()
                .expect("offset moves the far negative faces");
            for level in 0..=HOME.root_level() {
                let k = -((20480 - HOME.grid_offset) >> level) - 2;
                let expected = view.plane(level, i64::from(k)) + f64::from(HOME.grid_offset);
                assert_eq!(f64::from(mirror.place(level, k << level)), expected);
            }
        }
    }
}
