//! The previous instance workload, retained for the CPU regression comparisons.
use super::super::{
    canopy::{Core, Skin, visible},
    grove::{Detail, RIM_STRIDE},
};
use super::*;
use cp_worldgen::growth::Lump;

struct Meshes {
    skins: [Skin; 2],
    coarse: [Vec<u32>; 2],
    vertices: [Vec<[f32; 8]>; 2],
}

// Price the former lists with their own real index buffers and density
// rule. The forest sample deliberately includes all offscreen casters.
pub(super) fn work<'a>(sites: impl Iterator<Item = (Tree<'a>, Vec3)>, fixed: bool) -> [usize; 2] {
    let m = Meshes::new();
    let batch = if fixed {
        m.pack(
            IVec3::ZERO,
            &sites.map(|s| s.0).collect::<Vec<_>>(),
            Vec3::Y * 1.7,
        )
    } else {
        let mut shoots = Vec::new();
        for (tree, eye) in sites {
            collect(
                &mut shoots,
                tree,
                IVec3::ZERO,
                Some(Face::PosZ),
                eye,
                |_, _| true,
            );
        }
        m.field_batch(shoots, 65536)
    }
    .unwrap();
    let mut tris = [0; 2];
    let cores = batch.counts.iter().sum::<u32>() as usize;
    for r in &batch.records[..cores] {
        let k = r.words[1][3] as usize;
        let low = m.coarse[k].len() / 3;
        tris[0] += if r.words[3][3] < 1. {
            m.skins[k].indices.len() / 3
        } else {
            low
        };
        tris[1] += low;
    }
    tris[0] += 2 * (batch.records.len() - cores);
    tris
}

struct Shoot<'a> {
    tree: Tree<'a>,
    lump: &'a Lump,
    leaves: u32,
    core: Core,
    root: IVec3,
    face: Option<Face>,
    fade: cp_stream::FadeCmd,
}

#[derive(Default)]
struct Batch {
    records: Vec<TreeInstance>,
    counts: [u32; 2],
    bytes: u64,
}

impl Meshes {
    fn new() -> Self {
        let skins = [Skin::new(false), Skin::new(true)];
        let vertices = skins.each_ref().map(|skin| {
            skin.points
                .iter()
                .map(|v| {
                    let p = body(v.p);
                    let n = body(v.normal);
                    [p.x, p.y, p.z, v.tone, n.x, n.y, n.z, 0.]
                })
                .collect()
        });
        Self {
            skins,
            vertices,
            coarse: [Skin::topology(3, false), Skin::topology(2, true)],
        }
    }

    fn geometry(&self) -> [TreeMesh<'_>; 2] {
        [0, 1].map(|i| TreeMesh {
            vertices: &self.vertices[i],
            indices: &self.skins[i].indices,
            coarse_indices: &self.coarse[i],
        })
    }

