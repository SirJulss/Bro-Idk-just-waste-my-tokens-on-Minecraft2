use super::*;

#[test]
fn the_same_full_cells_support_all_four_crowns() {
    let lib = Library::load().unwrap();
    for kind in SPECIES {
        let t = kind.specimen(&lib);
        let attached = t.tree.connected(|_| true);
        let mut wood = None;
        for method in METHODS {
            let model = geometry::build(kind, t, method, Vec3::Z * 25.);
            let counts = model.counts();
            assert!(counts.instances > 0 && counts.triangles > 0);
            let logs = model.wood();
            assert!(!logs.is_empty());
            assert_eq!(wood.get_or_insert_with(|| logs.clone()), &logs);
            for p in logs.iter().flatten() {
                let v = *p - Vec3::new(0.5, 0., 0.5);
                assert_eq!(v, v.round());
            }
            assert!(model.supports.iter().all(|&s| attached[s]));
            assert!(!model.supports.is_empty());
            if method == Method::Cluster {
                assert!((40..=200).contains(&counts.cards));
            }
        }
    }
}

#[test]
fn complete_removal_leaves_no_foliage() {
    let lib = Library::load().unwrap();
    for kind in SPECIES {
        let t = kind.specimen(&lib);
        let mask = t.tree.connected(|_| false);
        for method in METHODS {
            let model = geometry::grow(kind, t, method, Vec3::Z * 5., &mask);
            assert_eq!(model.counts().triangles, 0);
            assert!(model.wood().is_empty());
        }
    }
}

#[test]
fn removing_a_support_rebuilds_only_from_connected_wood() {
    let lib = Library::load().unwrap();
    let eye = Vec3::new(0., 1.64, 25.);
    for kind in SPECIES {
        let t = kind.specimen(&lib);
        let b = &t.tree.blocks;
        let cut = if kind == Kind::Spruce {
            *b.iter().find(|p| p.x != 0 || p.z != 0).unwrap()
        } else {
            b[t.tree.lumps[0].support]
        };
        let attached = t.tree.connected(|p| p != cut);
        for method in METHODS {
            let full = geometry::build(kind, t, method, eye);
            let clipped = geometry::grow(kind, t, method, eye, &attached);
            assert!(!clipped.supports.is_empty());
            assert!(clipped.supports.iter().all(|&id| attached[id]));
            assert!(
                full.supports
                    .iter()
                    .any(|id| !clipped.supports.contains(id))
            );
            if kind == Kind::Spruce {
                assert!(clipped.supports.iter().all(|&id| b[id].y != cut.y));
            }
        }
    }
}

#[test]
fn distant_models_preserve_a_crown_and_reduce_geometry() {
    let lib = Library::load().unwrap();
    for kind in SPECIES {
        let t = kind.specimen(&lib);
        let atlas = Atlas::new(kind);
        for method in METHODS {
            let near = View::camera(kind, "25", false, SIZE);
            let far = View::camera(kind, "150", false, SIZE);
            let full = geometry::build(kind, t, method, near.eye);
            let reduced = geometry::build(kind, t, method, far.eye);
            assert!(reduced.counts().triangles < full.counts().triangles);
            assert_eq!(full.supports, reduced.supports);
            let buffer = Buffer::draw(far, &reduced, &atlas);
            assert!(buffer.coverage() > 150);
            assert!(buffer.fragments >= buffer.coverage() as u64);
            if method != Method::Fan {
                assert_eq!(reduced.counts().cards, 0);
            }
        }
    }
}

#[test]
fn the_painted_surface_is_one_closed_piece_at_each_distance() {
    use std::collections::{BTreeMap, BTreeSet};
    let lib = Library::load().unwrap();
    for kind in SPECIES {
        for d in [5., 25., 60., 150.] {
            let m = geometry::build(kind, kind.specimen(&lib), Method::Surface, Vec3::Z * d);
            let mut edges = BTreeSet::new();
            let mut links = BTreeMap::<_, Vec<_>>::new();
            for (f, paint) in &m.faces {
                if *paint != geometry::Paint::Soft {
                    continue;
                }
                let [a, b, c] = f.map(|v| v.p.to_array().map(f32::to_bits));
                for (u, v) in [(a, b), (b, c), (c, a)] {
                    assert!(edges.insert((u, v)));
                    links.entry(u).or_default().push(v);
                }
            }
            assert!(edges.iter().all(|&(a, b)| edges.contains(&(b, a))));
            let mut queue = vec![*links.keys().next().unwrap()];
            while let Some(p) = queue.pop() {
                if let Some(neighbors) = links.remove(&p) {
                    queue.extend(neighbors);
                }
            }
            assert!(
                links.is_empty(),
                "{kind:?} at {d} m, {} disconnected vertices near {:?}",
                links.len(),
                links
                    .keys()
                    .take(8)
                    .map(|p| p.map(f32::from_bits))
                    .collect::<Vec<_>>()
            );
        }
    }
}
