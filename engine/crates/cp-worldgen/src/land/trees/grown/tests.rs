use super::*;
use crate::{
    land::trials::{HOME, build, heimat},
    palette::numbered_palette,
};
use cp_core::{coords::LodKey, math::IAabb};
use cp_voxel::{BaseSource, NodeClass, region_index, region_volume};
use std::collections::BTreeSet;

fn shape() -> LandSource {
    let mut def = super::super::tests::woods(1.).definition().clone();
    def.landforms[0].key = "yellow_plain".into();
    def.forest = heimat().def.forest;
    build(14159, HOME, def)
}

#[test]
#[allow(clippy::print_stdout)]
fn review_poses_never_gain_sites_in_any_hectare() {
    let src = heimat();
    let mut def = src.definition().clone();
    def.forest = None;
    let old = build(14159, HOME, def);
    let f = Face::PosZ;
    for (name, x, z) in [
        ("start", 789, -755),
        ("valley", -894, 2616),
        ("pass", -2438, 1732),
        ("cliff", 630, -449),
    ] {
        let w = |k| [k - 200, k + 200];
        let mut before = [0; 16];
        let mut after = [0; 16];
        let hectare = |p: IVec3| {
            ((p.x - HOME.grid_offset - x + 200) / 100
                + 4 * ((p.y - HOME.grid_offset - z + 200) / 100)) as usize
        };
        let mut kinds = [0; 5];
        for t in old.trees_in(f, w(x), w(z)) {
            before[hectare(t.base)] += 1;
        }
        for t in src.grown_trees_in(f, w(x), w(z)) {
            after[hectare(t.root)] += 1;
            kinds[t.kind] += 1;
        }
        println!(
            "{name} 16 ha, sites {} -> {}, by species {kinds:?}",
            before.iter().sum::<i32>(),
            after.iter().sum::<i32>()
        );
        for i in 0..16 {
            assert!(after[i] <= before[i]);
        }
    }
}

#[test]
fn the_pass_contains_different_stands_at_both_scales() {
    let src = heimat();
    let face = Face::PosZ;
    let mut groups = [0; 3];
    for i in -3..=3 {
        for j in -2..=6 {
            let x = -2464 + i * 64;
            let z = 1760 + j * 64;
            let trees = src.grown_trees_in(face, [x - 32, x + 32], [z - 32, z + 32]);
            if trees.len() < 32 {
                continue;
            }
            let key = src.canopy_tint(face, f64::from(x), f64::from(z))[3];
            for (kind, expected) in [246, 238, 248].into_iter().enumerate() {
                if key == expected
                    && trees.iter().filter(|t| t.kind == kind).count() * 2 > trees.len()
                {
                    groups[kind] += 1;
                }
            }
        }
    }
    assert!(
        groups.into_iter().all(|n| n >= 2),
        "oak, spruce, birch: {groups:?}"
    );
}

#[test]
fn sheltered_roots_agree_across_partial_planting_cells() {
    let src = heimat();
    let f = Face::PosZ;
    let x = -3850;
    let z = 3950;
    let whole = src.grown_trees_in(f, [x, x + 100], [z, z + 100]);
    let mut cells = BTreeSet::new();
    assert!(whole.len() > 100);
    for t in &whole {
        let group = [t.root.x, t.root.y].map(|v| v.div_euclid(crate::TREE_GRID));
        assert!(cells.insert(group));
    }
    // A window narrower than a planting cell can see a fallback foot
    // without seeing the original probe, or vice versa.
    for i in x..x + 100 {
        let strip = src.grown_trees_in(f, [i, i + 1], [z, z + 100]);
        let expected: Vec<_> = whole
            .iter()
            .copied()
            .filter(|t| t.root.x == HOME.grid_offset + i)
            .collect();
        assert_eq!(strip, expected);
    }
}

