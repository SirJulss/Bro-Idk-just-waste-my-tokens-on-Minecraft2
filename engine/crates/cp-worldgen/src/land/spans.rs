//! Lattice-aligned site bins and finite vertical interval lists (T2, T4).
use super::{
    LandDef, LandSource, Round, RoundClass,
    forms::{Footprint, Interval},
};
use crate::{CubeShape, WorldgenError, cube::shape::CubeFrame, region::Region};
use cp_core::det::{max, min};
use cp_core::face::Face;
use std::collections::BTreeMap;

/// Axis-aligned solid in face coordinates, all bounds half open, in whole metres.
/// Several boxes can describe the piers and lintel of one arch.
#[derive(Clone, Copy, Debug)]
pub struct BoxSpan {
    pub face: Face,
    pub u: [i32; 2],
    pub v: [i32; 2],
    pub height: [i32; 2],
}

impl BoxSpan {
    /// Keep a full root-cell clearance on all four sides. Even the widest
    /// moved joint then cannot project a span into another chart's cone.
    pub(super) fn clear_of_edges(&self, cube: CubeShape) -> bool {
        let reach = i64::from(cube.edge / 2) - (1_i64 << cube.root_level());
        [self.u, self.v]
            .into_iter()
            .all(|[a, b]| i64::from(a) >= -reach && i64::from(b) <= reach)
    }

    /// There is no dropped part of a box within the root. Above the
    /// root it contributes no geometry to the body.
    pub fn last_level(&self, cube: crate::CubeShape) -> u8 {
        cube.root_level()
    }

    /// Greatest omitted upper height in metres, relative to the datum.
    pub fn rest(&self, cube: crate::CubeShape, level: u8) -> i32 {
        if level > self.last_level(cube) {
            self.height[1]
        } else {
            0
        }
    }

    /// Point rule for a single metre column in this face's chart.
    pub fn eval(&self, face: Face, u: i32, v: i32) -> Option<[i32; 2]> {
        self.interval(face, [u, u.checked_add(1)?], [v, v.checked_add(1)?])
    }

    /// Unrounded height interval over a half-open chart rectangle in metres.
    pub fn interval(&self, face: Face, u: [i32; 2], v: [i32; 2]) -> Option<[i32; 2]> {
        if u[0] >= u[1] || v[0] >= v[1] {
            return None;
        }
        let axis = |p: [i32; 2]| Interval(f64::from(p[0]), f64::from(p[1]));
        self.meets(face, axis(u), axis(v)).then_some(self.height)
    }

    pub(super) fn meets(&self, face: Face, u: Interval, v: Interval) -> bool {
        let hit = |[a, b]: [i32; 2], r: Interval| f64::from(a) < r.1 && f64::from(b) > r.0;
        self.face == face && hit(self.u, u) && hit(self.v, v)
    }
}

// Every span field below the bin level is queried on the finest bins.
// Higher levels use their own aggregate bin to keep the entries ordered
// without per-query sorting or duplicate visits.
const BIN: u8 = 8;
type Bins = BTreeMap<(usize, i64, i64), Vec<usize>>;
#[derive(Debug, Clone)]
pub(super) struct SitePlan {
    offset: i64,
    spans: Vec<Bins>,
    rounds: Vec<Bins>,
}

fn index(t: f64, offset: i64, level: u8) -> i64 {
    (t.floor() as i64).saturating_add(offset) >> level
}

