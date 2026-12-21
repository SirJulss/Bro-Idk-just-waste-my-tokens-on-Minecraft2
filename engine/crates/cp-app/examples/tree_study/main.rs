//! CPU study, independent of the live and frozen scene generators.
//! Run from the engine directory with the tree_study example of cp-app.
#![allow(clippy::disallowed_methods)] // Local rendering arithmetic only.

#[path = "../../src/universe/plants/canopy.rs"]
mod canopy;
mod paint;
#[cfg(test)]
mod tests;

#[path = "../../src/universe/plants/grove.rs"]
mod grove;
use cp_core::math::Vec3;
use cp_worldgen::growth::{Lump, Pose, Template, VARIANTS};
use grove::*;
use paint::{Camera, Picture};
use std::{fmt::Write, fs, path::Path, time::Instant};

fn height(tree: &Template) -> f32 {
    tree.lumps
        .iter()
        .map(|l| (l.centre.y + l.radii.y) as f32)
        .fold(0., f32::max)
        - tree.buried as f32
}

impl Library {
    fn specimen(&self, kind: usize) -> Tree<'_> {
        let mut tree = self.tree(kind, 0, 0, false);
        tree.tree = &self.templates[kind][14];
        tree.pose = Pose::default();
        tree.colour = tree.species.colours[0];
        tree
    }
}

fn report(library: &Library, path: &Path) -> Result<()> {
    let mut table = String::from(
        "species,variant,height_m,blocks,cores,leaves_0m,leaves_25m,leaves_45m,leaves_70m,instances_0m,instances_25m,instances_45m,instances_70m\n",
    );
    for (species, trees) in library.rules.trees.iter().zip(&library.templates) {
        for (i, t) in trees.iter().enumerate() {
            write!(
                table,
                "{},{i},{:.2},{},{}",
                species.key,
                height(t),
                t.blocks.len(),
                t.lumps.len()
            )?;
            let bands = [0., 25., 45., 70.].map(|d| {
                let counts = t.lumps.iter().map(|l| Detail::at(d).count(l.leaves));
                let cards = counts.clone().sum::<u32>();
                let instances = t.lumps.len() + cards as usize;
                (cards, instances)
            });
            for (cards, _) in bands {
                write!(table, ",{cards}")?;
            }
            for (_, instances) in bands {
                write!(table, ",{instances}")?;
            }
            table.push('\n');
        }
    }
    fs::write(path.join("trees.csv"), table)?;

    // Conservative counts before occlusion for two fixed eyes in the same grove.
    // Core meshes also cast shadows outside the eye frustum.
    let trees = library.edge(false);
    let mut budget = String::from(
        "view,cores,leaf_cards,all_instances,bytes_at_64_per_record,core_writes_1080p,leaf_writes_1080p\n",
    );
    for (name, z) in [("noon", 0.), ("inside", -32.)] {
        let eye = Vec3::new(0., 1.7, z);
        let view = Camera::new(eye, eye + Vec3::new(0., 3., -25.), 52.);
        let (mut cores, mut cards) = (0, 0);
        for t in &trees {
            for l in &t.tree.lumps {
                let c = t.at(l.centre);
                cores += 1;
                if canopy::visible(c - eye, l) {
                    cards += Detail::at(eye.distance(c)).count(l.leaves);
                }
            }
        }
        let total = cores + cards;
        let [cw, lw] = Picture::render(
            view,
            [1920, 1080],
            false,
            &trees,
            &library.rules.drifts,
            path.join(format!("{name}.png")),
        )?;
        writeln!(
            budget,
            "{name},{cores},{cards},{total},{},{cw},{lw}",
            total * 64
        )?;
    }
    fs::write(path.join("grove.csv"), budget)?;
    Ok(())
}

