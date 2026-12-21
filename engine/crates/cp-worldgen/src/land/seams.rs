//! G4 on the occupied cells of the wedge, including the cut cells of the sea.
//! The topology check uses face neighbours on the union of the drawn planes.

use super::{
    LandSource, Rim,
    trials::{cinder, cliff, cliff_dry, heimat, kiesel, sea},
};
use cp_core::face::Face;
use cp_core::ids::BlockStateId;
use cp_core::math::{DVec3, IAabb, IVec3};
use cp_voxel::{BaseSource, region_index, region_volume};

const ROCK: BlockStateId = BlockStateId(3);
const WATER: BlockStateId = BlockStateId(7);

fn slab(top: i32) -> super::BoxSpan {
    super::BoxSpan {
        face: Face::PosZ,
        u: [-256, 256],
        v: [-256, 256],
        height: [0, top],
    }
}

#[test]
fn wet_crest_is_not_constant_within_one_anchor_block() {
    let mut def = super::LandDef {
        rim: Rim::Sea,
        ..Default::default()
    };
    def.grid.width = 4;
    def.noise.crest_m = 20.;
    def.macro_form.datum = 25.;
    let cube = super::trials::HOME;
    let src = super::trials::build(14159, cube, def);
    let p = IVec3::new(20480 - 32, 256, 20480) + IVec3::splat(cube.grid_offset);
    let bounds = IAabb::from_min_size(p, IVec3::new(32, 1, 32));
    let voxels = fill(&src, 0, bounds);
    for x in 0..32 {
        for z in 0..32 {
            let q = p + IVec3::new(x, 0, z);
            assert_eq!(voxels[region_index(bounds, q)], read(&src, 0, q), "{q:?}");
        }
    }
}

#[test]
fn moved_sea_joint_keeps_single_cell_and_box_equal() {
    let src = super::trials::build(
        1,
        super::trials::HOME,
        super::LandDef {
            spans: vec![slab(100)],
            ..sea().def
        },
    );
    let p = IVec3::new(2, 2, 43);
    let b = IAabb::from_min_size(p - IVec3::ONE, IVec3::splat(3));
    let at = fill(&src, 9, b)[region_index(b, p)];
    assert_eq!(at, ROCK);
    assert_eq!(read(&src, 9, p), at);
}

#[test]
fn moved_joint_spans_reach_next_chunk() {
    let src = super::trials::build(
        1,
        crate::CubeShape {
            edge: 6142,
            grid_offset: 0,
            sea_level: 0.,
        },
        super::LandDef {
            spans: vec![slab(1)],
            macro_form: super::MacroForm {
                datum: -300.,
                ..Default::default()
            },
            ..sea().def
        },
    );
    for level in 2..=5 {
        let key = cp_core::coords::LodKey {
            level,
            pos: IVec3::new(0, 0, 3072 >> (5 + level)),
        };
        assert!(fill(&src, level, cp_voxel::chunk_cells(key)).contains(&ROCK));
        assert_ne!(src.classify(key), cp_voxel::NodeClass::Empty);
        assert!(!src.subtree_empty(key));
    }
}

#[test]
fn spans_cannot_disappear_into_the_wedge() {
    let def = super::LandDef {
        spans: vec![super::BoxSpan {
            u: [20476, 20479],
            ..slab(100)
        }],
        ..Default::default()
    };
    assert!(
        LandSource::new(
            1,
            super::trials::HOME,
            def,
            crate::palette::numbered_palette(),
            &[cp_core::block::BlockFlags::OPAQUE; 4]
        )
        .is_err()
    );
}

