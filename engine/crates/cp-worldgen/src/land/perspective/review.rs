//! Run the six live Heimat poses with the CPU terrain preview. The four +Z
//! cameras reuse the terrain plates. The two across faces sample the actual
//! voxel volumes so the edge wedge and orbital water cannot be inferred
//! from fine column heights.

use super::{Biome, LandSource, V, exp, home_colour, image, max, min, render, volume::Volume};
use crate::land::{pictures::Image, trials::heimat};
use std::path::Path;

#[test]
#[ignore = "six CPU previews at the named Heimat cameras"]
fn heimat_poses() {
    let source = heimat().cover_from_three();
    let [a, b, x, y] = source.start_meadow().expect("expected Heimat clearing");
    let small = std::env::var_os("LAND_PREVIEW").is_some();
    let width = if small { 480 } else { 1280 };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/e6-2b/teil4");
    let thumbs = dir.join("preview");
    std::fs::create_dir_all(&thumbs).unwrap();
    let save = |name: &str, pixels| {
        let frame = Image { width, pixels };
        let path = format!("{name}.png");
        if !small {
            frame.save(&dir.join(&path));
            frame.reduce(2).save(&thumbs.join(path));
        } else {
            frame.save(&thumbs.join(path));
        }
    };
    let requested = std::env::var("LAND_POSE").ok();
    let selected = |name: &str| requested.as_deref().is_none_or(|s| s == name);
    if selected("space") {
        save("space", wide(&source, width, true));
    }
    if selected("edge") {
        save("edge", wide(&source, width, false));
    }
    for (name, eye, aim, height, pitch) in [
        ("start", [a, b], [x, y], 1.7, 0.),
        ("valley", [-893.5, 2616.5], [-1530., 4950.], 1.7, 7.),
        ("pass", [-2437.5, 1732.5], [-4210., 3650.], 60., -4.),
        ("cliff", [630.5, -448.5], [740., -2800.], 60., -6.),
    ] {
        if selected(name) {
            save(
                name,
                render(&source, Biome::Heimat, eye, aim, height, pitch, width),
            );
        }
    }
}

// Fit the eight corners to 60 % of the image height as in tour::orbit.
fn orbit(out: V, r: f64) -> V {
    let up = (V::Y - out * out.y).normalize();
    let mut lo = r * 3f64.sqrt();
    let mut hi = r * 12.;
    for _ in 0..40 {
        let d = (lo + hi) * 0.5;
        let (mut bottom, mut top) = (f64::INFINITY, f64::NEG_INFINITY);
        for x in [-r, r] {
            for y in [-r, r] {
                for z in [-r, r] {
                    let p = V::new(x, y, z);
                    let row = up.dot(p) / (d - out.dot(p));
                    bottom = min(bottom, row);
                    top = max(top, row);
                }
            }
        }
        if top - bottom > 1.2 / 3f64.sqrt() {
            lo = d;
        } else {
            hi = d;
        }
    }
    out * hi
}

fn wide(land: &LandSource, width: usize, space: bool) -> Vec<[u8; 3]> {
    let r = land.frame.half_edge();
    let (eye, aim, up) = if space {
        let out = V::new(1., 0.65, 1.).normalize();
        (orbit(out, r), -out, V::Y)
    } else {
        let p = V::new(r + 512., -2048., r + 512.);
        (
            p,
            (V::new(r, -512., r) - p).normalize(),
            (V::X + V::Z).normalize(),
        )
    };
    let volume = Volume::new(land, eye);
    let sunlight = (V::X + V::Z).normalize();
    let haze = V::new(162., 186., 218.);
    image(width, aim, up, |dir| {
        let Some(hit) = volume.trace(eye, dir) else {
            if space {
                return V::new(1., 1., 4.);
            }
            let altitude = max(dir.x, dir.z);
            return haze.lerp(V::new(95., 151., 210.), super::ramp(0., 0.45, altitude));
        };
        let direct = hit.normal.dot(sunlight);
        let lit = direct > 0. && volume.trace(hit.p + hit.normal * 0.001, sunlight).is_none();
        let strength = if lit { direct.sqrt() } else { 0. };
        let albedo = home_colour(&hit);
        if space {
            let colour = albedo * (V::new(0.20, 0.22, 0.29) + V::new(0.99, 0.92, 0.84) * strength);
            let limb = 1. + dir.dot(hit.normal);
            return colour.lerp(V::new(65., 130., 218.), 0.22 * limb * limb);
        }
        let light = V::new(0.45, 0.57, 0.8) + V::new(0.95, 0.78, 0.39) * strength;
        haze.lerp(albedo * light, exp(-hit.distance / 2450.))
    })
}