fn main() -> Result<()> {
    if let Some(dir) = std::env::args_os().nth(1) {
        let out = Path::new(&dir);
        fs::create_dir_all(out)?;
        let library = Library::load()?;
        // A spreading young oak with a visible gap at its fork. Stand under
        // the crown at 5 m, then step back along the same horizontal bearing.
        let mut tree = library.specimen(0);
        tree.tree = &library.templates[0][6];
        tree.colour = tree.species.colours[1];
        tree.pose = Pose::at(14159, cp_core::math::IVec3::X * 8).1;
        let panels = [5., 15., 40.].map(|d| {
            let aim = Vec3::Y * 7.6;
            let eye = Vec3::new(-0.25, 0., 1.).normalize() * d
                + Vec3::Y * if d == 5. { 1.7 } else { 10. };
            (Camera::new(eye, aim, 72.), tree)
        });
        Picture::comparison(out.join("oak.png"), [640, 640], &panels, false)?;
        let view = Camera::new(Vec3::Y * 1.7, Vec3::new(0., 4.7, -25.), 52.);
        Picture::render(
            view,
            [1280, 720],
            false,
            &library.edge(false),
            &library.rules.drifts,
            out.join("edge.png"),
        )?;
        return Ok(());
    }
    let out = Path::new("target/e6-p4");
    fs::create_dir_all(out)?;
    let start = Instant::now();
    let library = Library::load()?;
    let elapsed = start.elapsed();
    fs::write(
        out.join("load.txt"),
        format!("{} templates and data: {elapsed:?}\n", VARIANTS * 5),
    )?;
    for (kind, name) in [(0, "oak-check"), (1, "spruce-check")] {
        let panels = [14, 6].map(|i| {
            let tree = Tree {
                tree: &library.templates[kind][i],
                ..library.specimen(kind)
            };
            let aim = Vec3::Y * height(tree.tree) * 0.5;
            let distance = aim.y * if kind == 0 { 4.65 } else { 3.55 };
            let camera = Camera::new(aim + Vec3::new(0.26, 0., 1.) * distance, aim, 39.);
            (camera, tree)
        });
        Picture::comparison(out.join(format!("{name}.png")), [720, 680], &panels, true)?;
    }
    let panels = [25., 45., 70.].map(|d| {
        let tree = library.specimen(0);
        let aim = Vec3::Y * height(tree.tree) * 0.5;
        let eye = aim + Vec3::new(0.26, 0., 1.).normalize() * d;
        (
            Camera::new(eye, aim, 2. * (13.6_f32 / d).atan().to_degrees()),
            tree,
        )
    });
    Picture::comparison(out.join("distance.png"), [720, 720], &panels, false)?;
    report(&library, out)?;
    for kind in 0..5 {
        let tree = library.specimen(kind);
        let aim = Vec3::Y * height(tree.tree) * 0.5;
        let width = tree
            .tree
            .lumps
            .iter()
            .map(|l| (l.centre.x.abs() + l.radii.x) as f32)
            .fold(0., f32::max);
        let distance = (aim.y * 3.65).max(width * 3.6);
        let side = Camera::new(aim + Vec3::new(0.26, 0., 1.) * distance, aim, 39.);
        let name = format!("{}.png", tree.species.key);
        Picture::render(side, [1080, 1080], false, &[tree], &[], out.join(name))?;
    }
    for (evening, autumn, file) in [(true, false, "evening"), (false, true, "autumn")] {
        let view = Camera::new(Vec3::Y * 1.7, Vec3::new(0., 4.7, -25.), 52.);
        Picture::render(
            view,
            [1920, 1080],
            evening,
            &library.edge(autumn),
            &library.rules.drifts,
            out.join(format!("{file}.png")),
        )?;
    }
    // Isolate a lateral arm. The wood ends inside the opaque volume.
    let oak = library.specimen(0);
    let tip = oak
        .tree
        .lumps
        .iter()
        .max_by(|a, b| a.centre.x.total_cmp(&b.centre.x))
        .expect("oak has a crown");
    let branch = cutaway(oak.tree, tip);
    let root =
        oak.root + branch.blocks[branch.blocks.len().saturating_sub(5)].as_vec3() + 0.5 * Vec3::Y;
    let end = oak.at(tip.centre);
    let side = (end - root)
        .cross(Vec3::Y)
        .try_normalize()
        .unwrap_or(Vec3::Z);
    let aim = root.lerp(end, 0.51);
    for (eye, file) in [
        (aim + side * 10.5, "joint"),
        (aim + side * 5. - Vec3::Y * (aim.y - 1.25), "below"),
    ] {
        let view = Camera::new(eye, aim, 47.);
        Picture::render(
            view,
            [1280, 880],
            false,
            &[Tree {
                tree: &branch,
                ..library.specimen(0)
            }],
            &[],
            out.join(format!("{file}.png")),
        )?;
    }
    Ok(())
}

// Trace a face-connected route through the logs.
// Adjacent branches would otherwise occlude the joint in the close-up.
fn cutaway(tree: &Template, tip: &Lump) -> Template {
    let mut previous = vec![None; tree.blocks.len()];
    let mut queue = std::collections::VecDeque::from([0]);
    previous[0] = Some(0);
    while let Some(i) = queue.pop_front() {
        if i == tip.support {
            break;
        }
        for (j, cell) in tree.blocks.iter().enumerate() {
            if previous[j].is_none() && (*cell - tree.blocks[i]).length_squared() == 1 {
                previous[j] = Some(i);
                queue.push_back(j);
            }
        }
    }
    let mut i = tip.support;
    let mut logs = vec![tree.blocks[i]];
    while i != 0 {
        i = previous[i].expect("attached shoot");
        logs.push(tree.blocks[i]);
    }
    logs.reverse();
    let support = logs.len() - 1;
    Template {
        buried: tree.buried,
        blocks: logs.into(),
        lumps: Box::new([Lump { support, ..*tip }]),
    }
}
