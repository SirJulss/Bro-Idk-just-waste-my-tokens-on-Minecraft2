//! CPU perspective plates for the land trials. Both primary and shadow rays walk the same
//! stepped voxel surface. Heimat uses flat swatches and the meadow tint field.

mod review;
mod volume;

use super::{LandSource, Rim, trees::LAST_TREE_LEVEL};
use crate::PaletteRole::{self, *};
use cp_core::{
    det::{clamp, cos, exp, max, min, sin},
    face::Face,
    math::{DVec2, DVec3 as V},
    noise::{gradient2, value2},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Biome {
    Heimat,
    Kiesel,
    Cinder,
}

#[test]
fn shared_tiles_match_two_independent_views() {
    let cube = crate::CubeShape {
        edge: 192,
        grid_offset: 0,
        sea_level: 0.,
    };
    let source = super::trials::build(1, cube, super::LandDef::default()).render_cover();
    let eye = [0.5, 0.5];
    let target = [10., 4.];
    let pitches = [1., -12.];
    let views = render_pair(&source, Biome::Heimat, eye, target, pitches, 32);
    for (i, z) in [1.7, 60.].into_iter().enumerate() {
        assert_eq!(
            views[i],
            render(&source, Biome::Heimat, eye, target, z, pitches[i], 32)
        );
    }
}

/// Body-frame XY in metres, eye elevation above the local voxel top, pitch positive up.
/// The returned RGB rows are top-down, 16:9 with a 60 degree vertical field of view.
pub(super) fn render(
    source: &LandSource,
    biome: Biome,
    eye_xy: [f64; 2],
    target_xy: [f64; 2],
    above_ground: f64,
    pitch_deg: f64,
    width: usize,
) -> Vec<[u8; 3]> {
    let [image] = render_views(
        source,
        biome,
        eye_xy,
        target_xy,
        [(above_ground, pitch_deg)],
        width,
    );
    image
}

/// Nominal horizontal split distances are independent of elevation, so the
/// 1.7 m and 60 m eyes share a single tile and tree cache at the same XY.
pub(super) fn render_pair(
    source: &LandSource,
    biome: Biome,
    eye_xy: [f64; 2],
    target_xy: [f64; 2],
    pitches: [f64; 2],
    width: usize,
) -> [Vec<[u8; 3]>; 2] {
    render_views(
        source,
        biome,
        eye_xy,
        target_xy,
        [(1.7, pitches[0]), (60., pitches[1])],
        width,
    )
}

fn render_views<const N: usize>(
    source: &LandSource,
    biome: Biome,
    eye_xy: [f64; 2],
    target_xy: [f64; 2],
    views: [(f64, f64); N],
    width: usize,
) -> [Vec<[u8; 3]>; N] {
    assert!(
        source.def.spans.is_empty(),
        "only solid columns on these plates"
    );
    let horizontal = (DVec2::from_array(target_xy) - DVec2::from_array(eye_xy))
        .normalize()
        .extend(0.);
    let right = horizontal.cross(V::Z);
    let xy = DVec2::from_array(eye_xy) + DVec2::splat(source.frame.offset() as f64);
    let field = Surface::new(source, xy, biome);
    let sun = match biome {
        Biome::Heimat if source.covers(3) => {
            // Morning at the authored meadow (08:30), epoch elsewhere.
            let morning = source
                .def
                .start
                .is_some_and(|[x, y, ..]| eye_xy == [f64::from(x) + 0.5, f64::from(y) + 0.5]);
            let angle = if morning { 52.5_f64 } else { 45. }.to_radians();
            V::new(sin(angle), 0., cos(angle))
        }
        Biome::Heimat => -right - 0.53 * horizontal + 0.57 * V::Z,
        Biome::Kiesel => right - 0.63 * horizontal + 0.58 * V::Z,
        Biome::Cinder => -right - 0.45 * horizontal + 0.52 * V::Z,
    }
    .normalize();
    views.map(|(above_ground, pitch_deg)| {
        let pitch = pitch_deg.to_radians();
        let aim = horizontal * cos(pitch) + V::Z * sin(pitch);
        let up = right.cross(aim);
        let eye = xy.extend(field.height(xy) + above_ground);
        let scene = Scene {
            field: &field,
            eye,
            biome,
            sun,
        };
        image(width, aim, up, |dir| scene.shade(dir))
    })
}

fn image(width: usize, aim: V, up: V, shade: impl Fn(V) -> V + Sync) -> Vec<[u8; 3]> {
    let right = aim.cross(up).normalize();
    let up = right.cross(aim);
    let height = width * 9 / 16;
    let focal = height as f64 * 3f64.sqrt() * 0.5;
    let mut image = vec![[0; 3]; width * height];
    // Rotated 4-sample pattern for narrow ledges. Small contact sheets use one sample.
    let offsets = [
        (0.375, 0.125),
        (0.875, 0.375),
        (0.125, 0.625),
        (0.625, 0.875),
    ];
    parallel_fill(&mut image, |i| {
        let x = (i % width) as f64 - width as f64 * 0.5;
        let y = height as f64 * 0.5 - (i / width) as f64;
        let sample = |(dx, dy): (f64, f64)| {
            let dir = (aim * focal + right * (x + dx) + up * (y - dy)).normalize();
            shade(dir)
        };
        let colour = if width >= 1280 {
            offsets.into_iter().map(sample).sum::<V>() * 0.25
        } else {
            sample((0.5, 0.5))
        };
        colour.to_array().map(|x| x.round() as u8)
    });
    image
}

fn parallel_fill<T: Send>(items: &mut [T], f: impl Fn(usize) -> T + Sync) {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    // Both the dense centre of the clipmap and the horizon stripe are expensive.
    // Stripe the rows across the workers while keeping adjacent writes together.
    let mut groups = Vec::new();
    groups.resize_with(threads, Vec::new);
    const STRIDE: usize = 256;
    for (i, chunk) in items.chunks_mut(STRIDE).enumerate() {
        groups[i % threads].push((i * STRIDE, chunk));
    }
    std::thread::scope(|s| {
        for group in groups {
            let f = &f;
            s.spawn(move || {
                for (start, chunk) in group {
                    for (j, item) in chunk.iter_mut().enumerate() {
                        *item = f(start + j)
                    }
                }
            });
        }
    });
}

// STREAMING §2.3 at nominal bias. Split by horizontal distance to a parent chunk,
// without velocity, transition history or additional silhouette refinement.
const SPLIT: [f64; 5] = [312., 624., 1247., 2494., 4988.];
const FAR: f64 = 9977.;
const TILE: i32 = 32;

fn level(eye: DVec2, x: i32, y: i32) -> u8 {
    for (i, distance) in SPLIT.iter().enumerate().rev() {
        let size = TILE << (i + 1);
        let delta = |origin: i32, c: f64| {
            let low = f64::from(origin.div_euclid(size) * size);
            c - clamp(c, low, low + f64::from(size))
        };
        let dx = delta(x, eye.x);
        let dy = delta(y, eye.y);
        if dx * dx + dy * dy >= distance * distance {
            return (i + 1) as u8;
        }
    }
    0
}

#[derive(Default)]
struct Tile {
    level: u8,
    high: i32,
    // Keep terrain and tree heights separate even on single-column L5 tiles.
    heights: Vec<i32>,
    cover: Cover,
}

// Compact column offsets into the tile's sparse stream of actual tree voxels.
// The end offset of the previous column is the start of this one.
#[derive(Clone, Copy)]
struct Finish {
    cap: PaletteRole,
    rock: PaletteRole,
    soil: PaletteRole,
    cap_rows: u8,
    shallow_rows: u8,
    end: usize,
}

impl Finish {
    // Grass wraps the lip. The single exposed snow block has white sides,
    // as in terrain.toml. A lower eye cannot see its horizontal face.
    fn side(self, depth_rows: f64) -> PaletteRole {
        if depth_rows <= f64::from(self.cap_rows) {
            self.cap
        } else if depth_rows <= f64::from(self.shallow_rows) {
            self.soil
        } else {
            self.rock
        }
    }
}

#[test]
fn vertical_faces_follow_the_cap_and_soil_rows() {
    let mut column = Finish {
        cap: Grass,
        rock: Slate,
        soil: Dirt,
        cap_rows: 1,
        shallow_rows: 3,
        end: 0,
    };
    assert_eq!(column.side(0.5), Grass);
    assert_eq!(column.side(1.5), Dirt);
    assert_eq!(column.side(3.5), Slate);
    column.cap_rows = 2;
    assert_eq!(column.side(1.5), Grass);
    assert_eq!(column.side(2.5), Dirt);
    column.cap = Snow;
    column.cap_rows = 1;
    column.soil = Slate;
    assert_eq!(column.side(0.5), Snow);
    assert_eq!(column.side(1.5), Slate);
}

struct Wood {
    top: i32,
    role: PaletteRole,
}

#[derive(Default)]
struct Cover {
    columns: Vec<Finish>,
    wood: Vec<Wood>,
    tint: [u8; 4],
}

impl Tile {
    fn new(source: &LandSource, eye: DVec2, x: i32, y: i32) -> Self {
        let l = level(eye, x, y);
        let mut high = i32::MIN;
        let n = TILE >> l;
        let mut heights = Vec::with_capacity((n * n) as usize);
        for j in 0..n {
            for i in 0..n {
                let u = i64::from((x >> l) + i);
                let v = i64::from((y >> l) + j);
                let h = source.drawn_top(l, Face::PosZ, u, v) as i32;
                high = high.max(h);
                heights.push(h);
            }
        }
        Self {
            level: l,
            high,
            heights,
            cover: Cover::default(),
        }
    }

    fn index(&self, x: i32, y: i32) -> usize {
        let n = TILE >> self.level;
        ((x & (n - 1)) + (y & (n - 1)) * n) as usize
    }

    fn height(&self, x: i32, y: i32) -> f64 {
        f64::from(self.heights[self.index(x, y)])
    }
}

struct Surface {
    tiles: Vec<Tile>,
    x0: i32,
    y0: i32,
    width: usize,
    high: f64,
}

struct Hit {
    p: V,
    normal: V,
    size: f64,
    distance: f64,
    role: PaletteRole,
}

impl Surface {
    fn new(source: &LandSource, eye: DVec2, biome: Biome) -> Self {
        let o = source.frame.offset() as f64;
        let r = source.frame.half_edge();
        let tile = |x: f64| (x / f64::from(TILE)).floor() as i32;
        let extent = |c| (tile(max(c - FAR, o - r)), tile(min(c + FAR, o + r - 1.)));
        let (x0, x1) = extent(eye.x);
        let (y0, y1) = extent(eye.y);
        let width = (x1 - x0 + 1) as usize;
        let mut tiles = Vec::new();
        tiles.resize_with(width * (y1 - y0 + 1) as usize, Tile::default);
        parallel_fill(&mut tiles, |i| {
            let x = (x0 + (i % width) as i32) * TILE;
            let y = (y0 + (i / width) as i32) * TILE;
            Tile::new(source, eye, x, y)
        });
        let mut field = Self {
            tiles,
            x0,
            y0,
            width,
            high: 0.,
        };
        if biome == Biome::Heimat {
            let mut covers = Vec::new();
            covers.resize_with(field.tiles.len(), Cover::default);
            parallel_fill(&mut covers, |i| field.cover(source, i));
            for (tile, cover) in field.tiles.iter_mut().zip(covers) {
                for voxel in &cover.wood {
                    tile.high = tile.high.max(voxel.top);
                }
                tile.cover = cover;
            }
        }
        field.high = f64::from(field.tiles.iter().map(|t| t.high).max().unwrap());
        field
    }

    // Reuse cached heights of neighbours on this level. At a level
    // transition the skin still needs the same-level halo used by fill.
    fn cover(&self, source: &LandSource, i: usize) -> Cover {
        let tile = &self.tiles[i];
        let l = tile.level;
        let n = TILE >> l;
        let u = (self.x0 + (i % self.width) as i32) * n;
        let v = (self.y0 + (i / self.width) as i32) * n;
        let face = Face::PosZ;
        let neighbor = |x: i32, y: i32| {
            if let Some(t) = self.tile(x.div_euclid(n), y.div_euclid(n))
                && t.level == l
            {
                t.heights[t.index(x, y)]
            } else {
                source.drawn_top(l, face, i64::from(x), i64::from(y)) as i32
            }
        };
        let palette = source.palette(face);
        let role = |id| {
            [
                Log,
                Leaves,
                LogSpruce,
                LeavesSpruce,
                LogBirch,
                LeavesBirch,
                LogCherry,
                LeavesCherry,
            ]
            .into_iter()
            .find(|&r| palette.state(r) == id)
            .expect("a tree uses a tree role")
        };
        let mut near = Vec::new();
        if l <= LAST_TREE_LEVEL {
            source.tree_voxels(l, u, v, n, &tile.heights, |idx, h, id| {
                near.push((idx, h, id))
            });
            // First write to air wins in the generator. Keep that order at overlaps.
            near.sort_by_key(|&(j, h, _)| (j, h));
            near.dedup_by_key(|v| (v.0, v.1));
        }
        let mut near = near.into_iter().peekable();
        let centre = |k| f64::from((k << l) + TILE / 2) - source.frame.offset() as f64;
        let mut out = Cover {
            columns: Vec::with_capacity(tile.heights.len()),
            wood: Vec::with_capacity(near.len()),
            tint: source.tint(face, centre(u), centre(v)),
        };
        for (j, &h) in tile.heights.iter().enumerate() {
            let x = u + j as i32 % n;
            let y = v + j as i32 / n;
            let around = [
                neighbor(x - 1, y),
                neighbor(x + 1, y),
                neighbor(x, y - 1),
                neighbor(x, y + 1),
            ];
            let layers = if l > LAST_TREE_LEVEL {
                let (layers, tree) = source.tree_voxel_far(l, x, y, h, around);
                if let Some((top, id)) = tree {
                    out.wood.push(Wood {
                        top,
                        role: role(id),
                    });
                }
                layers
            } else {
                while let Some((_, top, id)) = near.next_if(|v| v.0 == j) {
                    if top > h {
                        out.wood.push(Wood {
                            top,
                            role: role(id),
                        });
                    }
                }
                let (a, b) = source.frame.column_coords(l, i64::from(x), i64::from(y));
                let point = source.frame.column_point(face, a, b).0;
                source.layers(
                    &source.weights(point),
                    l,
                    f64::from(h),
                    around.map(f64::from),
                    source.water_level(face, a, b),
                )
            };
            // A sand cap can sit exactly on the sea plane. Only a
            // lower solid row leaves a water cell above the ground.
            let wet = source.def.rim == Rim::Sea && h == 0 && {
                let (u, v) = (i64::from(x), i64::from(y));
                let row = source.surface_row(l, face, u, v, source.ground(l, face, u, v));
                source.altitude(l, face, row) < 0.
            };
            out.columns.push(Finish {
                cap: if wet { Water } else { layers.cap },
                rock: layers.rock,
                soil: layers.soil,
                cap_rows: 1 + u8::from(layers.grass_lip),
                shallow_rows: 1 + (layers.soil_m >> l),
                end: out.wood.len(),
            });
        }
        out
    }

    fn tile(&self, x: i32, y: i32) -> Option<&Tile> {
        let u = (x - self.x0) as usize;
        if u >= self.width || y < self.y0 {
            return None;
        }
        self.tiles.get(u + (y - self.y0) as usize * self.width)
    }

    // Interpolate the same dry, wooded and alpine channels used by the
    // ground map, sampled at tile centres. Approximate the meadow's broad
    // fields and clumps in sRGB without adding a fine texture.
    fn grass(&self, p: DVec2) -> V {
        let q = p / f64::from(TILE) - DVec2::splat(0.5);
        let base = q.floor();
        let fract = q - base;
        let row = |y| {
            let sample = |x| {
                let [dry, wood, alpine, _] = self
                    .tile(x, y)
                    .map_or([128, 0, 0, 255], |tile| tile.cover.tint);
                V::new(f64::from(dry), f64::from(wood), f64::from(alpine)) / 255.
            };
            sample(base.x as i32).lerp(sample(base.x as i32 + 1), fract.x)
        };
        let tint = row(base.y as i32).lerp(row(base.y as i32 + 1), fract.y);
        let field = ramp(-0.4, 0.4, value2(15, p / 240.));
        let dry = 0.5 + 1.1 * (tint.x - 0.5) + 0.5 * (field - 0.5) + 0.06 * value2(6, p / 40.);
        let meadow = V::new(105., 151., 74.)
            .lerp(swatch(Grass), ramp(0., 0.5, dry))
            .lerp(V::new(183., 168., 110.), ramp(0.8, 1., dry))
            .lerp(V::new(128., 151., 109.), 0.8 * tint.z);
        let light = 1.
            + 0.09 * value2(43, p / 14.)
            + 0.07 * value2(23, p / 6.)
            + 0.06 * value2(51, p / 2.5);
        meadow * (light - 0.12 * ramp(0.45, 0.85, tint.y))
    }

    fn height(&self, p: DVec2) -> f64 {
        let x = p.x.floor() as i32;
        let y = p.y.floor() as i32;
        self.tile(x >> 5, y >> 5)
            .map_or(f64::NEG_INFINITY, |t| t.height(x >> t.level, y >> t.level))
    }

    /// Two-level grid traversal. The only early skips use the actual maximum
    /// of the tile and the lower endpoint of the ray segment through that tile.
    fn trace(&self, origin: V, dir: V) -> Option<Hit> {
        let mut tiles = Walk::new(origin, dir, f64::from(TILE), 0., V::Z);
        let limit = if dir.z > 0. {
            min(FAR, (self.high - origin.z) / dir.z)
        } else {
            FAR
        };
        while tiles.t < limit {
            let tile = self.tile(tiles.x, tiles.y)?;
            let end = min(limit, tiles.exit());
            let low = if dir.z < 0. { end } else { tiles.t };
            if origin.z + dir.z * low <= f64::from(tile.high) {
                let size = f64::from(1u32 << tile.level);
                let mut cells = Walk::new(origin, dir, size, tiles.t, tiles.normal);
                // Accumulated fine steps can undershoot a shared tile edge by a few ulps.
                while cells.t < end - 1e-8 {
                    let idx = tile.index(cells.x, cells.y);
                    let h = f64::from(tile.heights[idx]);
                    let z = origin.z + dir.z * cells.t;
                    let (mut distance, mut normal) = if z <= h {
                        (cells.t, cells.normal)
                    } else if dir.z < 0. {
                        ((h - origin.z) / dir.z, V::Z)
                    } else {
                        (f64::INFINITY, V::Z)
                    };
                    let mut surface_z = h;
                    let mut role = Stone;
                    if let Some(column) = tile.cover.columns.get(idx) {
                        role = if normal.z > 0. {
                            column.cap
                        } else {
                            column.side((h - z) / size)
                        };
                        let first = if idx == 0 {
                            0
                        } else {
                            tile.cover.columns[idx - 1].end
                        };
                        for tree in &tile.cover.wood[first..column.end] {
                            let hi = f64::from(tree.top);
                            let lo = hi - size;
                            // A horizontal ray can run underneath the crown.
                            // A rising shadow ray can strike its underside.
                            let (t, n, plane) = if z >= hi {
                                if dir.z >= 0. {
                                    continue;
                                }
                                ((hi - origin.z) / dir.z, V::Z, hi)
                            } else if z < lo {
                                if dir.z <= 0. {
                                    continue;
                                }
                                ((lo - origin.z) / dir.z, -V::Z, lo)
                            } else {
                                (cells.t, cells.normal, z)
                            };
                            if t <= distance {
                                distance = t;
                                surface_z = plane;
                                normal = n;
                                role = tree.role;
                            }
                        }
                    }
                    if distance <= min(cells.exit(), end) {
                        let mut p = origin + dir * distance;
                        if normal.z != 0. {
                            p.z = surface_z;
                        }
                        return Some(Hit {
                            p,
                            normal,
                            size,
                            distance,
                            role,
                        });
                    }
                    cells.advance();
                }
            }
            tiles.advance();
        }
        None
    }
}

struct Walk {
    x: i32,
    y: i32,
    sx: i32,
    sy: i32,
    tx: f64,
    ty: f64,
    dx: f64,
    dy: f64,
    t: f64,
    normal: V,
}

impl Walk {
    fn new(origin: V, dir: V, size: f64, t: f64, normal: V) -> Self {
        let start = |o: f64, d: f64| {
            let i = ((o + d * (t + 1e-7)) / size).floor() as i32;
            let step = if d < 0. { -1 } else { 1 };
            let next = if d == 0. {
                f64::INFINITY
            } else {
                (f64::from(i + i32::from(d > 0.)) * size - o) / d
            };
            (i, step, next, size / d.abs())
        };
        let (x, sx, tx, dx) = start(origin.x, dir.x);
        let (y, sy, ty, dy) = start(origin.y, dir.y);
        Self {
            x,
            y,
            sx,
            sy,
            tx,
            ty,
            dx,
            dy,
            t,
            normal,
        }
    }

    fn exit(&self) -> f64 {
        min(self.tx, self.ty)
    }

    fn advance(&mut self) {
        if self.tx < self.ty {
            self.x += self.sx;
            self.t = self.tx;
            self.tx += self.dx;
            self.normal = V::X * -f64::from(self.sx);
        } else {
            self.y += self.sy;
            self.t = self.ty;
            self.ty += self.dy;
            self.normal = V::Y * -f64::from(self.sy);
        }
    }
}

struct Scene<'a> {
    field: &'a Surface,
    eye: V,
    biome: Biome,
    sun: V,
}