impl SitePlan {
    pub fn new(def: &LandDef, frame: CubeFrame, root: u8) -> Result<Self, WorldgenError> {
        let offset = frame.offset();
        let r = frame.half_edge();
        let mut spans = vec![Bins::new(); usize::from(root.saturating_sub(BIN)) + 1];
        let mut rounds = vec![Bins::new(); def.rounds.len()];
        // Bound index work even for a malformed moon-sized profile. Each
        // directory entry costs at least a key and an index under T4.
        let mut references = 0usize;
        let mut put = |bins: &mut Bins, face: Face, u, v, id| {
            references += 1;
            if references > 1_048_576 {
                return Err(WorldgenError::InvalidConfig(
                    "site index exceeds 8 MiB of references".into(),
                ));
            }
            bins.entry((face.index(), u, v)).or_default().push(id);
            Ok(())
        };
        for (i, b) in def.spans.iter().enumerate() {
            for (j, bins) in spans.iter_mut().enumerate() {
                let level = BIN + j as u8;
                let range = |[a, b]: [i32; 2]| {
                    ((i64::from(a) + offset) >> level)..=((i64::from(b) - 1 + offset) >> level)
                };
                for u in range(b.u) {
                    for v in range(b.v) {
                        put(bins, b.face, u, v, i)?;
                    }
                }
            }
        }
        // Round profiles are 3-D. Project the entire support cube onto each
        // chart it intersects, even if the centre is on an adjacent face.
        for (class, bins) in def.rounds.iter().zip(&mut rounds) {
            for (i, site) in class.sites.iter().enumerate() {
                let reach =
                    site.radius * class.knots[class.knots.len() - 1].0 + class.roughness_m + 1e-7;
                if !reach.is_finite() {
                    return Err(WorldgenError::InvalidConfig(
                        "non-finite round support".into(),
                    ));
                }
                for face in Face::ALL {
                    let chart = if face.is_negative() { -r } else { r };
                    if (site.centre[face.axis()] - chart).abs() > reach {
                        continue;
                    }
                    let range = |axis: usize| {
                        let q = site.centre[axis];
                        index(max(-r, q - reach), offset, BIN)
                            ..=index(min(r, q + reach), offset, BIN)
                    };
                    for u in range(face.u_axis()) {
                        for v in range(face.v_axis()) {
                            put(bins, face, u, v, i)?;
                        }
                    }
                }
            }
        }
        Ok(Self {
            offset,
            spans,
            rounds,
        })
    }

    fn span_bins(&self, level: u8) -> &Bins {
        &self.spans[usize::from(level.saturating_sub(BIN))]
    }
}

/// A whole-volume bound has no chart and includes every site. Point and
/// interval queries visit only bins touched on the reference shell. A site
/// may occur more than once in an interval: classes combine by min/max.
pub(super) fn rounds<'a>(
    plan: Option<&'a SitePlan>,
    class: usize,
    data: &'a RoundClass,
    f: Footprint,
    r: f64,
) -> impl Iterator<Item = &'a Round> {
    let chart = plan.and_then(|plan| {
        (0..3)
            .find(|&a| f.lo[a].abs() == r && f.hi[a] == f.lo[a])
            .map(|a| (plan, Face::from_axis(a, f.lo[a] < 0.)))
    });
    let all = data
        .sites
        .iter()
        .take(if chart.is_none() { data.sites.len() } else { 0 });
    all.chain(chart.into_iter().flat_map(move |(plan, face)| {
        let range =
            move |a: usize| index(f.lo[a], plan.offset, BIN)..=index(f.hi[a], plan.offset, BIN);
        range(face.u_axis()).flat_map(move |x| {
            range(face.v_axis()).flat_map(move |z| {
                plan.rounds[class]
                    .get(&(face.index(), x, z))
                    .into_iter()
                    .flatten()
                    .map(move |&i| &data.sites[i])
            })
        })
    }))
}

/// Sorted by bottom. Union after outward rounding, without bridging a free row.
#[derive(Clone, Copy, Default)]
pub(super) struct Spans {
    entries: [(i64, i64); 8],
    len: usize,
}

impl Spans {
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn contains(&self, row: i64) -> bool {
        self.entries[..self.len]
            .iter()
            .any(|&(a, b)| a <= row && row < b)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (i64, i64)> + '_ {
        self.entries[..self.len].iter().copied()
    }

    fn push(&mut self, (lo, hi): (i64, i64)) -> Result<(), CapacityExceeded> {
        if self.len > 0 {
            let last = &mut self.entries[self.len - 1];
            if lo <= last.1 {
                last.1 = last.1.max(hi);
                return Ok(());
            }
        }
        *self.entries.get_mut(self.len).ok_or(CapacityExceeded)? = (lo, hi);
        self.len += 1;
        Ok(())
    }
}

#[derive(Debug)]
struct CapacityExceeded;

impl LandSource {
    pub(super) fn span_rows(&self, l: u8, b: &BoxSpan) -> (i64, i64) {
        (
            self.row(l, b.face, f64::from(b.height[0]), false),
            self.row(l, b.face, f64::from(b.height[1]), true),
        )
    }