#[test]
fn canopy_markers_and_growth_are_bound_to_the_land_file() {
    let src = shape();
    let f = Face::PosZ;
    let old = super::super::tests::woods(1.);
    assert_eq!(old.canopy_tint(f, 0., 0.)[3], 255);
    assert_eq!(src.canopy_tint(f, 0., 0.)[3], 250);
    let mut def = src.definition().clone();
    def.landforms[0].skin.snow_m = 180;
    let cold = build(14159, HOME, def);
    assert_eq!(cold.canopy_tint(f, 0., 100.)[3], 238);
    let file = include_str!("../../../../content/base/land/heimat.toml");
    let changed = file.replace("influence = 6.8", "influence = 7.2");
    let (def, _) = crate::land::LandDef::from_toml(&changed, HOME).unwrap();
    assert_ne!(heimat().identity(), build(14159, HOME, def).identity());
    for bad in [
        file.replace(
            "autumn_landform = \"yellow_plain\"",
            "autumn_landform = \"unknown\"",
        ),
        file.replace("influence = 6.8", "influence = 0.2"),
        file.replace("crown = \"spire\"", "crown = \"dome\""),
        file.replace("[[trees]]", "[[tree]]"),
    ] {
        assert!(crate::land::LandDef::from_toml(&bad, HOME).is_err());
    }
}

#[test]
fn placements_keep_the_old_density_ceiling_and_match_the_logs_on_every_chart() {
    let src = shape();
    let old = super::super::tests::woods(1.);
    let mut kinds = BTreeSet::new();
    let mut hues = BTreeSet::new();
    let pal = numbered_palette();
    for face in Face::ALL {
        let w = [-196, -4];
        let sites = src.grown_trees_in(face, w, w);
        assert!(sites.len() > 5);
        let before: BTreeSet<_> = old
            .trees_in(face, w, w)
            .iter()
            .map(|t| t.base.to_array())
            .collect();
        let mut large = BTreeSet::new();
        let mut origin = IVec3::splat(HOME.grid_offset - 216);
        let mut size = IVec3::splat(232);
        size[face.axis()] = 42;
        origin[face.axis()] = HOME.grid_offset + if face.is_negative() { -20584 } else { 20540 };
        let region = IAabb::from_min_size(origin, size);
        let mut cells = vec![BlockStateId::AIR; region_volume(region)];
        src.fill(0, region, &mut cells, &|| false).unwrap();
        assert!(!cells.iter().any(|id| {
            [
                pal.leaves,
                pal.leaves_birch,
                pal.leaves_cherry,
                pal.leaves_spruce,
            ]
            .contains(id)
        }));
        for t in sites {
            kinds.insert(t.kind);
            hues.insert(t.hue);
            assert!(std::ptr::eq(
                src.grown_template(t.kind, t.variant).unwrap(),
                t.tree
            ));
            let foot = t.root + face.normal() * t.tree.buried;
            assert!(before.contains(&foot.to_array()));
            assert_eq!(t.autumn, t.kind != 1);
            if t.kind < 2 {
                let group = [face.u_axis(), face.v_axis()].map(|i| foot[i].div_euclid(24));
                assert!(large.insert(group));
            }
            for &b in &t.tree.blocks {
                let d = t.pose.cell(b);
                let p = t.root + face.u_dir() * d.x + face.normal() * d.y + face.v_dir() * d.z;
                let id = cells[region_index(region, p)];
                assert!(
                    [pal.log, pal.log_birch, pal.log_cherry, pal.log_spruce].contains(&id),
                    "{face:?} {p:?} {b:?} {id:?}"
                );
            }
            let key = LodKey::new(0, foot >> 5);
            assert_eq!(src.classify(key), NodeClass::Mixed);
            assert!(!src.subtree_empty(key));
        }
    }
    assert!(kinds.contains(&0) && kinds.contains(&2) && kinds.contains(&4));
    assert_eq!(hues.len(), 3);
}