    fn pack(&self, origin: IVec3, trees: &[Tree<'_>], eye: Vec3) -> Result<Batch, Failure> {
        let mut shoots = Vec::new();
        for t in trees {
            collect(&mut shoots, *t, origin, None, eye, |_, _| true);
        }
        // The fixed cost study reports its card counts at the supporting
        // blocks. Live cards use the fitted centre in both worker and shader.
        for s in &mut shoots {
            let p = s.tree.at(s.lump.centre) - eye;
            s.core.lod.fraction = if visible(p, s.lump) {
                Detail::at(p.length()).fraction
            } else {
                0.
            };
        }
        self.batch(shoots, usize::MAX)
    }

    fn field_batch(
        &self,
        mut shoots: Vec<Shoot<'_>>,
        card_budget: usize,
    ) -> Result<Batch, Failure> {
        // Thin both the demand and the upload ceiling. Thinning only the
        // demand would leave dense stands at the old 65,536-card ceiling.
        for s in &mut shoots {
            s.leaves = s.leaves.div_ceil(RIM_STRIDE);
        }
        self.batch(shoots, card_budget / RIM_STRIDE as usize)
    }

    fn batch(&self, mut shoots: Vec<Shoot<'_>>, card_budget: usize) -> Result<Batch, Failure> {
        // Put both full-resolution ranges first within their species. The
        // renderer draws each tail using the coarser triangle list.
        shoots.sort_by_key(|s| (s.core.spruce, s.core.lod.volume >= 1.));
        let broad = shoots.partition_point(|s| !s.core.spruce);
        let counts = [broad as u32, (shoots.len() - broad) as u32];
        let cards = |list: &[Shoot<'_>]| {
            list.iter()
                .map(|s| s.core.lod.count(s.leaves) as usize)
                .sum::<usize>()
        };
        let requested = cards(&shoots);
        let mut fraction = 1.;
        if requested > card_budget {
            // Reserve a rounded-up last card per shoot. Thinning prefixes
            // keeps the entire contour and every opaque caster in the draw.
            let active = shoots.iter().filter(|s| s.core.lod.fraction > 0.).count();
            fraction = card_budget.saturating_sub(active) as f32 / requested as f32;
            for s in &mut shoots {
                s.core.lod.fraction *= fraction;
            }
        }
        let total = shoots.len() + cards(&shoots);
        let bytes = tree_bytes(self.geometry(), total);
        if bytes > LIMIT {
            return Err(failure(format!(
                "tree buffers require {bytes} bytes, limit {LIMIT}"
            )));
        }
        let mut records = Vec::with_capacity(total);
        records.resize(
            shoots.len(),
            TreeInstance {
                words: [[0.; 4]; 4],
            },
        );
        // Invert the live prefix curve once per batch in half metres, up to
        // its 90 m limit. Each shoot visits each step at most once.
        let density: [f32; 181] =
            std::array::from_fn(|i| Detail::at(i as f32 * 0.5).fraction * fraction);
        for (parent, s) in shoots.into_iter().enumerate() {
            let t = s.tree;
            let mut core = s.core;
            let kind = usize::from(core.spruce);
            let colour = t.tint(core.lod).round().to_array().map(|x| x as u8);
            let root = anchor(s.root, colour, s.face);
            let position = |p| {
                body(p)
                    + if s.face.is_some() {
                        Vec3::ZERO
                    } else {
                        Vec3::new(0.5, 0.5, 0.)
                    }
            };
            let crown = body(core.crown);
            records[parent] = TreeInstance {
                words: [
                    root,
                    position(core.centre).extend(kind as f32).to_array(),
                    body(core.radii).abs().extend(core.yaw).to_array(),
                    crown.extend(core.lod.volume + core.lod.canopy).to_array(),
                ],
            };
            if let cp_stream::FadeCmd::Ramp {
                ramp,
                start_level,
                start_ms,
                duration_ms,
                ..
            } = s.fade
            {
                records[parent].set_child_ramp(
                    start_ms,
                    duration_ms,
                    start_level,
                    ramp == cp_stream::FadeRamp::Down,
                );
            }
            if core.lod.fraction == 0. {
                continue;
            }
            if s.face.is_some() {
                // The live shader tapers and widens cards at the true eye distance.
                core.lod.scale = None;
            }
            let gain = 0.93 + 0.16 * crown.z;
            let mut step = density.len() - 1;
            let mut rank = 0.;
            let lump = Lump {
                leaves: s.leaves,
                ..*s.lump
            };
            core.shell(&t, &lump, &self.skins[kind], |v, mut turn, len, width| {
                if s.face.is_some() {
                    while step > 0 && density[step] * s.leaves as f32 <= rank {
                        step -= 1;
                    }
                    // Live turn = 8 * last retained step + angle in [-0.825, 2π).
                    // Fits the existing word with < 0.0001 rad of rounding.
                    turn += 8. * step as f32;
                    rank += 1.;
                }
                let n = body(v.normal) + crown * if core.spruce { 0.25 } else { 1.28 };
                records.push(TreeInstance {
                    words: [
                        root,
                        position(v.p)
                            .extend(2. + t.species.leaf as u8 as f32)
                            .to_array(),
                        [len * width, len, turn, v.tone * gain],
                        n.extend(parent as f32).to_array(),
                    ],
                });
            });
        }
        debug_assert_eq!(records.len(), total);
        Ok(Batch {
            records,
            counts,
            bytes,
        })
    }
}

fn collect<'a>(
    out: &mut Vec<Shoot<'a>>,
    tree: Tree<'a>,
    root: IVec3,
    face: Option<Face>,
    eye: Vec3,
    draw_cards: impl Fn(Vec3, &Lump) -> bool,
) {
    let lumps = &tree.tree.lumps;
    if lumps.is_empty() {
        return;
    }
    let whole = lumps.iter().map(|l| tree.at(l.centre)).sum::<Vec3>() / lumps.len() as f32;
    for lump in lumps {
        let mut core = Core::new(&tree, lump, whole, eye);
        if !draw_cards(core.centre - eye, lump) {
            core.lod.fraction = 0.;
        }
        out.push(Shoot {
            tree,
            lump,
            leaves: lump.leaves,
            core,
            root,
            face,
            fade: cp_stream::FadeCmd::Full,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::universe::plants::canopy::spin;
    use crate::universe::plants::grove::Library;

    #[test]
    fn spreading_shoots_cover_their_tip_and_the_middle_of_the_bough() {
        let lib = Library::load().unwrap();
        let skin = Skin::new(false);
        assert_eq!((skin.points.len(), skin.indices.len() / 3), (146, 288));
        assert_eq!(Skin::topology(3, false).len() / 3, 96);
        for kind in [0, 3] {
            for template in &lib.templates[kind] {
                let tree = Tree {
                    tree: template,
                    ..lib.tree(kind, 0, 0, false)
                };
                for l in &template.lumps {
                    let tip = tree.at(l.centre);
                    let core = Core::new(&tree, l, Vec3::ZERO, tip);
                    for point in [tip, tip * Vec3::new(0.5, 1., 0.5)] {
                        let local = spin(point - core.centre, -core.yaw) / core.radii;
                        assert!(local.length() < 0.82, "exposed bough at {point}");
                    }
                }
            }
        }
    }

    #[test]
    fn resting_cards_touch_the_skin_and_fit_a_forty_centimetre_rim() {
        let lib = Library::load().unwrap();
        let mesh = Meshes::new();
        for kind in 0..5 {
            let mut tree = lib.tree(kind, 0, 0, false);
            let templates = tree.species.habit.grow(&tree.species.key).unwrap();
            tree.tree = &templates[0];
            let lump = &tree.tree.lumps[0];
            let eye = tree.at(lump.centre);
            let mut shoots = Vec::new();
            collect(
                &mut shoots,
                tree,
                IVec3::ZERO,
                Some(Face::PosY),
                eye,
                |_, _| true,
            );
            shoots.truncate(1);
            let full = lump.leaves as usize;
            let batch = mesh.field_batch(shoots, usize::MAX).unwrap();
            assert!((batch.records.len() - 1).abs_diff(full / 5) <= 1);
            let core = Core::new(&tree, lump, eye, eye);
            let skin = &mesh.skins[usize::from(core.spruce)];
            let body_points: Vec<_> = skin
                .points
                .iter()
                .map(|p| body(core.position(p.p)))
                .collect();
            for record in &batch.records[1..] {
                let [x, y, z, _] = record.words[1];
                let p = Vec3::new(x, y, z);
                let [w, h, _, _] = record.words[2];
                // Include even the cut-away corners at the largest live magnification.
                assert!(0.5 * w.hypot(h) * 2.04 <= 0.4);
                assert!(
                    skin.indices.as_chunks::<3>().0.iter().any(|tri| {
                        let [a, b, c] = tri.map(|i| body_points[i as usize]);
                        let (u, v, r) = (b - a, c - a, p - a);
                        let n = u.cross(v);
                        if n.length_squared() < 1e-12 || r.dot(n.normalize()).abs() > 0.0001 {
                            return false;
                        }
                        let t = r.cross(v).dot(n) / n.length_squared();
                        let s = u.cross(r).dot(n) / n.length_squared();
                        t >= -0.0001 && s >= -0.0001 && t + s <= 1.0001
                    }),
                    "detached card on {}",
                    tree.species.key
                );
            }
        }
    }

    #[test]
    fn live_leaf_fades_follow_the_same_prefix_across_eye_steps() {
        let lib = Library::load().unwrap();
        let mesh = Meshes::new();
        for kind in [0, 1] {
            let tree = lib.tree(kind, 0, -13, false);
            let lump = &tree.tree.lumps[0];
            let sample = |d, face| {
                let mut shoots = Vec::new();
                let eye = tree.at(lump.centre) + Vec3::X * d;
                collect(&mut shoots, tree, IVec3::ZERO, face, eye, |_, _| true);
                shoots.truncate(1);
                mesh.batch(shoots, usize::MAX).unwrap().records
            };
            let fixed = sample(14., None);
            let near = sample(14., Some(Face::PosZ));
            let far = sample(18., Some(Face::PosZ));
            assert!(far.len() > 1 && far.len() < near.len());
            for (i, card) in near[1..].iter().enumerate() {
                let packed = card.words[2][2];
                let steps = ((packed + 1.) / 8.).floor();
                let turn = packed - 8. * steps;
                assert!((turn - fixed[i + 1].words[2][2]).abs() < 0.0001);
                let end = steps * 0.5;
                assert!(Detail::at(end).count(lump.leaves) > i as u32);
                assert!(Detail::at(end + 0.5).count(lump.leaves) <= i as u32);
                if let Some(other) = far.get(i + 1) {
                    assert_eq!(packed, other.words[2][2]);
                    // The worker must not taper a card that is already
                    // shrinking continuously at the actual eye distance.
                    assert_eq!(card.words[2][..2], other.words[2][..2]);
                }
            }
        }
    }

    #[test]
    fn tree_batches_match_live_buds_and_fit_the_limit() {
        let lib = Library::load().unwrap();
        let trees = lib.edge(false);
        let mesh = Meshes::new();
        assert_eq!(std::mem::size_of::<TreeInstance>(), 64);
        for z in [0., -16., -32., -47.] {
            let eye = Vec3::new(0., 1.7, z);
            let origin = IVec3::new(1_000_000_000, 41, -5);
            let batch = mesh.pack(origin, &trees, eye).unwrap();
            let fixed = tree_bytes(mesh.geometry(), 0);
            assert_eq!(batch.bytes, fixed + 64 * batch.records.len() as u64);
            let buds: usize = trees.iter().map(|t| t.tree.lumps.len()).sum();
            assert_eq!(batch.counts.iter().sum::<u32>() as usize, buds);
            let mut cards = 0;
            for t in &trees {
                for l in &t.tree.lumps {
                    let p = t.at(l.centre) - eye;
                    if visible(p, l) {
                        cards += Detail::at(p.length()).count(l.leaves) as usize;
                    }
                }
            }
            assert!(cards > 0);
            assert_eq!(batch.records.len(), buds + cards);
            assert!(batch.bytes <= 24_000_000);
            for (i, data) in batch.records.iter().enumerate() {
                let kind = data.words[1][3];
                if i < batch.counts[0] as usize {
                    assert_eq!(kind, 0.);
                } else if i < buds {
                    assert_eq!(kind, 1.);
                } else {
                    assert!((2. ..=6.).contains(&kind));
                    let parent = data.words[3][3] as usize;
                    assert!(parent < buds);
                    assert_eq!(batch.records[parent].words[1][3] == 1., kind == 3.);
                }
                assert_eq!(data.words[0][0].to_bits() as i32, origin.x);
                assert!(data.words[1..].iter().flatten().all(|v| v.is_finite()));
            }
        }
    }

    #[test]
    fn severed_wood_loses_both_colour_and_shadow_instances() {
        let lib = Library::load().unwrap();
        let mesh = Meshes::new();
        for kind in [0, 1] {
            let mut t = lib.tree(kind, 0, -13, false);
            let full = mesh
                .pack(IVec3::ZERO, std::slice::from_ref(&t), Vec3::ZERO)
                .unwrap();
            let tip = t
                .tree
                .blocks
                .iter()
                .filter(|p| p.x != 0 || p.z != 0)
                .max_by_key(|p| p.x * p.x + p.z * p.z)
                .unwrap();
            let cut = clipped(&t, |p| p != *tip);
            assert!(!cut.lumps.is_empty());
            assert!(cut.lumps.len() < t.tree.lumps.len());
            let felled = clipped(&t, |p| p.y != 0);
            t.tree = &cut;
            let fewer = mesh
                .pack(IVec3::ZERO, std::slice::from_ref(&t), Vec3::ZERO)
                .unwrap();
            assert!(fewer.records.len() < full.records.len());
            assert!(fewer.counts[kind] < full.counts[kind]);
            t.tree = &felled;
            assert!(
                mesh.pack(IVec3::ZERO, &[t], Vec3::ZERO)
                    .unwrap()
                    .records
                    .is_empty()
            );
        }
    }
}
