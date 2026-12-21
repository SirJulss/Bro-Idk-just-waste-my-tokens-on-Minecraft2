use super::super::super::grove::Library;
use super::*;

fn batch(trees: &[Tree<'_>], eye: Vec3) -> Batch {
    let (book, sites) = capture(trees, IVec3::ZERO, eye);
    let b = Batch::pack(&book, sites, |_, _| cp_stream::FadeCmd::Full).unwrap();
    let a = Atlas::from_shapes(&book);
    assert_eq!(
        b.bytes,
        tree_bytes([a.mesh(), TreeMesh::EMPTY], b.records.len())
            + cp_render::voxel::CROWN_PAINT_BYTES
    );
    b
}

#[test]
fn pigment_and_rim_follow_the_live_distance_steps() {
    assert_eq!(paint().len() as u64, cp_render::voxel::CROWN_PAINT_BYTES);
    let lib = Library::load().unwrap();
    for kind in 0..5 {
        let t = lib.tree(kind, 0, 0, false);
        let mut old = None;
        for d in [25., 60., 150., 400.] {
            let eye = Vec3::new(0., 1.7, d);
            let b = batch(&[t], eye);
            assert_eq!(b.draws.len(), 1);
            let draw = &b.draws[0];
            assert_eq!(draw.copies, if d < 100. { [1, 0, 0] } else { [0, 1, 0] });
            assert_eq!(b.rim > 0, d < 100.);
            // A cascade submits only the proxy, even at peak card density.
            assert_eq!(b.work()[1], draw.coarse.len() / 3);
            let n = b.counts.iter().sum::<u32>() as usize;
            assert_eq!(b.records.len(), n + b.rim as usize + 1);
            let field: Vec<_> = b.records[..n]
                .iter()
                .map(|r| r.words[1..3].to_vec())
                .collect();
            if let Some(ref previous) = old {
                assert_eq!(previous, &field);
            }
            old = Some(field);
            let shape = Shape::grow(kind, t.tree);
            for card in &b.records[n..n + b.rim as usize] {
                assert!(shape.vertices.iter().any(|v| {
                    let p = body(t.root + pose(t.pose, crown::xyz(v))) + Vec3::new(0.5, 0.5, 0.);
                    card.words[1][..3] == p.to_array() && card.words[3][3] == v[7].floor()
                }));
            }
        }
    }
}

#[test]
fn birch_stays_slender_open_and_within_the_previous_submission_budget() {
    let lib = Library::load().unwrap();
    let mut totals = [0; 5];
    let mut full = 0;
    for (i, t) in lib.templates[2].iter().enumerate() {
        assert!(t.connected(|_| true).iter().all(|&live| live));
        for tip in &t.lumps {
            let end = t.blocks[tip.support];
            let stem = t.blocks.iter().find(|p| p.y == end.y).unwrap();
            assert_ne!(end, *stem, "axial spray on template {i}");
            assert_eq!(tip.centre, end.as_dvec3() + 0.5 * cp_core::math::DVec3::Y);
        }
        let shape = Shape::grow(2, t);
        let mut upper = Vec3::splat(f32::NEG_INFINITY);
        let mut lower = -upper;
        for v in &shape.vertices {
            upper = upper.max(crown::xyz(v));
            lower = lower.min(crown::xyz(v));
        }
        let span = upper - lower;
        // The distant mesh keeps the breadth, even after vertex contraction.
        let mut high = Vec3::splat(f32::NEG_INFINITY);
        let mut low = -high;
        for &j in &shape.coarse {
            let p = crown::xyz(&shape.vertices[j as usize]);
            high = high.max(p);
            low = low.min(p);
        }
        let far = high - low;
        assert!(far.x.min(far.z) >= 0.38 * upper.y, "template {i}: {far}");
        full += shape.full.len() / 3;
        assert!((14. ..=22.).contains(&upper.y), "template {i}: {upper}");
        assert!(lower.y > 3. && lower.y <= 0.35 * upper.y);
        assert!(span.x.max(span.z) < 0.54 * upper.y, "template {i}: {span}");
        assert!(
            span.x.min(span.z) >= 0.40 * upper.y,
            "template {i}: {span} at {upper}"
        );
        // The hanging sprays now cover 78% on saplings and 72% at maturity.
        let target = 0.78 - 0.06 * i as f32 / 19.;
        assert!(
            (span.y / upper.y - target).abs() <= 0.012,
            "template {i}: {span} at {upper}"
        );
        let leader = t.blocks.iter().max_by_key(|b| b.y).unwrap();
        if i == 0 {
            assert_eq!(leader.x, 0);
        }
        if i == 19 {
            assert!(leader.x.abs() >= 2);
        }
        let tree = Tree {
            tree: t,
            root: Vec3::ZERO,
            pose: Pose::default(),
            species: &lib.rules.trees[2],
            colour: lib.rules.trees[2].colours[0],
            autumn: None,
        };
        totals[0] += shape.field.len();
        totals[1] += shape.coarse.len() / 3;
        for (sum, d) in totals[2..].iter_mut().zip([2., 25., 60.]) {
            *sum += batch(&[tree], Vec3::new(0., 1.7, d)).work()[0];
        }
    }
    // Keep the savings of the first birch pass across the whole set.
    assert!(full <= 23488, "{full}");
    for (count, ceiling) in totals.into_iter().zip([185, 5290, 42776, 33806, 31064]) {
        assert!(count <= ceiling, "{totals:?}");
    }
}

#[test]
fn cut_rebuilds_only_from_reachable_tips_and_retires_their_casters() {
    let lib = Library::load().unwrap();
    for kind in 0..5 {
        let tree = lib.tree(kind, 0, 0, true);
        let (book, _) = capture(&[tree], IVec3::ZERO, Vec3::ZERO);
        let t = tree.tree;
        for cut in [t.blocks[0], t.blocks[t.lumps[0].support]] {
            let live = t.connected(|p| p != cut);
            let edited = clipped(&tree, |p| p != cut);
            let shape = Shape::grow(kind, &edited);
            assert!(shape.field.iter().all(|b| live[b.support]));
            let p = Placement {
                tree,
                id: 0,
                edit: Some(&shape),
                root: IVec3::ZERO,
                face: Some(Face::PosY),
                eye: Vec3::ZERO,
                target: None,
                visible: true,
            };
            let b = Batch::pack(&book, vec![p], |_, _| cp_stream::FadeCmd::Full).unwrap();
            let atlas = Atlas::from_shapes(&book);
            let edits = b.view().edits.unwrap_or(TreeMesh::EMPTY);
            assert_eq!(
                b.bytes,
                tree_bytes([atlas.mesh(), edits], b.records.len())
                    + cp_render::voxel::CROWN_PAINT_BYTES
            );
            assert_eq!(b.counts.iter().sum::<u32>() as usize, shape.field.len());
            assert_eq!(b.draws.is_empty(), edited.lumps.is_empty());
            assert_eq!(b.view().edits.is_none(), edited.lumps.is_empty());
            if !edited.lumps.is_empty() {
                assert!(b.draws[0].edited);
                assert_eq!(b.draws[0].coarse.len(), shape.coarse.len());
            } else {
                assert!(b.records.is_empty());
            }
        }
    }
}

#[test]
#[allow(clippy::print_stdout)]
fn compare_fixed_stand_submissions_with_the_previous_shell() {
    let lib = Library::load().unwrap();
    let trees = lib.edge(false);
    let eye = Vec3::Y * 1.7;
    let b = batch(&trees, eye);
    let before = super::super::reference::work(trees.iter().map(|&t| (t, eye)), true);
    let after = b.work();
    println!(
        "fixed edge, {:?} lobes, colour and one shadow cascade triangles {before:?} -> {after:?}, {} active bytes, {} cards",
        b.counts, b.bytes, b.rim
    );
    assert!(b.bytes <= LIMIT);
    assert!(after[0] < before[0]);
    assert!(after[1] < before[1]);
}

// Sample the frontal 25 m projection in tree-solo. Count filled pixels so
// isolated extremities cannot make an otherwise thin crown pass.
#[test]
fn birch_front_has_full_shoulders_below_a_tapered_tip() {
    use cp_core::math::Vec2;
    let lib = Library::load().unwrap();
    for i in [0, 19] {
        let t = &lib.templates[2][i];
        let shape = Shape::grow(2, t);
        let height = t
            .lumps
            .iter()
            .map(|l| (l.centre.y + l.radii.y) as f32)
            .fold(0., f32::max);
        let bottom = (-1.7_f32).atan2(25.);
        let top = (height - 1.7).atan2(25.);
        let pitch = (bottom + top) * 0.5;
        let fov = (1.25 * (top - bottom)).clamp(42_f32.to_radians(), 100_f32.to_radians());
        let (s, c) = pitch.sin_cos();
        let focal = 540. / (0.5 * fov).tan();
        let project = |p: Vec3| {
            let q = p - Vec3::new(0., 1.7, 25.);
            let scale = focal / (s * q.y - c * q.z);
            Vec2::splat(540.) + scale * Vec2::new(q.x, -c * q.y - s * q.z)
        };
        let mut pixels = vec![false; 1080 * 1080];
        let (mut left, mut right) = (1080, 0);
        for tri in shape.full.as_chunks::<3>().0 {
            let [a, b, c] = tri.map(|j| project(crown::birch_core(&shape.vertices[j as usize])));
            let lo = a.min(b).min(c).as_uvec2();
            let hi = a.max(b).max(c).ceil().as_uvec2();
            let area = (b - a).perp_dot(c - a);
            if area <= 0. {
                continue;
            }
            for y in lo.y..hi.y {
                for x in lo.x..hi.x {
                    let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                    let u = (b - p).perp_dot(c - p);
                    let v = (c - p).perp_dot(a - p);
                    if u >= 0. && v >= 0. && u + v <= area {
                        pixels[(1080 * y + x) as usize] = true;
                        left = left.min(x);
                        right = right.max(x);
                    }
                }
            }
        }
        let rows: Vec<_> = pixels
            .as_chunks::<1080>()
            .0
            .iter()
            .map(|row| row.iter().filter(|&&b| b).count())
            .collect();
        let start = rows.iter().position(|&n| n > 0).unwrap();
        let end = rows.iter().rposition(|&n| n > 0).unwrap() + 1;
        // The skirt closes across the stem. A pair of wide lateral
        // shoots alone would still leave a notch between them.
        let skirt = end - (end - start) / 8;
        let half_stem = (project(Vec3::X * 0.5).x - 540.).ceil() as usize;
        assert!(
            pixels[skirt * 1080 + 540 - half_stem..skirt * 1080 + 540 + half_stem]
                .iter()
                .all(|&b| b),
            "open skirt on birch {i}"
        );
        let tree = project(Vec3::ZERO).y - start as f32;
        let span = (right + 1 - left) as f32 / tree;
        assert!(span >= 0.51, "birch {i}, span {span}");
        let fill = rows.iter().sum::<usize>() as f32 / (end - start) as f32 / tree;
        let quarter = (end - start) / 4;
        let tip = rows[start..start + quarter].iter().sum::<usize>();
        let shoulder = rows[end - 2 * quarter..end - quarter].iter().sum::<usize>();
        assert!(
            fill > 0.32 && shoulder * 4 > tip * 5,
            "birch {i}, fill {fill}, top {tip}, shoulder {shoulder}"
        );
    }
}

#[test]
fn birch_forks_reach_out_and_rise_to_their_sprays() {
    let lib = Library::load().unwrap();
    for (i, t) in lib.templates[2].iter().enumerate() {
        let (leader, arms) = t.lumps.split_last().unwrap();
        assert_eq!(arms.len(), 4);
        // The trace crosses X before Y at a tie. The first cell on a
        // level is the fork. A second one already leads to the next level.
        let stem = &t.blocks[..=leader.support];
        for tip in arms {
            let end = t.blocks[tip.support];
            let start = stem.iter().find(|p| p.y == end.y - 2).unwrap();
            let arm = (end - *start).as_vec3();
            let angle = arm.y.atan2(arm.with_y(0.).length()).to_degrees();
            assert!((3. ..=6.).contains(&arm.length()), "birch {i}, arm {arm}");
            assert!((30. ..=50.).contains(&angle), "birch {i}, angle {angle}");
        }
    }
}

#[test]
fn birch_twigs_thin_out_in_stable_groups() {
    let lib = Library::load().unwrap();
    let t = lib.tree(2, 0, 0, false);
    let [near, mid, far] = [2., 25., 60.].map(|d| batch(&[t], Vec3::new(0., 1.7, d)));
    assert!(near.rim >= 200 && near.rim > mid.rim && mid.rim > far.rim);
    let start = near.counts[0] as usize;
    for card in &near.records[start..start + near.rim as usize] {
        let [w, h, _, rank] = card.words[2];
        assert!((0.5..=1.5).contains(&h) && (0.5..=1.5).contains(&w));
        assert!((0. ..1.).contains(&rank));
    }
}

#[test]
fn birch_shoulders_survive_the_distance_mesh() {
    let lib = Library::load().unwrap();
    for i in [0, 19] {
        let shape = Shape::grow(2, &lib.templates[2][i]);
        let height = shape.vertices.iter().map(|v| v[1]).fold(0., f32::max);
        for (range, indices) in [(60., &shape.full), (150., &shape.coarse)] {
            // Trace the frontal silhouette on a plane through the stem.
            // At these distances the opaque shell must carry the lobes alone.
            let mut rows = [[0f32; 2]; 100];
            for tri in indices.as_chunks::<3>().0 {
                let p = tri.map(|j| {
                    let q = crown::xyz(&shape.vertices[j as usize]);
                    let t = range / (range - q.z);
                    (q.x * t, (1.7 + (q.y - 1.7) * t) / height * 100.)
                });
                for k in 0..3 {
                    let (x, y) = p[k];
                    let (u, v) = p[(k + 1) % 3];
                    if v == y {
                        continue;
                    }
                    for (j, row) in rows.iter_mut().enumerate() {
                        let t = (j as f32 - y) / (v - y);
                        if (0. ..=1.).contains(&t) {
                            let spot = x + t * (u - x);
                            row[0] = row[0].max(-spot);
                            row[1] = row[1].max(spot);
                        }
                    }
                }
            }
            // Each shoulder bulges out again above a wider, lower fan.
            for side in 0..2 {
                let widths = rows.map(|row| row[side]);
                let widest =
                    |band: std::ops::Range<usize>| widths[band].iter().copied().fold(0., f32::max);
                let fan = widest(40..56);
                let shoulder = widest(69..85);
                let neck = widths[57..69].iter().copied().fold(f32::INFINITY, f32::min);
                assert!(
                    fan > shoulder && shoulder > neck + 0.02 * height,
                    "birch {i}, {range} m, side {side}"
                );
            }
        }
    }
}

// The painted clusters of every species stay within the submissions of
// the previous grazing strokes: full mesh, coarse mesh, then 2, 25 and 60 m.
#[test]
fn every_species_stays_within_its_previous_submission_budget() {
    let lib = Library::load().unwrap();
    let ceilings = [
        [48340, 10280, 75266, 73612, 69474],
        [51596, 10022, 90442, 79780, 74342],
        [21404, 4952, 38744, 32368, 24466],
        [22780, 4982, 42806, 35296, 32852],
        [7256, 1354, 14600, 11394, 10556],
    ];
    for (kind, ceiling) in ceilings.into_iter().enumerate() {
        let mut totals = [0; 5];
        for t in &lib.templates[kind] {
            let shape = Shape::grow(kind, t);
            let tree = Tree {
                tree: t,
                root: Vec3::ZERO,
                pose: Pose::default(),
                species: &lib.rules.trees[kind],
                colour: lib.rules.trees[kind].colours[0],
                autumn: None,
            };
            totals[0] += shape.full.len() / 3;
            totals[1] += shape.coarse.len() / 3;
            for (sum, d) in totals[2..].iter_mut().zip([2., 25., 60.]) {
                *sum += batch(&[tree], Vec3::new(0., 1.7, d)).work()[0];
            }
        }
        assert!(
            totals.iter().zip(ceiling).all(|(&n, c)| n <= c),
            "species {kind}: {totals:?}"
        );
        // Each kind keeps a card cover close by.
        assert!(totals[2] > totals[0] + totals[0] / 4, "species {kind}");
    }
}
