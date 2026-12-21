use super::*;
use cp_core::math::IVec3;

#[test]
fn the_whole_library_is_repeatable_rooted_and_within_bounds() {
    let source = Rules::read().unwrap();
    for species in source.trees {
        let templates = species.habit.grow(&species.key).unwrap();
        assert_eq!(templates, species.habit.grow(&species.key).unwrap());
        for tree in templates {
            let wood = &tree.blocks;
            assert_eq!(wood[0], IVec3::ZERO);
            let attached = tree.connected(|p| p.y >= 0);
            assert!(attached.iter().all(|&b| b));
            assert!(tree.connected(|p| p.y > 0).iter().all(|&b| !b));
            assert!(tree.lumps.len() >= 3, "{}", species.key);
            for l in &tree.lumps {
                assert!(attached[l.support]);
                let cell = (l.centre + cp_core::math::DVec3::new(0.5, 0., 0.5))
                    .floor()
                    .as_ivec3();
                assert_eq!(wood[l.support], cell, "{} detached core", species.key);
                assert!(l.centre.is_finite() && l.radii.min_element() > 0.);
                assert!(l.leaves > 0);
                assert!(l.centre.x.abs() + l.radii.x < 12.);
                assert!(l.centre.z.abs() + l.radii.z < 12.);
            }
            if species.key == "spruce" {
                assert!((18.0..=34.0).contains(&height(&tree)), "{}", height(&tree));
                // The leader used to kill all nearby attraction points,
                // leaving several metres of bare log below the apical tuft.
                for step in 1..=5 {
                    let y = f64::from(height(&tree)) - f64::from(step);
                    assert!(
                        tree.lumps
                            .iter()
                            .any(|l| (l.centre.y - y).abs() <= l.radii.y + 0.6),
                        "bare spire at {y}"
                    );
                }
            }
            if species.key == "oak" {
                let base = wood.iter().filter(|p| p.y == 0).count();
                assert!([4, 9].contains(&base));
                assert!(wood.iter().any(|p| p.x.abs().max(p.z.abs()) >= 3));
            }
        }
    }
}

#[test]
fn cutting_a_real_bough_takes_only_its_supported_lumps() {
    let rules = Rules::read().unwrap();
    let oak = &rules.trees[0];
    let trees = oak.habit.grow(&oak.key).unwrap();
    for t in trees {
        let support = t
            .lumps
            .iter()
            .map(|l| l.support)
            .max_by_key(|&i| t.blocks[i].length_squared())
            .unwrap();
        let live = t.connected(|cell| cell != t.blocks[support]);
        assert!(t.lumps.iter().any(|l| live[l.support]));
        assert!(t.lumps.iter().any(|l| !live[l.support]));
        assert!(!live[support]);
    }
}

#[test]
fn joint_study_uses_a_continuous_route_to_the_real_tip() {
    let library = Library::load().unwrap();
    let oak = library.specimen(0);
    for tip in &oak.tree.lumps {
        let branch = cutaway(oak.tree, tip);
        assert!(
            branch
                .blocks
                .windows(2)
                .all(|p| (p[1] - p[0]).length_squared() == 1)
        );
        assert_eq!(branch.blocks.last(), Some(&oak.tree.blocks[tip.support]));
        assert_eq!(branch.lumps[0].centre, tip.centre);
        assert_eq!(branch.lumps[0].support, branch.blocks.len() - 1);
        assert_eq!(
            tip.centre,
            oak.tree.blocks[tip.support].as_dvec3() + cp_core::math::DVec3::Y * 0.5
        );
    }
}

#[test]
fn leaf_bands_reduce_submission_without_changing_the_core_or_reseeding() {
    let rules = Rules::read().unwrap();
    let species = &rules.trees[0];
    let trees = species.habit.grow(&species.key).unwrap();
    let lump = trees[9].lumps[0];
    let mut previous = lump.leaves;
    for d in 0..=90 {
        let lod = Detail::at(d as f32);
        let count = lod.count(lump.leaves);
        assert!(count <= previous);
        previous = count;
        assert!(lod.scale.is_some_and(|scale| scale >= 1.));
    }
    assert_eq!(previous, 0);
    let sample = |d| {
        let mut positions = Vec::new();
        leaves(&lump, species, Detail::at(d), |p, _, len, _| {
            assert!(p.length() >= 1.);
            if d == 0. {
                assert!((0.12..=0.30).contains(&len));
            }
            positions.push(p);
        });
        positions
    };
    let near = sample(0.);
    let middle = sample(32.);
    assert_eq!(near.len(), lump.leaves as usize);
    assert!(!middle.is_empty() && near.len() > middle.len());
    assert!(near.starts_with(&middle));
    let rim = sample(70.);
    assert!(rim.len() >= near.len() / 30 && rim.len() < sample(45.).len());
    assert!(middle.starts_with(&rim));
    assert!(sample(90.).is_empty());
}