#[test]
fn shallow_ridge_reaches_the_first_outside_cell() {
    let src = super::trials::build(
        1,
        super::trials::HOME,
        super::LandDef {
            macro_form: super::MacroForm {
                datum: 40.,
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .render_cover();
    for normal in places() {
        let level = 7;
        let p = normal.to_array().map(|s| {
            let k = (s * 20480 + src.cube().grid_offset) >> level;
            if src.frame.body(level, i64::from(k)).abs() < 20480. {
                k + s
            } else {
                k
            }
        });
        let at = IVec3::from_array(p);
        assert_eq!(read(&src, level, at), ROCK, "{normal:?}");
    }
}

/// Check the diagonal of the actual fine wedge, including its half-metre
/// support projections. Each probe must be inside an occupied drawn cell.
/// A point directly on an outer plane counts on the nearer side.
#[test]
#[allow(clippy::print_stderr)]
fn wedge_covers_fine_ridges_along_all_edges() {
    for (name, src) in [
        ("Heimat", heimat()),
        ("Cinder", cinder()),
        ("Kiesel", kiesel()),
        ("dry", cliff_dry()),
    ] {
        let cover = src.render_cover();
        let r = src.frame.half_edge_i();
        for l in [6, 7, 8, 9] {
            if !cover.covers(l) {
                continue;
            }
            let mut tests = 0;
            let mut misses = 0;
            for normal in places().filter(|n| n.length_squared() == 2) {
                for j in 0..400 {
                    let t = -r + (2 * j + 1) * r / 400;
                    let p = DVec3::from_array(normal.to_array().map(|n| {
                        if n == 0 {
                            t as f64 + 0.5
                        } else {
                            f64::from(n) * r as f64
                        }
                    }));
                    let mut top = src.height(0, p);
                    for a in 0..3 {
                        if normal[a] != 0 {
                            let mut inner = p;
                            inner[a] -= 0.5 * f64::from(normal[a]);
                            top = cp_core::det::min(top, src.height(0, inner));
                        }
                    }
                    if top < 40. {
                        continue;
                    }
                    tests += 1;
                    let d = 0.5 * top - 1e-6;
                    let q = p + normal.as_dvec3() * d;
                    let at = IVec3::from_array(q.to_array().map(|x| {
                        let mut k = (x.floor() as i64 + src.frame.offset()) >> l;
                        while cover.plane(l, k) > x {
                            k -= 1;
                        }
                        while cover.plane(l, k + 1) <= x {
                            k += 1;
                        }
                        k as i32
                    }));
                    if read(&cover, l, at).is_air() {
                        misses += 1;
                    }
                }
            }
            eprintln!("{name} wedge L{l}: {misses} misses / {tests}");
            assert!(tests > 0);
            assert_eq!(misses, 0);
        }
    }
}

/// Two nonzero signs name an edge, three name a corner.
fn places() -> impl Iterator<Item = IVec3> {
    (0..27)
        .map(|k| IVec3::new(k % 3 - 1, (k / 3) % 3 - 1, k / 9 - 1))
        .filter(|s| s.length_squared() >= 2)
}

fn fill(source: &LandSource, level: u8, region: IAabb) -> Vec<BlockStateId> {
    let mut cells = vec![BlockStateId::UNCHANGED; region_volume(region)];
    source.fill(level, region, &mut cells, &|| false).unwrap();
    cells
}

fn read(source: &LandSource, level: u8, at: IVec3) -> BlockStateId {
    fill(source, level, IAabb::new(at, at + IVec3::ONE))[0]
}

#[test]
fn all_incident_charts_return_identical_height_bits() {
    assert_eq!(places().count(), 20);
    for source in [heimat(), cinder(), kiesel(), cliff(), cliff_dry(), sea()]
        .into_iter()
        .flat_map(|plain| [plain.render_cover(), plain])
    {
        let frame = source.frame;
        let r = frame.half_edge();
        for normal in places() {
            for along in [-18371., -0.5, 0., 1., 7612.] {
                let point = normal.to_array().map(|s| {
                    if s == 0 {
                        along
                    } else {
                        f64::from(s) * (r + 512.)
                    }
                });
                let p = DVec3::from_array(point);
                for level in 0..=9 {
                    let mut heights = (0..3).filter(|&axis| normal[axis] != 0).map(|axis| {
                        let f = Face::from_axis(axis, normal[axis] < 0);
                        let (projected, delta) =
                            frame.column_point(f, p[f.u_axis()], p[f.v_axis()]);
                        assert_eq!(delta, 0.);
                        source.height(level, projected).to_bits()
                    });
                    let first = heights.next().unwrap();
                    assert!(heights.all(|h| h == first));
                }
            }
        }
    }
}

/// Actual last occupied sample on the diagonal. Searching at R + H instead
/// would test only air above high cliffs (the wedge cuts their height).
fn crest(source: &LandSource, level: u8, normal: IVec3, along: i32) -> IVec3 {
    let shape = source.cube();
    let k = normal.to_array().map(|s| {
        if s == 0 {
            return (along + shape.grid_offset) >> level;
        }
        let k = (s * (shape.edge as i32 / 2) + shape.grid_offset) >> level;
        if source.frame.body(level, i64::from(k)).abs() < source.frame.half_edge() {
            k
        } else {
            k - s
        }
    });
    let cell = |i: i32| IVec3::from_array(k) + normal * i;
    let (mut lo, mut hi) = (-2, (4096 >> level) + 2);
    assert!(!read(source, level, cell(lo)).is_air());
    assert!(read(source, level, cell(hi)).is_air());
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if read(source, level, cell(mid)).is_air() {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    cell(lo)
}

#[test]
fn sea_corners_meet_exactly_on_every_pair_of_levels() {
    let source = sea();
    let z = source.frame.reference(Face::PosZ);
    for (level, overhang) in [(3, 3), (5, 11), (7, 43), (9, 171)] {
        let k = (z >> level) + 1;
        assert_eq!((k << level) - z, overhang);
        assert_eq!(source.plane(level, k), source.frame.half_edge());
    }
    for source in [&source, &source.render_cover()] {
        let r = f64::from(source.cube().edge / 2);
        for level in 0..=9 {
            for normal in places() {
                let cell = crest(source, level, normal, 0);
                assert_eq!(read(source, level, cell), WATER);
                for a in 0..3 {
                    if normal[a] == 0 {
                        continue;
                    }
                    let plane = i64::from(cell[a]) + i64::from(normal[a] > 0);
                    assert_eq!(source.plane(level, plane), f64::from(normal[a]) * r);
                }
            }
        }
    }
}

#[test]
fn negative_corner_and_edge_use_the_inner_neighbour_seven_metres_in() {
    use super::{
        LandDef, Metric, Round, RoundClass, Step,
        trials::{HOME, build},
    };

    // At L3 the centres relative to a negative face are -7, +1 and +9.
    // At these two places the old half-cell rule filled the diagonal but
    // left every inward and outward neighbour empty.
    for n in [2, 3] {
        let step = Step {
            height: 8,
            riser: 0.08,
        };
        let h = |d: i32| step.apply(f64::from(7 + n) - f64::from(d) / 4.);
        assert!(h(4 * (n - 1)) > f64::from(n)); // old diagonal
        assert!(h(7 + 4 * (n - 2)) < f64::from(n - 1)); // old inward
        assert!(h(0) < f64::from(n + 8)); // old outward

        // Tabulate u = 10 - d/4 (9 on the edge) after stepping at every
        // probe of both rules. d is the sum of the inward distances.
        let mut knots = vec![(0., h(0)), (4. / 16., h(4))];
        if n == 3 {
            knots.push((32_f64.sqrt() / 16., h(8)));
        }
        knots.push((7. / 16., h(7)));
        if n == 3 {
            knots.push((65_f64.sqrt() / 16., h(11)));
            knots.push((98_f64.sqrt() / 16., h(14)));
        }
        knots.push((1., 0.));
        let centre = DVec3::new(-20480., -20480., if n == 3 { -20480. } else { -1. });
        let source = build(
            1,
            HOME,
            LandDef {
                rounds: vec![RoundClass {
                    sites: vec![Round {
                        centre,
                        radius: 16.,
                        relief: 1.,
                    }],
                    knots,
                    metric: Metric::Round,
                    through: 3,
                    roughness_m: 0.,
                }],
                ..LandDef::default()
            },
        );
        let cell = (centre.as_ivec3() + IVec3::splat(HOME.grid_offset)) >> 3_u32;
        assert_eq!(source.frame.body(3, i64::from(cell.x)), -20481.);
        assert_eq!(source.frame.body(3, i64::from(cell.x + 1)), -20473.);
        for source in [&source, &source.render_cover()] {
            assert!(read(source, 3, cell).is_air());
            assert_eq!(read(source, 3, cell + IVec3::ONE), ROCK);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Cell {
    at: IVec3,
    level: u8,
    state: BlockStateId,
}

struct BoxFill {
    region: IAabb,
    cells: Vec<BlockStateId>,
    planes: [Vec<f64>; 3],
    level: u8,
}

impl BoxFill {
    fn new(source: &LandSource, level: u8, centre: IVec3, half: i32) -> Self {
        let region = IAabb::new(centre - IVec3::splat(half), centre + IVec3::splat(half));
        let cells = fill(source, level, region);
        let planes = [0, 1, 2].map(|a| {
            let p: Vec<_> = (region.min[a]..=region.max[a])
                .map(|k| source.plane(level, i64::from(k)))
                .collect();
            assert!(p.windows(2).all(|pair| pair[0] < pair[1]));
            p
        });
        Self {
            region,
            cells,
            planes,
            level,
        }
    }

    fn cell(&self, at: IVec3) -> Cell {
        Cell {
            at,
            level: self.level,
            state: self.cells[region_index(self.region, at)],
        }
    }
}

/// Trace an actual six-connected solid path. Boxes can be hundreds of cells
/// above the reference cube, so check the missing part in full strips. Try
/// all axis orders where the owner changes at the last inside centre.
fn supported(source: &LandSource, cell: Cell) -> bool {
    let Cell { at, level, .. } = cell;
    let r = f64::from(source.cube().edge / 2);
    let centre = |k: i32| source.frame.body(level, i64::from(k));
    let mut inside = true;
    for axis in 0..3 {
        let q = centre(at[axis]);
        if q.abs() < r {
            continue;
        }
        inside = false;
        let mut next = at;
        let sign = if q > 0. { 1 } else { -1 };
        while centre(next[axis]).abs() >= r {
            next[axis] -= sign;
        }
        let strip = IAabb::new(at.min(next), at.max(next) + IVec3::ONE);
        if fill(source, level, strip)
            .iter()
            .all(|&s| !s.is_air() && s != WATER)
            && supported(source, Cell { at: next, ..cell })
        {
            return true;
        }
    }
    inside
}

#[test]
fn wet_wedge_stays_supported_where_the_last_inward_step_changes_owner() {
    let src = cliff();
    // The negative X and Z faces rise high at y=R-21. The final interior
    // cell instead belongs to +Y, where the shelf has already ended.
    let at = IVec3::new(-150, 170, -150);
    for source in [&src, &src.render_cover()] {
        let state = read(source, 7, at);
        assert_eq!(state, ROCK);
        assert!(supported(
            source,
            Cell {
                at,
                level: 7,
                state
            }
        ));
        assert_eq!(read(source, 7, IVec3::new(-149, 170, -149)), ROCK);
        assert_eq!(read(source, 7, IVec3::new(-148, 170, -148)), WATER);
    }
}

/// A connected component needs one witness. Air must reach an outward face.
/// Rock must reach a real interior stone, never merely another clipped box.
fn connectivity(source: &LandSource, normal: IVec3, size: IVec3, cells: &[Cell]) {
    assert!(cells.iter().any(|c| c.state.is_air()) && cells.iter().any(|c| !c.state.is_air()));
    let r = f64::from(source.cube().edge / 2);
    let bounds = IAabb::new(IVec3::ZERO, size);
    let mut seen = vec![false; cells.len()];
    let mut stack = Vec::new();
    for y in 0..size.y {
        for z in 0..size.z {
            for x in 0..size.x {
                let start = IVec3::new(x, y, z);
                let index = region_index(bounds, start);
                let cell = cells[index];
                if cell.state == WATER {
                    assert_eq!(source.def.rim, Rim::Sea);
                    // Six extremal coordinates cover all eight drawn corners.
                    for k in cell.at.to_array().map(i64::from) {
                        assert!(
                            source.plane(cell.level, k) >= -r
                                && source.plane(cell.level, k + 1) <= r,
                            "{cell:?}"
                        );
                    }
                    continue;
                }
                if source.def.rim == Rim::Sea && cell.state.is_air() {
                    assert!(
                        cell.at.to_array().iter().any(|&v| source
                            .frame
                            .body(cell.level, i64::from(v))
                            .abs()
                            >= r),
                        "air inside the wet cube at {cell:?}"
                    );
                }
                if seen[index] {
                    continue;
                }
                assert!(
                    cell.state.is_air()
                        || source.palette(Face::PosZ).states().contains(&cell.state)
                );
                seen[index] = true;
                let mut connected = false;
                stack.push(start);
                while let Some(p) = stack.pop() {
                    if !connected {
                        connected = if cell.state.is_air() {
                            (0..3).any(|a| {
                                (normal[a] > 0 && p[a] == size[a] - 1)
                                    || (normal[a] < 0 && p[a] == 0)
                            })
                        } else {
                            supported(source, cells[region_index(bounds, p)])
                        };
                    }
                    for f in Face::ALL {
                        let q = p + f.normal();
                        if !bounds.contains(q) {
                            continue;
                        }
                        let i = region_index(bounds, q);
                        // A skin transition does not cut a solid component.
                        if !seen[i]
                            && cells[i].state != WATER
                            && cells[i].state.is_air() == cell.state.is_air()
                        {
                            seen[i] = true;
                            stack.push(q);
                        }
                    }
                }
                assert!(
                    connected,
                    "disconnected component at {cell:?}, normal {normal:?}"
                );
            }
        }
    }
}

fn regular(source: &LandSource, normal: IVec3, level: u8, along: i32) {
    let centre = crest(source, level, normal, along);
    let b = BoxFill::new(source, level, centre, 20);
    let mut cells = Vec::with_capacity(b.cells.len());
    for y in b.region.min.y..b.region.max.y {
        for z in b.region.min.z..b.region.max.z {
            for x in b.region.min.x..b.region.max.x {
                cells.push(b.cell(IVec3::new(x, y, z)));
            }
        }
    }
    // Every incident chart sees the same states, even if a narrow fill can
    // select one owner but the whole box must dispatch to several owners.
    for axis in 0..3 {
        if normal[axis] == 0 {
            continue;
        }
        let ray = Face::from_axis(axis, false).normal();
        let line = IAabb::new(centre - ray * 20, centre + ray * 19 + IVec3::ONE);
        for (i, state) in fill(source, level, line).into_iter().enumerate() {
            assert_eq!(state, b.cell(line.min + ray * (i as i32)).state);
        }
    }
    connectivity(source, normal, b.region.max - b.region.min, &cells);
}

/// Split *along* the edge at a common chunk boundary. In the two normal
/// directions subdivide by both sets of drawn planes. A nominal 2:1 mapping
/// of indices would give the wrong neighbours at a sea joint or mirror.
fn mixed(source: &LandSource, normal: IVec3, level: u8) {
    let axis = (0..3).find(|&a| normal[a] == 0).unwrap();
    let split = (32_i32 << level).max(8192);
    let along = if split < source.frame.half_edge_i() as i32 {
        split
    } else {
        0
    } - source.cube().grid_offset;
    let centre = crest(source, level, normal, along);
    let fine = BoxFill::new(source, level - 1, centre * 2, 12);
    let coarse = BoxFill::new(source, level, centre, 6);
    assert_eq!(fine.planes[axis][12], f64::from(along));
    assert_eq!(coarse.planes[axis][6], f64::from(along));
    let cuts = [0, 1, 2].map(|a| {
        let mut cuts = fine.planes[a].clone();
        cuts.extend_from_slice(&coarse.planes[a]);
        cuts.sort_by(f64::total_cmp);
        cuts.dedup();
        let mut map = Vec::new();
        for pair in cuts.windows(2) {
            let p = (pair[0] + pair[1]) * 0.5;
            let index = |b: &BoxFill| {
                let i = b.planes[a].partition_point(|&v| v < p);
                (i > 0 && i < b.planes[a].len()).then_some(b.region.min[a] + (i as i32) - 1)
            };
            if let (Some(i), Some(j)) = (index(&fine), index(&coarse)) {
                map.push([i, j]);
            }
        }
        map
    });
    let size = IVec3::from_array(cuts.each_ref().map(|v| v.len() as i32));
    let mut cells = Vec::new();
    for y in &cuts[1] {
        for z in &cuts[2] {
            for x in &cuts[0] {
                let k = [x, y, z];
                cells.push(if k[axis][1] < centre[axis] {
                    fine.cell(IVec3::new(x[0], y[0], z[0]))
                } else {
                    coarse.cell(IVec3::new(x[1], y[1], z[1]))
                });
            }
        }
    }
    connectivity(source, normal, size, &cells);
}

#[test]
#[ignore = "release G4: flood every 40³ box and each edge across adjacent levels"]
fn drawn_edges_and_corners_stay_closed_and_grounded() {
    std::thread::scope(|scope| {
        for land in [heimat, cinder, kiesel, cliff, cliff_dry, sea] {
            scope.spawn(move || {
                let plain = land();
                for source in [&plain, &plain.render_cover()] {
                    for normal in places() {
                        for level in 0..=9.min(source.cube().root_level()) {
                            regular(
                                source,
                                normal,
                                level,
                                4096.min(source.frame.half_edge_i() as i32 / 2),
                            );
                            if normal.y == 0 {
                                regular(source, normal, level, 0);
                            }
                            if normal.length_squared() == 2 && level > 0 {
                                mixed(source, normal, level);
                            }
                        }
                    }
                }
            });
        }
    });
}