#[test]
fn each_branch_tip_hands_off_to_a_visible_crown_cell_on_every_chart() {
    let src = shape().cover_from_three();
    for face in Face::ALL {
        let trees = src.grown_trees_in(face, [-180, -32], [-180, -32]);
        let pal = src.palette(face);
        let leaves = [
            pal.leaves,
            pal.leaves_spruce,
            pal.leaves_birch,
            pal.leaves_cherry,
        ];
        let mut area = IAabb::EMPTY;
        let mut tips = Vec::new();
        for site in trees.iter().filter(|t| t.kind != 4) {
            for lump in &site.tree.lumps {
                // The leaf layer uses this same branch end to select its L0 fade.
                let d = site.pose.cell(site.tree.blocks[lump.support]);
                let p = site.root + face.u_dir() * d.x + face.normal() * d.y + face.v_dir() * d.z;
                let tip = p >> 1u32;
                tips.push(tip);
                area = area.union(&IAabb::from_min_size(tip, IVec3::ONE));
            }
        }
        assert!(!tips.is_empty());
        let mut cells = vec![BlockStateId::AIR; region_volume(area)];
        src.fill(1, area, &mut cells, &|| false).unwrap();
        for point in tips {
            let id = cells[region_index(area, point)];
            assert!(leaves.contains(&id), "{face:?} {point:?}: {id:?}");
        }
    }
}

#[test]
fn both_cover_steps_follow_the_posed_tips_and_keep_the_species_height() {
    let src = heimat();
    let forest = src.def.forest.as_ref().unwrap();
    let pal = numbered_palette();
    // Off-centre root. One chart tangent crosses the negative lattice.
    let region = Region::new([-9, -2, -9], [9, 21, 9]);
    let mut cells = vec![BlockStateId::AIR; region.volume()];
    let ids = [
        pal.leaves,
        pal.leaves_spruce,
        pal.leaves_birch,
        pal.leaves_cherry,
        pal.leaves,
    ];
    for (kind, &id) in ids.iter().enumerate() {
        let mut heights = 0.;
        for variant in 0..VARIANTS {
            let tree = src.grown_template(kind, variant).unwrap();
            let top = tree
                .lumps
                .iter()
                .map(|l| l.centre.y + l.radii.y)
                .fold(0., max);
            heights += top - f64::from(tree.buried);
            for face in Face::ALL {
                let local = [1, 1, -2];
                let root = IVec3::from_array(CubeFrame::to_lattice(face, local).map(|k| k as i32));
                let site = GrownTree {
                    root,
                    tree,
                    kind,
                    variant,
                    pose: Pose::at(variant as u64, root).1,
                    hue: 0,
                    autumn: false,
                };
                for level in [1, 2] {
                    cells.fill(BlockStateId::AIR);
                    let mut canvas = Canvas {
                        level,
                        region,
                        out: &mut cells,
                    };
                    site.crowns(face, &pal, &mut canvas, &|_, _, _| true);
                    for l in &tree.lumps {
                        let d = site.pose.cell(tree.blocks[l.support]);
                        let [x, y, z] =
                            std::array::from_fn(|i| (local[i] + i64::from(d[i])) >> level);
                        assert_eq!(canvas.out[region.index(x, y, z)], id);
                    }
                    if level > TREE_RASTER_MAX_LEVEL {
                        close_canopy_columns(&mut canvas, |_, _| 0);
                    }
                    let row = region.extent(0) * region.extent(2);
                    let last = cells
                        .rchunks_exact(row)
                        .position(|r| r.contains(&id))
                        .unwrap();
                    let pitch = 1_i64 << level;
                    let cap = (region.max[1] - last as i64) * pitch - local[1];
                    assert!(
                        (top - cap as f64).abs() <= pitch as f64,
                        "{kind}/{variant} {face:?} L{level} top {top} cap {cap}"
                    );
                }
            }
        }
        // From L3 the continuous cover uses the mean of the same stratum.
        assert!((heights / VARIANTS as f64 - forest.height[kind]).abs() < 1e-10);
    }
}

