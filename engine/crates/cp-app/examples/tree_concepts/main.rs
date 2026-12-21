//! A CPU-only contact sheet study. Run from engine with the tree_concepts example.
#![allow(clippy::disallowed_methods)] // Local rendering arithmetic.

#[allow(dead_code)]
#[path = "../../src/universe/plants/canopy.rs"]
mod canopy;
#[path = "../../src/universe/plants/foliage/clumps.rs"]
mod clumps;
mod geometry;
#[allow(dead_code)] // Share the live template library and its reference LOD only.
#[path = "../../src/universe/plants/grove.rs"]
mod grove;
mod paint;
mod raster;
#[path = "../../src/universe/plants/foliage/surface.rs"]
mod surface;
use clumps::{Atlas, Kind};
use raster::{Buffer, Shade, View};
use std::{
    fmt::Write,
    fs::{self, File},
    io::BufWriter,
    path::Path,
    thread,
};

use cp_core::math::{Vec2, Vec3};
use cp_worldgen::growth::Pose;
use grove::{Library, Result, Tree, ramp};

const SPECIES: [Kind; 3] = [Kind::Birch, Kind::Oak, Kind::Spruce];

impl Kind {
    fn specimen(self, library: &Library) -> Tree<'_> {
        let i = self.pick(2, 0, 1);
        let mut t = library.tree(i, 0, 0, false);
        t.tree = &library.templates[i][self.pick(14, 14, 9)];
        t.pose = Pose::default();
        t.colour = t.species.colours[0];
        t
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    Mass,
    Cluster,
    Surface,
    Fan,
}
const METHODS: [Method; 4] = [Method::Mass, Method::Cluster, Method::Surface, Method::Fan];

#[cfg(test)]
mod tests;

const AA: usize = 2;
const SIZE: [usize; 2] = [640, 512];

fn save(file: &Path, pixels: &[u8]) -> Result<()> {
    let [w, h] = SIZE;
    let mut enc = png::Encoder::new(BufWriter::new(File::create(file)?), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_compression(png::Compression::Fast);
    let mut writer = enc.write_header()?;
    writer.write_image_data(pixels)?;
    writer.finish()?;
    Ok(())
}

fn series(out: &Path, kind: Kind, t: Tree<'_>) -> Result<String> {
    let atlas = Atlas::new(kind);
    let mut csv = String::new();
    for view in ["25", "below", "60", "150", "5", "ink"] {
        let camera = View::camera(kind, view, false, SIZE.map(|x| x * AA));
        if matches!(view, "25" | "60" | "150") {
            let m = geometry::reference(t, camera.eye);
            let c = m.counts();
            let b = Buffer::draw(camera, &m, &atlas);
            writeln!(
                csv,
                "0,{},{view},{},{},{},{},{},,",
                t.species.key, c.instances, c.cards, c.triangles, c.bytes, b.fragments
            )?;
        }
        for (i, method) in METHODS.into_iter().enumerate() {
            let id = i + 1;
            let model = geometry::build(kind, t, method, camera.eye);
            let mut buffer = Buffer::draw(camera, &model, &atlas);
            if view != "ink" {
                let c = model.counts();
                let covered = buffer.coverage();
                let od = buffer.fragments as f64 / covered.max(1) as f64;
                writeln!(
                    csv,
                    "{id},{},{view},{},{},{},{},{},{covered},{od:.3}",
                    t.species.key, c.instances, c.cards, c.triangles, c.bytes, buffer.fragments
                )?;
                buffer.meadow();
            }
            for time in ["noon", "evening"] {
                let evening = time == "evening";
                let path = out.join(format!("{id}-{}-{time}-{view}.png", t.species.key));
                let pixels = if view == "ink" {
                    if evening {
                        let side = View::camera(kind, view, true, camera.size);
                        let profile = geometry::build(kind, t, method, side.eye);
                        paint::resolve(
                            kind,
                            &Buffer::draw(side, &profile, &atlas),
                            &atlas,
                            None,
                            AA,
                        )
                    } else {
                        paint::resolve(kind, &buffer, &atlas, None, AA)
                    }
                } else {
                    let sky = paint::Light::new(evening);
                    let shade = Shade::new(sky.sun, &model, &atlas);
                    paint::resolve(kind, &buffer, &atlas, Some((&sky, &shade)), AA)
                };
                save(&path, &pixels)?;
            }
        }
    }
    Ok(csv)
}

fn main() -> Result<()> {
    let lib = Library::load()?;
    let out = Path::new("target/tree-concepts");
    fs::create_dir_all(out)?;
    let mut csv = String::from(
        "method,species,view,instances,cards,triangles,bytes,pretest_samples,visible_samples,overdraw\n",
    );
    thread::scope(|s| -> Result<()> {
        let workers = SPECIES.map(|kind| {
            let t = kind.specimen(&lib);
            s.spawn(move || series(out, kind, t).map_err(|e| e.to_string()))
        });
        for worker in workers {
            csv.push_str(&worker.join().expect("study worker panicked")?);
        }
        Ok(())
    })?;
    fs::write(out.join("costs.csv"), csv)?;
    Ok(())
}