fn ramp(a: f64, b: f64, x: f64) -> f64 {
    let t = clamp((x - a) / (b - a), 0., 1.);
    t * t * (3. - 2. * t)
}

impl Scene<'_> {
    fn sky(&self, dir: V) -> V {
        if self.biome == Biome::Kiesel {
            return V::new(1., 1., 3.);
        }
        let t = ramp(-0.02, 0.6, dir.z).sqrt();
        let (horizon, zenith, cloud) = match self.biome {
            Biome::Heimat => (
                V::new(255., 225., 189.),
                V::new(95., 151., 210.),
                V::new(255., 242., 217.),
            ),
            _ => (
                V::new(182., 174., 170.),
                V::new(44., 44., 54.),
                V::new(105., 101., 102.),
            ),
        };
        let uv = dir.truncate() / max(dir.z + 0.07, 0.04);
        let weather =
            value2(26, uv * 1.3) + 0.48 * value2(14, uv * 3.) + 0.25 * value2(17, uv * 6.4);
        let cover = if self.biome == Biome::Cinder {
            ramp(-0.8, 0.7, weather)
        } else {
            ramp(0.07, 0.62, weather)
        };
        horizon
            .lerp(zenith, t)
            .lerp(cloud, cover * ramp(0., 0.12, dir.z))
    }

    fn shade(&self, dir: V) -> V {
        let Some(hit) = self.field.trace(self.eye, dir) else {
            return self.sky(dir);
        };
        let n = hit.normal;
        let direct = n.dot(self.sun);
        let lit = direct > 0. && self.field.trace(hit.p + n * 0.001, self.sun).is_none();
        let strength = if lit { direct.sqrt() } else { 0. };
        let (ambient, light, haze, path) = match self.biome {
            Biome::Heimat => (
                V::new(0.49, 0.57, 0.71),
                V::new(0.67, 0.62, 0.47),
                V::new(145., 168., 206.),
                2800.,
            ),
            Biome::Kiesel => (
                V::new(0.34, 0.35, 0.4),
                V::new(1.01, 0.98, 0.94),
                V::new(122., 124., 143.),
                5100.,
            ),
            Biome::Cinder => (
                V::new(0.42, 0.44, 0.49),
                V::new(0.90, 0.86, 0.83),
                V::new(162., 158., 158.),
                1260.,
            ),
        };
        let light_level = if self.biome == Biome::Heimat {
            // Let the crests rise out of the denser haze at the foot of the mountains.
            exp(-hit.distance * (1. - 0.52 * ramp(110., 550., hit.p.z)) / path)
        } else {
            exp(-hit.distance / path)
        };
        let fog = |v| haze.lerp(v, light_level);
        if hit.role == Water && n.z > 0. {
            let sky = 0.32 * ramp(0.19, 1., 1. + dir.z);
            let water = swatch(Water) * (0.66 + strength * 0.44);
            return fog(water.lerp(V::new(170., 205., 226.), sky));
        }
        let (albedo, glow) = self.material(&hit);
        if matches!(
            hit.role,
            Leaves
                | LeavesBirch
                | LeavesCherry
                | LeavesSpruce
                | Log
                | LogBirch
                | LogCherry
                | LogSpruce
        ) {
            // Sky fill separates neighbouring dark facets even when
            // the morning sun is precisely parallel to the y faces.
            let sky_view = 1.02 + 0.17 * n.z + 0.10 * n.x - 0.09 * n.y;
            return fog(albedo * (ambient * sky_view + light * strength));
        }

        // Soften the fill light on receding slopes. True walls retain their facets.
        // Direct illumination and its shadow still use the actual voxel normal.
        let far = 0.65 * ramp(12., 230., hit.distance) + 0.35 * ramp(90., 650., hit.distance);
        let wall = if n.z == 0. {
            let front = self.field.height((hit.p + n * 0.01).truncate());
            let back = self.field.height((hit.p - n * 0.01).truncate());
            ramp(1., 3., (back - front) / hit.size)
        } else {
            0.
        };
        let grass = hit.role == Grass;
        let occlusion = self.occlusion(&hit) * if grass { 0.5 } else { 1. };
        let sky_view = if n.z > 0. || grass { 1. } else { 0.77 };
        let local = ambient * (sky_view * (1. - 0.55 * occlusion))
            + light * (strength * (1. - 0.20 * occlusion));
        let region = self.terrain_normal(&hit);
        let diffuse = local.lerp(
            ambient + light * max(0., region.dot(self.sun)).sqrt(),
            0.80 * far * (1. - 0.33 * wall),
        );
        fog(albedo * diffuse + glow)
    }

    // Sample the nearby horizon around the contact. Looking out from the wall
    // avoids counting its own column in the ambient occlusion.
    fn occlusion(&self, hit: &Hit) -> f64 {
        let xy = hit.p.truncate();
        if hit.normal.z == 0. {
            let front = hit.normal.truncate();
            let foot = self.field.height(xy + front * 0.001);
            let base = 1. - ramp(0., 1.5 * hit.size, hit.p.z - foot);
            let tangent = DVec2::new(-front.y, front.x);
            let mut corners = 0.;
            for sign in [-1., 1.] {
                let wall = self
                    .field
                    .height(xy + (tangent * sign + front) * hit.size * 0.65);
                corners += ramp(0., hit.size, wall - hit.p.z);
            }
            return 0.50 * base + corners * 0.20;
        }
        let mut occlusion = 0.;
        for axis in [DVec2::X, DVec2::Y, -DVec2::X, -DVec2::Y] {
            let near = self.field.height(xy + axis * (0.55 * hit.size)) - hit.p.z;
            let far = self.field.height(xy + axis * (3.5 * hit.size)) - hit.p.z;
            occlusion += ramp(0., 1.5 * hit.size, near) + ramp(0., 6. * hit.size, far) * 0.5;
        }
        min(1., occlusion * 0.38)
    }

    fn terrain_normal(&self, hit: &Hit) -> V {
        let xy = hit.p.truncate();
        let r = 5. + hit.distance * 0.007;
        let height = |axis: DVec2| {
            let h = self.field.height(xy + axis * r);
            if h.is_finite() { h } else { hit.p.z }
        };
        let slope = |d: DVec2| height(-d) - height(d);
        V::new(slope(DVec2::X), slope(DVec2::Y), 2. * r).normalize()
    }

    fn material(&self, hit: &Hit) -> (V, V) {
        if self.biome == Biome::Heimat {
            if hit.role == Grass {
                return (self.field.grass(hit.p.truncate()), V::ZERO);
            }
            return (home_colour(hit), V::ZERO);
        }
        let p = hit.p;
        let top = hit.normal.z > 0.;
        let uv = if top {
            p.truncate()
        } else if hit.normal.x != 0. {
            DVec2::new(p.y, p.z)
        } else {
            DVec2::new(p.x, p.z)
        };
        if self.biome == Biome::Kiesel {
            let silver = value2(29, uv * 0.057) + 0.42 * value2(41, uv * 0.43);
            let rock = V::new(142., 139., 142.).lerp(
                V::new(201., 198., 201.),
                ramp(-0.65, 0.86, silver + if top { 0.25 } else { -0.30 }),
            );
            return (rock, V::ZERO);
        }
        let ash = value2(47, uv * 0.055) + 0.45 * value2(53, uv * 0.48);
        let fissure = gradient2(56, uv * 0.085)
            + 0.14 * gradient2(37, uv * 0.48)
            + 0.055 * gradient2(38, uv * 1.97);
        let hot = ramp(0.14, 0.52, ash) * (1. - ramp(0.001, 0.016, fissure.abs()));
        let glow = V::new(213., 43., 9.) * (hot * (1. - ramp(130., 600., hit.distance)));
        let rock = V::new(53., 54., 57.).lerp(V::new(93., 89., 85.), ramp(-0.9, 0.87, ash));
        (rock, glow)
    }
}

