//! Gate G9 (GELAENDE.md §7): are the eight cube bodies told apart by colour alone? Each is seen
//! from the ground at noon and from space (its portrait of the owner set). Compared by CIEDE2000
//! are the mean linear colours of those images, without the sky, and the bodies' ground albedos
//! (D19, mean of the six faces).

use super::{Pack, Session, Settings, Setup, ciede2000, failure};
use crate::{
    Failure, image,
    json::Json,
    universe::{RouteSample, light, options::E5Shot, showcase},
    write_file,
};
use cp_core::{det, math::DVec3};
use cp_render::headless::RgbaImage;
use cp_stream::StreamMode;
use std::path::{Path, PathBuf};

/// The smallest difference a pair may have.
const THRESHOLD: f64 = 15.0;
/// Alike from space on purpose until E7: both are nine tenths cloud there.
const WAITS_FOR_E7: [&str; 2] = ["thalassa", "zephyr"];
/// The portraits' cameras in the showcase, in their order.
const BODIES: [(&str, usize); 8] = [
    ("heimat", 34),
    ("kiesel", 35),
    ("cinder", 36),
    ("ignis", 37),
    ("thalassa", 38),
    ("glacia", 39),
    ("zephyr", 40),
    ("relikt", 41),
];
const WARM_FRAMES: u32 = 32;
/// The sheet: four columns, two rows of ground views above two rows of portraits, each view at a
/// quarter of its width and height.
const COLUMNS: usize = 4;
const SHRINK: usize = 4;

fn linear(code: u8) -> f64 {
    let v = f64::from(code) / 255.0;
    if v <= 0.040_45 {
        v / 12.92
    } else {
        det::powf((v + 0.055) / 1.055, 2.4)
    }
}

/// The mean linear colour of the pixels that show the body, and their share of the image.
fn mean_colour(pixels: &[u8], shows: impl Fn(usize) -> bool) -> Option<(DVec3, f64)> {
    let table: [f64; 256] = std::array::from_fn(|code| linear(code as u8));
    let (mut sum, mut count, mut all) = (DVec3::ZERO, 0_u64, 0_u64);
    for (i, texel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        all += 1;
        if shows(i) {
            count += 1;
            sum += DVec3::from_array([0, 1, 2].map(|c| table[usize::from(texel[c])]));
        }
    }
    (count > 0).then(|| (sum / count as f64, count as f64 / all as f64))
}