    pub(super) fn spans(&self, l: u8, face: Face, u: Interval, v: Interval) -> Spans {
        let mut spans = Spans::default();
        if l > self.cube().root_level() || self.def.spans.is_empty() {
            return spans;
        }
        // The midpoint of a drawn interior cell remains in its nominal
        // lattice cell, even where one joint moved by half a cell. Looking
        // up the lower endpoint instead can select the exterior bin.
        let bin = |a: Interval| index((a.0 + a.1) * 0.5, self.frame.offset(), l.max(BIN));
        if let Some(ids) = self.plan.span_bins(l).get(&(face.index(), bin(u), bin(v))) {
            for &id in ids {
                let b = &self.def.spans[id];
                if b.meets(face, u, v) {
                    spans
                        .push(self.span_rows(l, b))
                        .expect("span capacity validated at load");
                }
            }
        }
        spans
    }

    /// The horizontal box is in nominal chart cells. Test the actual
    /// outward-rounded rows at each descendant scale, without assuming
    /// that moved planes at two levels are nested.
    pub(super) fn span_class(
        &self,
        l: u8,
        face: Face,
        local: Region,
        subtree: bool,
    ) -> (bool, bool) {
        if self.def.spans.is_empty() {
            return (false, false);
        }
        let mut hit = false;
        let mut full = false;
        let first = if subtree { 0 } else { l };
        for level in first..=l.min(self.cube().root_level()) {
            let bins = self.plan.span_bins(level);
            let scale = l - level;
            let axis = |a: usize| {
                Interval(
                    self.plane(level, local.min[a] << scale),
                    self.plane(level, local.max[a] << scale),
                )
            };
            let (u, v) = (axis(0), axis(2));
            let lo = local.min[1] << scale;
            let hi = local.max[1] << scale;
            let bin = |t| index(t, self.frame.offset(), level.max(BIN));
            let r = self.frame.half_edge();
            let rows = bin(max(-r, u.0))..=bin(min(r, u.1 - 1.));
            for (_, ids) in rows.flat_map(|x| {
                let key = |z| (face.index(), x, bin(z));
                bins.range(key(v.0)..=key(v.1 - 1.))
            }) {
                for &id in ids {
                    let b = &self.def.spans[id];
                    if !b.meets(face, u, v) {
                        continue;
                    }
                    let (bot, top) = self.span_rows(level, b);
                    if lo >= top || hi <= bot {
                        continue;
                    }
                    if subtree {
                        return (true, false);
                    }
                    hit = true;
                    let encloses =
                        |q: Interval, [a, b]: [i32; 2]| f64::from(a) <= q.0 && q.1 <= f64::from(b);
                    full |= lo >= bot && hi <= top && encloses(u, b.u) && encloses(v, b.v);
                }
            }
        }
        (hit, full)
    }

    /// Validate each occupied bin separately. At L8+ a bin is one cell.
    /// Finer levels need at most 256² columns per bin. Rectangle endpoints
    /// partition them into strips with identical active sets, including
    /// strip ends where a bridging span can vanish and expose two bands.
    pub(super) fn fits(&self) -> bool {
        for l in 0..=self.cube().root_level() {
            let limit = if l == 0 { 3 } else { 8 };
            for (&(_, x, z), ids) in self.plan.span_bins(l) {
                if ids.len() <= limit {
                    continue;
                }
                if l >= BIN {
                    let mut bands = Spans::default();
                    for &id in ids {
                        if bands.push(self.span_rows(l, &self.def.spans[id])).is_err() {
                            return false;
                        }
                    }
                    continue;
                }
                let size = 1_i64 << (BIN - l);
                let mut cuts = [vec![], vec![]];
                let mut boxes = Vec::with_capacity(ids.len());
                for &id in ids {
                    let b = &self.def.spans[id];
                    let mut bounds = [[0_i64; 2]; 2];
                    let o = self.frame.offset();
                    for (axis, ([a, b], k)) in [(b.u, x), (b.v, z)].into_iter().enumerate() {
                        let lo = ((i64::from(a) + o) >> l).max(k * size);
                        let hi = (((i64::from(b) + o - 1) >> l) + 1).min((k + 1) * size);
                        bounds[axis] = [lo, hi];
                        cuts[axis].extend([lo, hi]);
                    }
                    boxes.push((bounds, self.span_rows(l, b)));
                }
                for v in &mut cuts {
                    v.sort_unstable();
                    v.dedup();
                }
                for &a in &cuts[0] {
                    let mut columns = vec![Spans::default(); cuts[1].len()];
                    for &([[x0, x1], [z0, z1]], h) in &boxes {
                        if a < x0 || a >= x1 {
                            continue;
                        }
                        let lo = cuts[1].partition_point(|&z| z < z0);
                        let hi = cuts[1].partition_point(|&z| z < z1);
                        for col in &mut columns[lo..hi] {
                            if col.push(h).is_err() || col.len > limit {
                                return false;
                            }
                        }
                    }
                }
            }
        }
        true
    }

