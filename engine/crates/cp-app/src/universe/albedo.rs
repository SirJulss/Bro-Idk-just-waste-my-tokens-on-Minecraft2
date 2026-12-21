use super::smooth;
use cp_core::face::Face;
use cp_core::math::{DVec3, Vec3};
use std::{collections::BTreeMap, sync::LazyLock};
/// A root-cell column of a body face: the face index and the cell's two tangent lattice
/// indices (whole-body integers in root cells, UNIVERSUM.md §5.5).
pub(super) type Column = (u8, i64, i64);

/// One regular quad of a root-level mesh in whole-body lattice cells.
pub(super) struct RootQuad {
    pub face: Face,
    /// Lattice index of the quad's first cell, in root cells.
    pub cell: [i64; 3],
    pub width: u32,
    pub height: u32,
    /// Linear average colour of the quad's own material.
    pub colour: DVec3,
    pub tint_class: u32,
    /// Generated foliage, including species with an untinted texture.
    pub foliage: bool,
}

/// The candidates one root chunk gives: per column its outermost cell face (D19, L32 (1)).
#[derive(Clone, Default, PartialEq, Debug)]
pub(super) struct RootChunk {
    columns: BTreeMap<Column, (f64, DVec3)>,
}
impl RootChunk {
    /// Splits `quad` into root cells of `unit` m. A cell counts for the quad's face f when the
    /// centre of its face towards f, body-centred (`offset` is the lattice shift in m), has f as
    /// its dominant axis. The candidate holds that centre's height along f and the material
    /// colour times the ground tint at that centre.
    pub fn add(
        &mut self,
        quad: &RootQuad,
        unit: f64,
        offset: f64,
        tint: &impl Fn(Face, f64, f64) -> [u8; 4],
    ) {
        let f = quad.face;
        let (axis, u, v) = (f.axis(), f.u_axis(), f.v_axis());
        for a in 0..i64::from(quad.width) {
            for b in 0..i64::from(quad.height) {
                let mut cell = quad.cell;
                cell[u] += a;
                cell[v] += b;
                let mut centre = DVec3::from_array(cell.map(|i| (i as f64 + 0.5) * unit - offset));
                centre[axis] += if f.is_negative() { -0.5 } else { 0.5 } * unit;
                if Face::from_dominant_axis(centre) != f {
                    continue;
                }
                let height = centre[axis].abs();
                let colour = surface_colour(
                    quad.colour,
                    quad.tint_class,
                    quad.foliage,
                    tint(f, centre[u], centre[v]),
                );
                let entry = self
                    .columns
                    .entry((f.index() as u8, cell[u], cell[v]))
                    .or_insert((height, colour));
                if height > entry.0 {
                    *entry = (height, colour);
                }
            }
        }
    }
}

#[derive(Default)]
struct Root {
    chunk: RootChunk,
    /// The root finished its last build without a quad: its candidates do not count.
    void: bool,
}