struct Pair {
    names: [&'static str; 2],
    difference: f64,
    waits: bool,
}

/// All pairs of `colours`, the closest first.
fn pairs(colours: &[(&'static str, DVec3)], from_space: bool) -> Vec<Pair> {
    let mut out = Vec::new();
    for (i, &(a, p)) in colours.iter().enumerate() {
        for &(b, q) in &colours[i + 1..] {
            out.push(Pair {
                names: [a, b],
                difference: ciede2000::difference(ciede2000::lab(p), ciede2000::lab(q)),
                waits: from_space && WAITS_FOR_E7.contains(&a) && WAITS_FOR_E7.contains(&b),
            });
        }
    }
    out.sort_by(|a, b| a.difference.total_cmp(&b.difference));
    out
}

fn passes(pairs: &[Pair]) -> bool {
    pairs.iter().all(|p| p.waits || p.difference >= THRESHOLD)
}

fn hex(c: DVec3) -> String {
    let [r, g, b] = c
        .to_array()
        .map(|v| (255.0 * crate::scene::sky::linear_to_srgb(v.clamp(0.0, 1.0))).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn colour_json(c: DVec3) -> Json {
    Json::object()
        .with("linear", c.to_array().map(Json::from).to_vec())
        .with("srgb", hex(c))
}

fn table(colours: &[(&'static str, DVec3)], from_space: bool) -> Json {
    let pairs = pairs(colours, from_space);
    let rows: Vec<Json> = pairs
        .iter()
        .map(|p| {
            Json::object()
                .with("pair", format!("{}-{}", p.names[0], p.names[1]))
                .with("ciede2000", p.difference)
                .with("waits_for_e7", p.waits)
        })
        .collect();
    Json::object()
        .with("passed", passes(&pairs))
        .with("pairs", rows)
}

/// Pastes `view`, shrunk by averaging, into cell `cell` of the sheet.
fn paste(sheet: &mut RgbaImage, cell: usize, view: &RgbaImage) {
    let (w, h) = (view.width as usize / SHRINK, view.height as usize / SHRINK);
    let (left, top) = (cell % COLUMNS * w, cell / COLUMNS * h);
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0_u32; 4];
            for dy in 0..SHRINK {
                for dx in 0..SHRINK {
                    let i = ((y * SHRINK + dy) * view.width as usize + x * SHRINK + dx) * 4;
                    for (s, &v) in sum.iter_mut().zip(&view.pixels[i..i + 4]) {
                        *s += u32::from(v);
                    }
                }
            }
            let i = ((top + y) * sheet.width as usize + left + x) * 4;
            for (out, s) in sheet.pixels[i..i + 4].iter_mut().zip(sum) {
                *out = (s / (SHRINK * SHRINK) as u32) as u8;
            }
        }
    }
}

fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ending);
    PathBuf::from(name)
}

fn save(path: &Path, im: &RgbaImage) -> Result<(), Failure> {
    let png = image::encode_rgba_with(im.width, im.height, &im.pixels, im.srgb).map_err(failure)?;
    write_file(path, &png)
}

/// One view of `body`: its image, and the mean colour and share of the body's own pixels.
fn view(
    session: &mut Session,
    pose: &RouteSample,
    body: &str,
) -> Result<(RgbaImage, DVec3, f64), Failure> {
    session.renderer.reset_temporal_history();
    session.settle(pose)?;
    session.warm(pose, WARM_FRAMES - 1)?;
    session
        .renderer
        .request_light_readback(&session.gpu)
        .map_err(failure)?;
    session.warm(pose, 1)?;
    let raw = session
        .renderer
        .take_light_readback(&session.gpu)
        .map_err(failure)?
        .ok_or_else(|| failure("missing the depth of a colour view"))?;
    let im = session.image()?;
    if !im.srgb || raw.depth_m.len() * 4 != im.pixels.len() {
        return Err(failure(
            "a colour view needs the final sRGB image and its depth",
        ));
    }
    let id = session.scene.system().find(body);
    // Every view is taken from close to its body, which then holds light slot 0. Other bodies in
    // the sky have slots of their own.
    let slot = session
        .scene
        .world
        .worlds
        .iter()
        .position(|w| Some(w.id) == id)
        .and_then(|i| u8::try_from(i + 1).ok())
        .ok_or_else(|| failure(format!("{body} has no terrain")))?;
    let (mean, share) = mean_colour(&im.pixels, |i| {
        raw.depth_m[i] > 0.0 && [0, slot].contains(&raw.slot[i])
    })
    .ok_or_else(|| failure(format!("{body} is not in its own view")))?;
    Ok((im, mean, share))
}

/// Renders the sixteen views, one after the other in one session. `path` becomes the sheet;
/// beside it lie the single images and the report.
pub(super) fn shot(
    path: &Path,
    settings: Settings,
    pack: Pack,
    out: &mut dyn std::io::Write,
) -> Result<(), Failure> {
    let setup = Setup::e5(settings, pack);
    let mut session = Session::open_render(StreamMode::DETERMINISTIC, None, false, setup)?;
    let mut sheet = RgbaImage {
        width: super::SIZE.0,
        height: super::SIZE.1,
        srgb: true,
        pixels: vec![0; super::SIZE.0 as usize * super::SIZE.1 as usize * 4],
    };
    let mut ground = Vec::new();
    let mut space = Vec::new();
    let mut albedo = Vec::new();
    let mut records = Vec::new();
    for (cell, (name, portrait)) in BODIES.into_iter().enumerate() {
        let key = format!("cubeplanet:{name}");
        let noon = if name == "heimat" {
            showcase::resolve_e5(&mut session.scene, &session.engine, E5Shot::Noon)?.first
        } else {
            showcase::noon_ground(&session.scene, &key)
                .ok_or_else(|| failure(format!("{name} has no noon view")))?
        };
        let (im, colour, share) = view(&mut session, &noon, &key)?;
        save(&beside(path, &format!(".{name}-ground.png")), &im)?;
        paste(&mut sheet, cell, &im);
        ground.push((name, colour));
        let from_space = session
            .scene
            .showcase(portrait)
            .ok_or_else(|| failure(format!("{name} has no portrait")))?;
        let (im, seen, disc) = view(&mut session, &from_space, &key)?;
        save(&beside(path, &format!(".{name}-space.png")), &im)?;
        paste(&mut sheet, BODIES.len() + cell, &im);
        space.push((name, seen));
        let id = session
            .scene
            .system()
            .find(&key)
            .ok_or_else(|| failure(format!("no body {key}")))?;
        let faces = light::albedos(&session.scene.world)[id.index()];
        let mean = faces.iter().sum::<DVec3>() / 6.0;
        albedo.push((name, mean));
        let photo = session.scene.system().photometry(id);
        records.push(
            Json::object()
                .with("body", name)
                .with("ground_albedo", colour_json(mean))
                .with(
                    "ground_albedo_by_face",
                    faces.map(|f| Json::from(hex(f))).to_vec(),
                )
                .with(
                    "system_file",
                    colour_json(DVec3::from_array(photo.tint) * photo.albedo),
                )
                .with("noon_tick", noon.time.tick.0)
                .with("noon_image", colour_json(colour))
                .with("noon_ground_share", share)
                .with("space_image", colour_json(seen))
                .with("space_body_share", disc),
        );
    }
    save(path, &sheet)?;
    let report = Json::object()
        .with("kind", "colours-g9")
        .with("threshold", THRESHOLD)
        .with(
            "method",
            "CIEDE2000 under D65 between means of linear pixels of the displayed image, sky \
             masked by depth, and between mean D19 albedos. The portrait pair Thalassa-Zephyr \
             waits for E7.",
        )
        .with("adapter", crate::bench::adapter_json(&session.gpu))
        .with("bodies", records)
        .with("ground_albedo", table(&albedo, false))
        .with("noon_images", table(&ground, false))
        .with("space_images", table(&space, true));
    write_file(
        &beside(path, ".json"),
        super::encode::report(&super::e5_report(report, settings, pack)).as_bytes(),
    )?;
    writeln!(out, "{}", path.display()).map_err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn painted_planets_keep_the_package_one_albedos() {
        // Mean linear albedo of each planet texture in the original eight palettes.
        // Check the registry tile and the actual six-choice table independently.
        let assets = crate::assets::Assets::load(&[]).unwrap();
        let registry = assets.registry();
        let table = assets.gpu_materials();
        let lab = |rgb: [f32; 3]| ciede2000::lab(DVec3::from_array(rgb.map(f64::from)));
        for (name, reference) in [
            ("mare", [0.06011465, 0.06011465, 0.06352448]),
            ("moon_dust", [0.15090007, 0.15090007, 0.15682356]),
            ("moon_rock", [0.103214085, 0.10316879, 0.10556629]),
            ("world_cinder_ash", [0.50644916, 0.46318114, 0.42740148]),
            ("world_cinder_char", [0.18161027, 0.15411104, 0.1321497]),
            ("world_cinder_slag", [0.0713538, 0.05934247, 0.051327966]),
            ("world_glacia_deep", [0.029575024, 0.17845681, 0.35290214]),
            (
                "world_glacia_firn_side",
                [0.27071837, 0.5538747, 0.81341904],
            ),
            ("world_glacia_firn_top", [0.39483917, 0.61871654, 0.8445826]),
            ("world_glacia_ice", [0.041376803, 0.33950412, 0.6899114]),
            ("world_ignis_basalt", [0.03876753, 0.02807271, 0.023642063]),
            (
                "world_ignis_crust_top",
                [0.19361517, 0.13377535, 0.01932362],
            ),
            ("world_ignis_ground", [0.10083359, 0.070721835, 0.020639984]),
            ("world_ignis_lava", [0.654517, 0.1402636, 0.05128641]),
            ("world_relikt_crag", [0.19325794, 0.040844362, 0.016860867]),
            (
                "world_relikt_glass",
                [0.038840946, 0.027473215, 0.030386586],
            ),
            ("world_relikt_pale", [0.40522438, 0.29192752, 0.21682459]),
            (
                "world_relikt_rust_top",
                [0.23532733, 0.042179637, 0.017965328],
            ),
            ("world_thalassa_brine", [0.016890615, 0.2430424, 0.1971559]),
            (
                "world_thalassa_crust_top",
                [0.7677284, 0.7089698, 0.6904701],
            ),
            ("world_thalassa_salt", [0.7004355, 0.62423587, 0.58848816]),
            ("world_zephyr_crag", [0.06577558, 0.038429875, 0.07387671]),
            (
                "world_zephyr_lichen_top",
                [0.07546426, 0.044207763, 0.079125464],
            ),
            ("world_zephyr_vein", [0.089839615, 0.04775225, 0.0664048]),
        ] {
            let key = format!("cubeplanet:{name}");
            let material = table[registry.material(&key).unwrap().index()];
            let layer = registry.texture(&key).unwrap().index();
            let albedo = cp_proctex::average_color(assets.texture(layer));
            for value in [albedo, material.average_color] {
                let delta = ciede2000::difference(lab(reference), lab(value));
                assert!(delta <= 4.0, "{key}: {delta} for {value:?}");
            }
        }
    }

    #[test]
    fn the_mean_is_linear_and_leaves_the_sky_out() {
        let pixels = [255, 0, 0, 255, 0, 0, 0, 255, 0, 0, 255, 255];
        let (mean, share) = mean_colour(&pixels, |i| i < 2).unwrap();
        assert_eq!(mean, DVec3::new(0.5, 0.0, 0.0));
        assert!((share - 2.0 / 3.0).abs() < 1e-12);
        assert!(mean_colour(&pixels, |_| false).is_none());
    }

    /// The ten roles a treeless body is built of; a role that a palette leaves out falls back to
    /// Heimat's block without a word.
    const GROUND_ROLES: [&str; 10] = [
        "grass",
        "dirt",
        "stone",
        "slate",
        "limestone",
        "clay",
        "sand",
        "gravel",
        "snow",
        "water",
    ];

    #[test]
    fn no_body_but_heimat_borrows_heimats_ground_or_trees() {
        use cp_universe::ParamValue;
        let sys = crate::universe::tour::home_system().unwrap();
        for (name, _) in BODIES.into_iter().filter(|b| b.0 != "heimat") {
            let id = sys.find(&format!("cubeplanet:{name}")).unwrap();
            let params = &sys.details(id).generator_params;
            let value = |key: &str| params.iter().find(|(k, _)| *k == key).map(|(_, v)| v);
            assert_eq!(
                value("tree_density"),
                Some(&ParamValue::Float(0.0)),
                "{name}"
            );
            let Some(ParamValue::Table(palette)) = value("palette") else {
                panic!("{name} has no palette");
            };
            for role in GROUND_ROLES {
                let Some(ParamValue::String(block)) =
                    palette.iter().find(|(k, _)| *k == role).map(|(_, v)| v)
                else {
                    panic!("{name} leaves out {role}");
                };
                let own = match name {
                    "kiesel" => ["cubeplanet:moon_", "cubeplanet:mare"]
                        .iter()
                        .any(|p| block.starts_with(p)),
                    _ => block.starts_with(&format!("cubeplanet:world_{name}_")),
                };
                // Lava is nobody's but Ignis's.
                assert!(
                    own || (name, block.as_str()) == ("ignis", "cubeplanet:lava"),
                    "{name}: {role} = {block}"
                );
            }
        }
    }

    /// Each body's mean measured ground albedo in the live pack, without a GPU.
    fn measured(world: &crate::universe::Worlds) -> Vec<(&'static str, DVec3)> {
        let albedos = light::albedos(world);
        BODIES
            .into_iter()
            .map(|(name, _)| {
                let id = world.sys.find(&format!("cubeplanet:{name}")).unwrap();
                (name, albedos[id.index()].iter().sum::<DVec3>() / 6.0)
            })
            .collect()
    }

    fn live_world() -> crate::universe::Worlds {
        let engine = crate::stage::Engine::load(Pack::Live).unwrap();
        crate::universe::Worlds::without_scene(&engine).unwrap()
    }

    /// The part of G9 that needs no picture.
    #[test]
    fn all_pairs_of_ground_albedo_pass_g9() {
        let pairs = pairs(&measured(&live_world()), false);
        let close: Vec<String> = pairs
            .iter()
            .filter(|p| p.difference < THRESHOLD)
            .map(|p| format!("{}-{} {:.1}", p.names[0], p.names[1], p.difference))
            .collect();
        assert!(passes(&pairs), "{close:?}");
    }

    /// The system file's `albedo` times `tint` stands for a body until its root meshes are
    /// measured; another colour there would jump on approach. Heimat keeps its old values.
    #[test]
    fn the_system_file_holds_the_measured_colours() {
        let world = live_world();
        let mut wrong = String::new();
        for (name, mean) in measured(&world) {
            let id = world.sys.find(&format!("cubeplanet:{name}")).unwrap();
            let photo = world.sys.photometry(id);
            let file = DVec3::from_array(photo.tint) * photo.albedo;
            let off = ciede2000::difference(ciede2000::lab(mean), ciede2000::lab(file));
            if name != "heimat" && off >= 2.0 {
                wrong += &format!(
                    "{name} is {off:.1} off: albedo = {:.2}, tint = \"{}\"\n",
                    mean.max_element(),
                    hex(mean / mean.max_element()),
                );
            }
        }
        assert!(wrong.is_empty(), "{wrong}");
    }

    #[test]
    fn only_the_cloudy_pair_from_space_may_look_alike() {
        let same = DVec3::splat(0.4);
        let colours = [
            ("thalassa", same),
            ("zephyr", same),
            ("cinder", DVec3::ZERO),
        ];
        assert_eq!(pairs(&colours, true).len(), 3);
        assert!(passes(&pairs(&colours, true)));
        assert!(!passes(&pairs(&colours, false)));
        let colours = [("ignis", same), ("zephyr", same)];
        assert!(!passes(&pairs(&colours, true)));
        let bodies = BODIES.map(|(name, _)| (name, same));
        assert_eq!(pairs(&bodies, false).len(), 28);
    }
}