// Approximate the linear-light foliage blend in the flat sRGB swatches.
fn home_colour(hit: &Hit) -> V {
    let colour = swatch(hit.role);
    let common = match hit.role {
        Leaves | LeavesBirch | LeavesCherry | LeavesSpruce => V::new(72., 95., 63.),
        Log | LogBirch | LogCherry | LogSpruce if hit.normal.z == 0. => V::new(97., 77., 60.),
        _ => return colour,
    };
    colour.lerp(common, 0.75 * ramp(75., 150., hit.distance))
}

fn swatch(role: PaletteRole) -> V {
    match role {
        Grass => V::new(133., 159., 79.),
        Dirt => V::new(120., 86., 63.),
        Clay => V::new(166., 115., 77.),
        Stone => V::new(150., 122., 119.),
        Slate => V::new(113., 103., 116.),
        Limestone => V::new(171., 145., 130.),
        Gravel => V::new(158., 138., 122.),
        Snow => V::new(243., 247., 250.),
        Sand => V::new(216., 184., 131.),
        Water => V::new(53., 116., 192.),
        Leaves => V::new(67., 108., 56.),
        LeavesSpruce => V::new(33., 66., 61.),
        LeavesBirch => V::new(119., 146., 72.),
        LeavesCherry => V::new(232., 145., 171.),
        LogBirch => V::new(187., 169., 144.),
        Log | LogSpruce | LogCherry => V::new(103., 69., 48.),
    }
}