/// D19: the mean colour of each body face's visible surface, cached (UNIVERSUM.md §5.5).
#[derive(Default)]
pub(super) struct BodyAlbedo {
    roots: BTreeMap<[i32; 3], Root>,
    faces: [Option<DVec3>; 6],
}
impl BodyAlbedo {
    /// A root chunk was prepared: `chunk` replaces every candidate it gave before.
    pub fn prepared(&mut self, pos: [i32; 3], chunk: RootChunk) {
        self.roots.insert(pos, Root { chunk, void: false });
        self.refresh();
    }
    /// The streamer's build state of a root chunk. A void root contributes no candidate and
    /// counts as contributed; a root that is no longer void counts again with the candidates of
    /// its last `prepared`.
    pub fn set_void(&mut self, pos: [i32; 3], void: bool) {
        if self.is_void(pos) == void {
            return;
        }
        if void {
            self.roots.entry(pos).or_default().void = true;
        } else if let Some(root) = self.roots.get_mut(&pos) {
            root.void = false;
        }
        self.refresh();
    }
    pub fn is_void(&self, pos: [i32; 3]) -> bool {
        self.roots.get(&pos).is_some_and(|r| r.void)
    }
    /// How many root chunks were prepared or are void.
    pub fn contributed(&self) -> usize {
        self.roots.len()
    }
    /// True once every one of the eight root chunks was prepared or is void.
    pub fn complete(&self) -> bool {
        self.contributed() >= 8
    }
    /// Per column the greatest height over all root chunks wins (the first chunk in key order
    /// on a tie), so the order of `prepared` does not matter. Unweighted mean per face.
    fn refresh(&mut self) {
        let mut best = BTreeMap::<Column, (f64, DVec3)>::new();
        for root in self.roots.values().filter(|r| !r.void) {
            for (column, candidate) in &root.chunk.columns {
                let entry = best.entry(*column).or_insert(*candidate);
                if candidate.0 > entry.0 {
                    *entry = *candidate;
                }
            }
        }
        let mut sums = [(DVec3::ZERO, 0u64); 6];
        for ((f, _, _), (_, colour)) in &best {
            sums[usize::from(*f)].0 += *colour;
            sums[usize::from(*f)].1 += 1;
        }
        self.faces = sums.map(|(sum, n)| (n > 0).then(|| sum / n as f64));
    }
    /// The six face colours: `fallback` (the system file's `albedo · tint`) on every face until
    /// the body is complete, afterwards on faces without any candidate.
    pub fn faces(&self, fallback: DVec3) -> [DVec3; 6] {
        if !self.complete() {
            return [fallback; 6];
        }
        self.faces.map(|f| f.unwrap_or(fallback))
    }
}

static TINTS: LazyLock<[Vec3; 4]> =
    LazyLock::new(|| crate::scene::sky::daylight(crate::scene::sky::Sun::default_from(0.0)).tints);

/// Colour of a first-hit cell. The woodland endpoints are shared with
/// the distant crowns in the painted G-buffer. Those face texels are valid
/// for grass and stone too, without dimming their climate tint.
pub(super) fn surface_colour(
    colour: DVec3,
    tint_class: u32,
    foliage: bool,
    mut map: [u8; 4],
) -> DVec3 {
    let rgb = match map[3] {
        238 => [56., 103., 75.],
        246 => [88., 126., 69.],
        248 => [136., 161., 79.],
        250 => [191., 137., 48.],
        _ => return colour * ground_tint(map, tint_class),
    };
    if foliage {
        return (DVec3::from_array(rgb) / 255.).powf(2.2);
    }
    map[3] = 255;
    colour * ground_tint(map, tint_class)
}

/// Large-area mean of the far-terrain tint in land.wgsl. The sub-texel
/// grass and crown noise are integrated at their neutral mean.
pub(super) fn ground_tint(map: [u8; 4], class: u32) -> DVec3 {
    if class == 0 {
        return DVec3::ONE;
    }
    let base = TINTS[class as usize].as_dvec3();
    if class == 3 {
        return base;
    }
    let [dry, wood, alpine, weight] = map.map(|v| f64::from(v) / 255.0);
    let dryness = (0.5 + 0.55 * (2.0 * dry - 1.0)).clamp(0.0, 1.0);
    let meadow = DVec3::new(0.80, 0.96, 1.10)
        .lerp(DVec3::new(1.22, 1.08, 1.24), smooth(0.0, 0.5, dryness))
        .lerp(DVec3::new(2.4, 1.15, 1.7), smooth(0.8, 1.0, dryness))
        .lerp(DVec3::new(1.3, 0.97, 2.0), 0.8 * alpine * weight);
    if class == 2 {
        return base * DVec3::ONE.lerp(meadow / meadow.y, 0.35);
    }
    base * meadow
        * DVec3::ONE.lerp(
            DVec3::new(0.8, 0.86, 0.92),
            smooth(0.45, 0.85, wood) * weight,
        )
}

/// D19 against a first-hit control on a synthetic body of 16 m root cells whose lattice is
/// shifted against its centre: sea over a sea floor, a floating canopy over ground and sea, and
/// a shaft from the −X surface to the centre, whose end wall and the canopy cell above its
/// mouth are candidates of one column from two root chunks.
#[cfg(test)]
mod tests {
    use super::*;