#[test]
fn far_support_is_snapshot_local_bounded_and_independent_of_fill_order() {
    let plain = heimat();
    assert_eq!(plain.identity().version, 10);
    let covered = plain.cover_from_three();
    let mut uncached = covered.clone();
    uncached.canopy_rows = Default::default();
    let mut bytes = 0;
    for level in 7..=9 {
        for face in Face::ALL {
            let o = HOME.grid_offset >> level;
            let y = covered.ground(level, face, i64::from(o), i64::from(o)) as i32;
            let origin = (face.u_dir() + face.v_dir()) * (o - 6) + face.normal() * y
                - face.normal().abs() * 5;
            let area = IAabb::from_min_size(origin, IVec3::splat(12));
            let mut reference = vec![BlockStateId::AIR; region_volume(area)];
            uncached
                .fill(level, area, &mut reference, &|| false)
                .unwrap();
            for _ in 0..2 {
                let mut actual = vec![BlockStateId::AIR; region_volume(area)];
                covered.fill(level, area, &mut actual, &|| false).unwrap();
                assert_eq!(reference, actual);
            }
        }
        bytes += covered
            .canopy_rows
            .iter()
            .filter(|grid| grid.level == level)
            .flat_map(|grid| &grid.faces)
            .map(|slots| std::mem::size_of_val(&**slots.get().unwrap()))
            .sum::<usize>();
    }
    assert!((1..=3_400_000).contains(&bytes));
    assert!(plain.canopy_rows.is_empty());
}

#[test]
fn distant_canopy_secants_are_identical_across_chart_crops() {
    let src = heimat().cover_from_three();
    for level in 6..=9 {
        let face = Face::PosZ;
        let offset = HOME.grid_offset >> level;
        let x = offset - 5;
        let z = offset + 2;
        let y = src.ground(level, face, i64::from(x), i64::from(z)) as i32;
        let origin = IVec3::new(x, z, y - 4);
        let area = IAabb::from_min_size(origin, IVec3::new(9, 9, 8));
        let mut full = vec![BlockStateId::AIR; region_volume(area)];
        src.fill(level, area, &mut full, &|| false).unwrap();
        for u in 0..9 {
            for v in 0..9 {
                let p = origin + IVec3::new(u, v, 0);
                let column = IAabb::from_min_size(p, IVec3::new(1, 1, 8));
                let mut one = [BlockStateId::AIR; 8];
                src.fill(level, column, &mut one, &|| false).unwrap();
                for (j, id) in one.into_iter().enumerate() {
                    let cell = p + j as i32 * IVec3::Z;
                    assert_eq!(id, full[region_index(area, cell)], "L{level} {cell:?}");
                }
            }
        }
    }
}

#[test]
fn crop_matches_a_larger_fill_and_bounds_contain_the_tallest_wood() {
    let mut def = shape().definition().clone();
    def.landforms[0].skin.snow_m = 180;
    let src = build(14159, HOME, def).cover_from_three();
    let face = Face::PosZ;
    let trees = src.grown_trees_in(face, [-400, 400], [20, 380]);
    assert!(trees.iter().all(|t| t.kind == 1 && !t.autumn));
    let tree = trees
        .iter()
        .max_by_key(|t| t.tree.blocks.iter().map(|b| b.y).max())
        .unwrap();
    let pal = src.palette(face);
    for l in 0..=4 {
        let region =
            IAabb::from_min_size((tree.root >> l) - IVec3::splat(9), IVec3::new(18, 18, 47));
        let mut cells = vec![BlockStateId::AIR; region_volume(region)];
        src.fill(l, region, &mut cells, &|| false).unwrap();
        let expected = if l == 0 {
            pal.log_spruce
        } else {
            pal.leaves_spruce
        };
        let mut count = 0;
        for (i, &id) in cells.iter().enumerate() {
            if id != expected {
                continue;
            }
            count += 1;
            if count % 23 != 1 {
                continue;
            }
            let i = i as i32;
            let p = region.min + IVec3::new(i % 18, i / (18 * 47), i / 18 % 47);
            let mut one = [BlockStateId::AIR];
            src.fill(l, IAabb::from_min_size(p, IVec3::ONE), &mut one, &|| false)
                .unwrap();
            assert_eq!(one[0], id, "L{l} {p:?}");
            let key = LodKey::new(l, p >> 5);
            assert_eq!(src.classify(key), NodeClass::Mixed);
            assert!(!src.subtree_empty(key));
        }
        assert!(count > 0, "L{l}");
    }
}
