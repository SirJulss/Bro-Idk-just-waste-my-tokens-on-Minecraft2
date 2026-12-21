use super::*;

fn shoot(pos: DVec3, parent: usize) -> Node {
    Node {
        pos,
        parent,
        pipes: 0,
    }
}

#[test]
fn each_attractor_votes_once_and_dies_at_the_kill_radius() {
    let mut tips = vec![shoot(DVec3::ZERO, 0), shoot(DVec3::X, 0)];
    let mut points = vec![
        DVec3::Y * 0.1, // already reached
        DVec3::X * 5.,  // outside both influence spheres
        DVec3::X * 2.,
        DVec3::X + DVec3::Y,
    ];
    let votes = attract(&tips, &mut points, 2., 0.2);
    assert_eq!(points.len(), 3);
    assert_eq!(votes, vec![DVec3::ZERO, DVec3::X + DVec3::Y]);
    tips.push(shoot(DVec3::X + DVec3::Y, 1));
    assert_eq!(attract(&tips, &mut points, 2., 0.2)[1], DVec3::X);
    assert_eq!(points.len(), 2);
}

#[test]
fn ties_use_the_oldest_shoot_and_area_adds_at_forks() {
    let mut nodes = vec![
        shoot(DVec3::ZERO, 0),
        shoot(DVec3::X, 0),
        shoot(-DVec3::X, 0),
        shoot(DVec3::X * 2., 1),
        shoot(DVec3::X + DVec3::Y, 1),
    ];
    let votes = attract(&nodes, &mut vec![DVec3::X * 0.5], 2., 0.1);
    assert_eq!(votes[0], DVec3::X);
    assert_eq!(votes[1], DVec3::ZERO);
    count_pipes(&mut nodes);
    assert_eq!(
        nodes.iter().map(|n| n.pipes).collect::<Vec<_>>(),
        [3, 2, 1, 1, 1]
    );
}

#[test]
fn all_eight_poses_preserve_the_joint_at_the_block_centre() {
    let p = IVec3::new(1, 2, -3);
    let mut images = std::collections::BTreeSet::new();
    for bits in 0..8 {
        let pose = Pose(bits);
        let q = pose.cell(p);
        images.insert(q.to_array());
        assert_eq!(
            pose.point(p.as_dvec3() + 0.5 * DVec3::Y),
            q.as_dvec3() + 0.5 * DVec3::Y
        );
    }
    assert_eq!(images.len(), 8);
}

#[test]
fn spreading_arms_have_separate_cuts_and_a_common_foot() {
    let mut nodes = vec![Node::new(DVec3::Y * 0.5, 0)];
    for i in 1..=4 {
        nodes.push(Node::new(DVec3::Y * (0.5 + i as f64), i - 1));
    }
    for sign in [-1., 1.] {
        nodes.push(Node::new(nodes[4].pos + sign * DVec3::X * 4., 4));
    }
    count_pipes(&mut nodes);
    let (mut logs, supports) = wood::raster(&nodes, 1, 4);
    wood::buttress(&mut logs, 4, 17);
    assert!(wood::connected(&logs, |_| true).iter().all(|&b| b));
    assert_eq!(logs.iter().filter(|p| p.y == 1).count(), 4);
    assert!(logs.iter().filter(|p| p.y == 0).count() > 4);
    let live = wood::connected(&logs, |cell| cell != IVec3::new(-2, 4, 0));
    assert!(!live[supports[5]] && live[supports[6]]);
}

#[test]
fn each_needle_tier_and_its_block_arms_depend_on_the_trunk_below_them() {
    for seed in 0..20 {
        let height = 18. + 16. * seed as f64 / 19.;
        let tree = Habit::whorls(seed, height, 4.2, 4.3, 9.);
        let last = (height - 0.5).floor() as usize;
        assert_eq!(tree.blocks[last], IVec3::Y * last as i32);
        for (i, tier) in tree.lumps.iter().enumerate() {
            let y = tier.centre.y.floor() as usize;
            assert_eq!(tier.support, y);
            let arm = |p: &&IVec3| p.y == y as i32 && (p.x != 0 || p.z != 0);
            let count = tree
                .blocks
                .iter()
                .filter(arm)
                .filter(|p| p.x.abs() + p.z.abs() == 1)
                .count();
            if i * 3 < tree.lumps.len() - 1 {
                assert!((2..=4).contains(&count));
                assert!(
                    tree.blocks
                        .iter()
                        .filter(arm)
                        .all(|p| p.x.abs() + p.z.abs() <= 3)
                );
            } else {
                assert_eq!(tree.blocks.iter().filter(arm).count(), 0);
            }
        }
        assert_eq!(tree.lumps.last().unwrap().centre.y, height - 0.5);
        for cut in 0..=last {
            let live = tree.connected(|p| p.y != cut as i32);
            assert!(
                tree.lumps
                    .iter()
                    .all(|l| live[l.support] == (l.support < cut))
            );
            assert!(
                tree.blocks
                    .iter()
                    .enumerate()
                    .all(|(i, b)| live[i] == (b.y < cut as i32))
            );
        }
    }
}

#[test]
fn a_new_fork_counts_existing_forks_above_and_below_it() {
    // Primary arm from node 1 to 5 with two forks at 2 and 4.
    let mut nodes: Vec<_> = (0usize..=5)
        .map(|i| shoot(DVec3::Y * i as f64, i.saturating_sub(1)))
        .collect();
    nodes.push(shoot(nodes[2].pos + DVec3::X, 2));
    nodes.push(shoot(nodes[4].pos + DVec3::X, 4));
    let children = [1, 1, 2, 1, 2, 0, 0, 0];
    assert!(!can_fork(&nodes, &children, 1, 1));
    assert!(!can_fork(&nodes, &children, 1, 3));
    assert!(can_fork(&nodes, &children, 3, 3));
}