    const N: i64 = 16;
    const UNIT: f64 = 16.0;
    const OFFSET: f64 = 37.0;
    const FALLBACK: DVec3 = DVec3::new(0.9, 0.8, 0.7);

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Kind {
        Air,
        Rock,
        Water,
        Leaf,
    }
    impl Kind {
        fn material(self) -> (DVec3, u32) {
            match self {
                Kind::Rock => (DVec3::new(0.42, 0.36, 0.30), 1),
                Kind::Water => (DVec3::new(0.05, 0.12, 0.30), 0),
                Kind::Leaf => (DVec3::new(0.10, 0.30, 0.08), 2),
                Kind::Air => unreachable!("air has no face"),
            }
        }
    }
    #[derive(Clone, Copy)]
    struct World {
        sea: bool,
        canopy_over_shaft: bool,
    }
    const FULL: World = World {
        sea: true,
        canopy_over_shaft: true,
    };
    /// Body-centred position in root cells.
    fn cells(p: [f64; 3]) -> DVec3 {
        DVec3::from_array(p) - DVec3::splat(OFFSET / UNIT)
    }
    fn tint(f: Face, a: f64, b: f64) -> [u8; 4] {
        let cell = |x: f64| (x / UNIT).floor() as i64;
        let byte =
            |k: i64| (cell(a) * k + cell(b) * (k + 6) + f.index() as i64 * 29).rem_euclid(256);
        [byte(31) as u8, byte(17) as u8, byte(5) as u8, 255]
    }
    fn step(mut c: [i64; 3], f: Face) -> [i64; 3] {
        c[f.axis()] += if f.is_negative() { -1 } else { 1 };
        c
    }

    #[test]
    fn only_natural_woodland_uses_the_crown_endpoints() {
        let foliage = RootQuad {
            face: Face::PosZ,
            cell: [0; 3],
            width: 1,
            height: 1,
            colour: DVec3::splat(0.7),
            tint_class: 0,
            foliage: true,
        };
        let surface = |q: &RootQuad, key| {
            let mut chunk = RootChunk::default();
            chunk.add(q, 4., 0., &|_, _, _| [128, 128, 0, key]);
            chunk.columns[&(4, 0, 0)].1
        };
        assert_eq!(surface(&foliage, 255), foliage.colour);
        let green = surface(&foliage, 246);
        let autumn = surface(&foliage, 250);
        let spruce = surface(&foliage, 238);
        let birch = surface(&foliage, 248);
        assert!(birch.x > green.x && birch.y > green.y && birch.y > birch.x);
        assert!(autumn.x > green.x && green.x > spruce.x);
        assert!(green.y > green.x && spruce.z > green.z);
        let rock = RootQuad {
            foliage: false,
            ..foliage
        };
        assert_eq!(surface(&rock, 250), rock.colour);
    }