    pub(super) fn span(&self, l: u8, k: i64) -> Interval {
        Interval(self.plane(l, k), self.plane(l, k + 1))
    }

    pub(super) fn clipped(&self, l: u8, k: i64) -> Interval {
        let t = self.span(l, k);
        let r = self.frame.half_edge();
        Interval(max(-r, min(r, t.0)), max(-r, min(r, t.1)))
    }
}

#[test]
fn lattice_aligned_bins_split_a_box_straddling_a_boundary() {
    let src = super::trials::build(
        1,
        super::trials::HOME,
        super::LandDef {
            spans: vec![BoxSpan {
                face: Face::PosZ,
                u: [170, 172],
                v: [170, 172],
                height: [0, 1],
            }],
            ..Default::default()
        },
    );
    assert_eq!(src.plan.spans[0].len(), 4);
}

#[test]
fn wide_interior_row_owns_its_nominal_bin_after_joint_motion() {
    let b = BoxSpan {
        face: Face::PosZ,
        u: [-19456, -19455],
        v: [0, 1],
        height: [0, 1],
    };
    let cube = CubeShape {
        grid_offset: -341,
        ..super::trials::HOME
    };
    let src = super::trials::build(
        1,
        cube,
        LandDef {
            rim: super::Rim::Sea,
            spans: vec![b],
            ..Default::default()
        },
    );
    let l = cube.root_level();
    let [u, v] = [b.u, b.v].map(|[a, _]| src.span(l, (i64::from(a) + src.frame.offset()) >> l));
    assert!(b.meets(b.face, u, v));
    assert!(!src.spans(l, b.face, u, v).is_empty());
}

#[test]
fn ninth_disjoint_band_fails_without_corrupting_entries() {
    let mut list = Spans::default();
    for i in 0..8 {
        list.push((2 * i, 2 * i + 1)).unwrap();
    }
    assert!(list.push((16, 17)).is_err());
    assert_eq!(list.len, 8);
    assert!(list.contains(14));
}

#[test]
fn round_support_is_indexed_on_the_adjacent_chart() {
    use super::{
        Metric,
        trials::{HOME, build},
    };
    use cp_core::math::DVec3;
    let c = RoundClass {
        through: 5,
        roughness_m: 7.,
        metric: Metric::Round,
        sites: vec![Round {
            centre: DVec3::new(20480. - 110., 12., 20480.),
            radius: 100.,
            relief: 1.,
        }],
        knots: vec![(0., 50.), (1.3, 25.), (1.5, 0.)],
    };
    let src = build(
        1,
        HOME,
        LandDef {
            rounds: vec![c],
            ..Default::default()
        },
    );
    let p = DVec3::new(20480., 12., 20480. - 40.);
    assert!(src.height(0, p) > 24.);
    assert!(src.interval(0, 0, Footprint::point(p)).1 >= src.height(0, p));
    let remote = Footprint::point(DVec3::new(-20480., 12., 0.));
    assert_eq!(
        rounds(Some(&src.plan), 0, &src.def.rounds[0], remote, 20480.).count(),
        0
    );
}

#[test]
#[allow(clippy::print_stderr)]
fn eight_hundred_spans_stay_local() {
    use super::trials::{HOME, build};
    let spans = (0..800)
        .map(|i| {
            let x = 512 * (i % 40) - 10_000;
            let z = 512 * (i / 40) - 5_000;
            BoxSpan {
                face: Face::PosZ,
                u: [x, x + 32],
                v: [z, z + 32],
                height: [200, 250],
            }
        })
        .collect();
    let now = std::time::Instant::now();
    let src = build(
        1,
        HOME,
        LandDef {
            spans,
            ..Default::default()
        },
    );
    eprintln!("800 spans: {:?}", now.elapsed());
    for l in 0..=HOME.root_level() {
        let bin = src.plan.span_bins(l);
        assert!(bin.values().all(|ids| ids.len() <= 9));
        for b in &src.def.spans {
            let [u, v] =
                [b.u, b.v].map(|[a, _]| src.span(l, (i64::from(a) + src.frame.offset()) >> l));
            let (lo, hi) = src.span_rows(l, b);
            let bands = src.spans(l, b.face, u, v);
            assert!(bands.contains(lo) && bands.contains(hi - 1));
        }
    }
}