#[test]
fn distant_bark_and_leaves_close_the_species_gap() {
    let mut hit = Hit {
        p: V::ZERO,
        normal: V::X,
        size: 1.,
        distance: 150.,
        role: Leaves,
    };
    for (a, b) in [(LeavesSpruce, LeavesBirch), (LogSpruce, LogBirch)] {
        hit.role = a;
        let first = home_colour(&hit);
        hit.role = b;
        let second = home_colour(&hit);
        assert!(3. * first.distance(second) <= swatch(a).distance(swatch(b)));
    }
    hit.normal = V::Z;
    assert_eq!(home_colour(&hit), swatch(LogBirch));
}

#[test]
fn primary_and_sun_rays_use_the_same_voxel_steps() {
    // A flat floor, then an eight-metre cliff at a tile boundary and level change.
    let field = Surface {
        tiles: vec![
            Tile {
                level: 0,
                high: 1,
                heights: vec![1; 1024],
                cover: Cover::default(),
            },
            Tile {
                level: 1,
                high: 9,
                heights: vec![9; 256],
                cover: Cover::default(),
            },
        ],
        x0: -1,
        y0: 0,
        width: 2,
        high: 9.,
    };
    let eye = V::new(-4.5, 6.5, 2.7);
    let floor = field.trace(eye, -V::Z).unwrap();
    assert_eq!(floor.p.z, 1.);
    let wall = field.trace(eye, V::X).unwrap();
    assert_eq!((wall.p.x, wall.normal, wall.size), (0., -V::X, 2.));
    let start = floor.p + 0.001 * V::Z;
    assert!(field.trace(start, (V::X + V::Z).normalize()).is_some());
    assert!(field.trace(start, (V::X + 2. * V::Z).normalize()).is_none());
}