    impl World {
        fn kind(self, c: [i64; 3]) -> Kind {
            if c.iter().any(|i| !(-N..N).contains(i)) {
                return Kind::Air;
            }
            if c[1] == 2 && c[2] == 2 && c[0] < 2 {
                return if self.canopy_over_shaft && c[0] == -9 {
                    Kind::Leaf
                } else {
                    Kind::Air
                };
            }
            let p = cells(c.map(|i| i as f64 + 0.5));
            let m = p.abs().max_element();
            let bump = f64::from(u8::from(
                (c[0] * 7 + c[1] * 13 + c[2] * 5).rem_euclid(3) == 0,
            ));
            if m <= 7.0 + bump {
                Kind::Rock
            } else if self.sea && m <= 8.6 && Face::from_dominant_axis(p).axis() != 2 {
                Kind::Water
            } else if m > 10.0 && m <= 11.0 && (c[0] + c[1] + c[2]).rem_euclid(4) == 0 {
                Kind::Leaf
            } else {
                Kind::Air
            }
        }
        /// The face of `c` towards `f` that a mesher emits: against air, or a solid against
        /// the fluid that covers it.
        fn exposed(self, c: [i64; 3], f: Face) -> Option<Kind> {
            let (a, b) = (self.kind(c), self.kind(step(c, f)));
            (a != Kind::Air && (b == Kind::Air || (b == Kind::Water && a != Kind::Water)))
                .then_some(a)
        }
        /// The candidates of root chunk `pos`, from quads merged along u as a mesher's are.
        fn chunk(self, pos: [i32; 3]) -> RootChunk {
            let mut out = RootChunk::default();
            let lo = pos.map(|p| i64::from(p) * N);
            for f in Face::ALL {
                let (u, v, w) = (f.u_axis(), f.v_axis(), f.axis());
                for k in 0..N {
                    for j in 0..N {
                        let mut i = 0;
                        while i < N {
                            let mut c = lo;
                            c[w] += k;
                            c[v] += j;
                            c[u] += i;
                            let Some(kind) = self.exposed(c, f) else {
                                i += 1;
                                continue;
                            };
                            let mut width = 1;
                            while i + width < N {
                                let mut next = c;
                                next[u] += width;
                                if self.exposed(next, f) != Some(kind) {
                                    break;
                                }
                                width += 1;
                            }
                            let (colour, tint_class) = kind.material();
                            out.add(
                                &RootQuad {
                                    face: f,
                                    cell: c,
                                    width: width as u32,
                                    height: 1,
                                    colour,
                                    tint_class,
                                    foliage: kind == Kind::Leaf,
                                },
                                UNIT,
                                OFFSET,
                                &tint,
                            );
                            i += width;
                        }
                    }
                }
            }
            out
        }
        fn body(self, order: impl Iterator<Item = [i32; 3]>) -> BodyAlbedo {
            let mut body = BodyAlbedo::default();
            for pos in order {
                body.prepared(pos, self.chunk(pos));
            }
            body
        }
        /// Orthographic first hit per column: march against `f` from outside and take the first
        /// emitted face whose centre lies on face `f` of the body. Returns the face means, the
        /// mean over every such face of a column (the rule of round 3) and the winners.
        #[allow(clippy::type_complexity)]
        fn control(self) -> ([DVec3; 6], [DVec3; 6], Vec<(Face, [i64; 3], Kind, u32)>) {
            let mut first = [(DVec3::ZERO, 0u32); 6];
            let mut every = [(DVec3::ZERO, 0u32); 6];
            let mut winners = Vec::new();
            for f in Face::ALL {
                let (u, v, w) = (f.u_axis(), f.v_axis(), f.axis());
                for a in -N..N {
                    for b in -N..N {
                        let mut hits = 0;
                        for depth in 0..2 * N {
                            let mut c = [0; 3];
                            c[u] = a;
                            c[v] = b;
                            c[w] = if f.is_negative() {
                                depth - N
                            } else {
                                N - 1 - depth
                            };
                            let Some(kind) = self.exposed(c, f) else {
                                continue;
                            };
                            let mut centre = c.map(|i| i as f64 + 0.5);
                            centre[w] += if f.is_negative() { -0.5 } else { 0.5 };
                            let centre = cells(centre) * UNIT;
                            if Face::from_dominant_axis(centre) != f {
                                continue;
                            }
                            let (colour, class) = kind.material();
                            let rgb = colour * ground_tint(tint(f, centre[u], centre[v]), class);
                            every[f.index()].0 += rgb;
                            every[f.index()].1 += 1;
                            if hits == 0 {
                                first[f.index()].0 += rgb;
                                first[f.index()].1 += 1;
                                winners.push((f, c, kind, 0));
                            }
                            hits += 1;
                        }
                        if hits > 0 {
                            winners.last_mut().expect("a hit").3 = hits;
                        }
                    }
                }
            }
            let mean = |s: [(DVec3, u32); 6]| s.map(|(sum, n)| sum / f64::from(n));
            (mean(first), mean(every), winners)
        }
    }
    fn roots() -> impl DoubleEndedIterator<Item = [i32; 3]> {
        (0..8).map(|i| [(i & 1) - 1, ((i >> 1) & 1) - 1, (i >> 2) - 1])
    }
    fn worst(measured: [DVec3; 6], control: [DVec3; 6]) -> f64 {
        measured
            .iter()
            .zip(control)
            .map(|(m, c)| ((*m - c) / c).abs().max_element())
            .fold(0.0, f64::max)
    }