#[test]
fn each_retiring_leaf_reaches_zero_size_before_its_draw_is_dropped() {
    let rules = Rules::read().unwrap();
    let species = &rules.trees[0];
    let trees = species.habit.grow(&species.key).unwrap();
    let lump = trees[9].lumps[0];
    for i in [0, lump.leaves / 2, lump.leaves - 1] {
        let mut lod = Detail::at(0.);
        lod.fraction = (i as f32 + 0.001) / lump.leaves as f32;
        assert_eq!(lod.count(lump.leaves), i + 1);
        let mut last = None;
        leaves(&lump, species, lod, |_, _, len, _| last = Some(len));
        assert!(last.unwrap() < 0.001);
    }
}

#[test]
fn tiers_and_scaffolds_have_distinct_profiles() {
    let library = Library::load().unwrap();
    for t in &library.templates[1] {
        assert!(t.lumps.iter().all(|l| l.centre.x == 0. && l.centre.z == 0.));
        let side: Vec<_> = t.blocks.iter().filter(|b| b.x != 0 || b.z != 0).collect();
        assert!(side.len() >= 4);
        assert!(side.iter().all(|p| p.y as f32 <= height(t) * 0.55));
        assert!(t.blocks.iter().all(|b| b.y >= 0));
        let gaps: Vec<_> = t
            .lumps
            .windows(2)
            .map(|w| w[1].centre.y - w[0].centre.y)
            .collect();
        assert!(gaps.iter().all(|d| (0.8..=1.6).contains(d)));
        assert!(gaps.iter().any(|&d| d < 1.05) && gaps.iter().any(|&d| d > 1.45));
        assert!(
            t.lumps
                .windows(2)
                .any(|w| w[1].radii.x > w[0].radii.x * 1.12)
        );
        let bottom = t.lumps.first().unwrap();
        assert!(bottom.radii.x > bottom.radii.y * 3.);
        assert_eq!(t.lumps.iter().filter(|l| l.leader).count(), 1);
        assert!(t.lumps.last().unwrap().leader);
        assert!(t.lumps.last().unwrap().radii.x < 0.55);
    }
    for t in &library.templates[0] {
        assert!(
            (13.5..=18.0).contains(&height(t)),
            "oak height {}",
            height(t)
        );
        assert_eq!(t.blocks.iter().filter(|p| p.y == 2).count(), 4);
        assert!(t.blocks.iter().any(|b| b.y == 0 && (b.x < 0 || b.z < 0)));
    }
}

#[test]
fn bent_spruce_tip_reaches_above_its_log() {
    let library = Library::load().unwrap();
    let skin = canopy::Skin::new(true);
    for template in &library.templates[1] {
        let tree = Tree {
            tree: template,
            ..library.specimen(1)
        };
        let top = template.lumps.last().unwrap();
        let core = canopy::Core::new(&tree, top, tree.root, Vec3::ZERO);
        let point = core.position(skin.points[0].p);
        let log = template.blocks[top.support];
        assert_eq!((log.x, log.z), (0, 0));
        assert!(point.y > (log.y + 1) as f32);
        assert!((0.2..0.5).contains(&point.x.hypot(point.z)));
    }
}

#[test]
fn oak_roots_are_flush_and_low_arms_clear_the_ground() {
    let library = Library::load().unwrap();
    for template in &library.templates[0] {
        let tree = Tree {
            tree: template,
            ..library.specimen(0)
        };
        assert_eq!(tree.root.y, -1.);
        let layer = |y: i32| template.blocks.iter().filter(move |b| b.y == y + 1);
        assert_eq!(layer(-1).count(), 9);
        assert_eq!(layer(0).count(), 4);
        let fork = (0..=6)
            .find(|&y| layer(y).any(|b| b.x.abs().max(b.z.abs()) > 1))
            .unwrap();
        assert!((4..=6).contains(&fork));
        assert!(layer(fork).any(|b| b.x.abs().max(b.z.abs()) >= 3));
    }
}

#[test]
fn both_skins_are_closed_and_every_lod_keeps_the_log_inside() {
    for spruce in [false, true] {
        let skin = canopy::Skin::new(spruce);
        let mut edges = std::collections::BTreeSet::new();
        for tri in skin.indices.as_chunks::<3>().0 {
            for i in 0..3 {
                let (a, b) = (tri[i], tri[(i + 1) % 3]);
                assert!(edges.insert((a, b)));
            }
        }
        for (a, b) in &edges {
            assert!(edges.contains(&(*b, *a)));
        }
        let mut previous = 0.;
        for d in 0..=240 {
            let lod = Detail::at(d as f32);
            assert!(lod.volume >= previous && lod.volume - previous < 0.065);
            assert!(lod.count(1000) > 0 || lod.volume == 1.);
            previous = lod.volume;
        }
    }
}