#[test]
fn rays_pass_under_a_crown_and_stop_at_its_underside_or_trunk() {
    let mut tile = Tile {
        heights: vec![1; 1024],
        high: 6,
        ..Tile::default()
    };
    tile.cover.columns.resize(
        1024,
        Finish {
            cap: Grass,
            rock: Stone,
            soil: Dirt,
            cap_rows: 1,
            shallow_rows: 2,
            end: 2,
        },
    );
    tile.cover.columns[..3].iter_mut().for_each(|c| c.end = 0);
    tile.cover.columns[3].end = 1;
    tile.cover.wood = vec![
        Wood {
            top: 6,
            role: Leaves,
        },
        Wood { top: 2, role: Log },
    ];
    let field = Surface {
        tiles: vec![tile],
        x0: 0,
        y0: 0,
        width: 1,
        high: 6.,
    };
    let eye = V::new(0.5, 0.5, 1.7);
    let trunk = field.trace(eye, V::X).unwrap();
    assert_eq!((trunk.role, trunk.p.x), (Log, 4.));
    let up = field.trace(V::new(3.5, 0.5, 1.7), V::Z).unwrap();
    assert_eq!((up.role, up.normal, up.p.z), (Leaves, -V::Z, 5.));
    let down = field.trace(V::new(3.5, 0.5, 10.), -V::Z).unwrap();
    assert_eq!((down.role, down.normal, down.p.z), (Leaves, V::Z, 6.));
}