    #[test]
    fn d19_is_the_first_hit_surface_with_sea_canopy_and_a_column_across_root_chunks() {
        let (first, every, winners) = FULL.control();
        let measured = FULL.body(roots()).faces(FALLBACK);
        let error = worst(measured, first);
        assert!(error < 0.01, "D19 against the first hit: {error}");
        // The control would not notice a wrong rule unless buried faces change the mean.
        assert!(worst(every, first) > 0.05);
        // Sea over its floor, canopy over ground, both as the winning face of their column.
        let buried = |kind| winners.iter().filter(|w| w.2 == kind && w.3 > 1).count();
        assert!(buried(Kind::Water) > 100 && buried(Kind::Leaf) > 20);
        // The shaft's column on −X: the canopy cell in root chunk −1 over the end wall in 0.
        let shaft = |w: &&(Face, [i64; 3], Kind, u32)| w.0 == Face::NegX && w.1[1..] == [2, 2];
        assert_eq!(
            winners.iter().find(shaft),
            Some(&(Face::NegX, [-9, 2, 2], Kind::Leaf, 2))
        );
        // Without the canopy the end wall wins, a candidate of the other root chunk.
        let open = World {
            canopy_over_shaft: false,
            ..FULL
        };
        let (first, _, winners) = open.control();
        assert_eq!(
            winners.iter().find(shaft),
            Some(&(Face::NegX, [2, 2, 2], Kind::Rock, 1))
        );
        assert!(worst(open.body(roots()).faces(FALLBACK), first) < 0.01);
        // The order of the root chunks does not matter, nor does a retry.
        let mut reversed = FULL.body(roots().rev());
        assert_eq!(reversed.faces(FALLBACK), measured);
        reversed.prepared([0, -1, 0], FULL.chunk([0, -1, 0]));
        assert_eq!(reversed.faces(FALLBACK), measured);
    }

    #[test]
    fn a_reprepared_chunk_replaces_its_candidates() {
        let dry = World { sea: false, ..FULL };
        let mut body = FULL.body(roots());
        let wet = body.faces(FALLBACK);
        // The sea drains: every root chunk is prepared again, in another order.
        for pos in roots().rev() {
            body.prepared(pos, dry.chunk(pos));
        }
        let drained = body.faces(FALLBACK);
        assert!(worst(drained, dry.control().0) < 0.01);
        assert!(worst(drained, wet) > 0.05);
        assert_eq!(drained, dry.body(roots()).faces(FALLBACK));
        // One chunk alone: its old candidates are gone, the other seven stay.
        body.prepared([0, 0, 0], FULL.chunk([0, 0, 0]));
        let mut mixed = dry.body(roots().filter(|p| *p != [0, 0, 0]));
        mixed.prepared([0, 0, 0], FULL.chunk([0, 0, 0]));
        assert_eq!(body.faces(FALLBACK), mixed.faces(FALLBACK));
        for pos in roots() {
            body.prepared(pos, FULL.chunk(pos));
        }
        assert_eq!(body.faces(FALLBACK), wet);
    }

    #[test]
    fn the_system_albedo_serves_until_all_eight_roots_contributed() {
        let mut body = BodyAlbedo::default();
        for pos in roots().take(7) {
            body.prepared(pos, FULL.chunk(pos));
            assert_eq!(body.faces(FALLBACK), [FALLBACK; 6]);
        }
        // The eighth root finishes without a quad: it contributes nothing and counts.
        body.set_void([0, 0, 0], true);
        assert!(body.complete());
        let seven = body.faces(FALLBACK);
        assert!(seven.iter().all(|f| *f != FALLBACK));
        // Its mesh arrives after all, then it turns void again and drops its candidates.
        body.prepared([0, 0, 0], FULL.chunk([0, 0, 0]));
        assert_eq!(body.faces(FALLBACK), FULL.body(roots()).faces(FALLBACK));
        body.set_void([0, 0, 0], true);
        assert_eq!(body.faces(FALLBACK), seven);
        body.set_void([0, 0, 0], false);
        assert_eq!(body.faces(FALLBACK), FULL.body(roots()).faces(FALLBACK));
        // A body of eight void roots keeps the system albedo on every face.
        let mut void = BodyAlbedo::default();
        for pos in roots() {
            void.set_void(pos, false);
            assert!(!void.complete());
            void.set_void(pos, true);
        }
        assert!(void.complete());
        assert_eq!(void.faces(FALLBACK), [FALLBACK; 6]);
    }
}
