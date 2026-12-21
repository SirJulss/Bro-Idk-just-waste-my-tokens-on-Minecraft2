//! U16's sky behind the stars, pixel by pixel: what the pre-report's constant sky per track
//! leaves out. Every pixel of an aperture and of its 17-20 px ring takes the panorama as
//! `background.wgsl` samples and grades it (`sky_input`) times the transmission T of the cloud
//! layer of `voxel/lighting.wgsl`. With it O-U16-T's clock-held repeat (L36 (4)) can be predicted
//! before a GPU run: the 17 December run held star 1002050968628166659 at 5.914 %.
//!
//! Not modelled: terrain, and the clouds' own light, which the dark adaptation holds within
//! 1.5 % of the clear sky's (`exposure_fill.w`). Print the table with
//! `cargo test -p cp-app --lib u16_held_pan -- --nocapture`.
use super::*;
use crate::stage::Engine;
use std::sync::OnceLock;

/// The star whose clock-held repeat failed on the GPU on 17 December 2026 (V 6.46).
const STAR: u64 = 1_002_050_968_628_166_659;
/// The exposure the panorama was adapted to in that run (`light::DIFFUSE_EXPOSURE` now).
const MEASURED_EXPOSURE: f64 = 1e6;
/// `sky_data`'s panorama resolution.
const PANORAMA: usize = 1024;

/// The scalar WGSL constant `name` of `voxel/lighting.wgsl`.
fn shader_constant(name: &str) -> f64 {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../cp-render/src/shader/wgsl/voxel/lighting.wgsl");
    let text = std::fs::read_to_string(path).unwrap();
    let start = format!("const {name}: f32 = ");
    let line = text.lines().find_map(|l| l.strip_prefix(&start)).unwrap();
    line.trim_end_matches(';').parse().unwrap()
}

/// The panorama as `sky_data` bakes it (W/m²/sr), read as the sky pass's linear sampler reads it.
struct Panorama(Vec<[f32; 4]>);

impl Panorama {
    fn bake(engine: &Engine) -> Self {
        let rows: Vec<OnceLock<Vec<[f32; 4]>>> = (0..PANORAMA).map(|_| OnceLock::new()).collect();
        engine.jobs.par_for(PANORAMA, 4, |y| {
            let mut row = vec![[0.; 4]; PANORAMA];
            let y32 = y as u32;
            cp_universe::bake_sky_rows(&HOME_POSITION, PANORAMA as u32, y32..y32 + 1, &mut row);
            rows[y].set(row).unwrap();
        });
        Self(
            rows.into_iter()
                .flat_map(|r| r.into_inner().unwrap())
                .collect(),
        )
    }

    /// `octahedral_encode(galactic.xzy)` and the bilinear fetch, clamped at the border.
    fn at(&self, galactic: DVec3) -> [f64; 3] {
        let n = galactic / (galactic.x.abs() + galactic.y.abs() + galactic.z.abs());
        let (mut u, mut v) = (n.x, n.z);
        if n.y < 0. {
            let sign = |x: f64| if x >= 0. { 1. } else { -1. };
            (u, v) = ((1. - v.abs()) * sign(u), (1. - u.abs()) * sign(v));
        }
        let texel = |v: f64| (v * 0.5 + 0.5) * PANORAMA as f64 - 0.5;
        let (u, v) = (texel(u), texel(v));
        let get = |x: f64, y: f64| {
            let clamp = |v: f64| v.clamp(0., PANORAMA as f64 - 1.) as usize;
            let t = self.0[clamp(y) * PANORAMA + clamp(x)];
            [0, 1, 2].map(|i| f64::from(t[i]))
        };
        let (x, y) = (u.floor(), v.floor());
        mix(
            mix(get(x, y), get(x + 1., y), u - x),
            mix(get(x, y + 1.), get(x + 1., y + 1.), u - x),
            v - y,
        )
    }
}

/// `value_noise` of `common/noise.wgsl`.
fn value_noise(p: [f64; 2]) -> f64 {
    let cell = p.map(f64::floor);
    let w = [0, 1].map(|i| {
        let f = p[i] - cell[i];
        f * f * (3. - 2. * f)
    });
    let corner = |dx: i32, dy: i32| {
        let x = (cell[0] as i32 + dx) as u32;
        let y = (cell[1] as i32 + dy) as u32;
        let mut h = x.wrapping_mul(0x8da6_b343) ^ y.wrapping_mul(0xd816_3841);
        h = (h ^ (h >> 15)).wrapping_mul(0x2c1b_3c6d);
        h ^= h >> 12;
        f64::from(h & 0xffff) / 65535.
    };
    let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
    lerp(
        lerp(corner(0, 0), corner(1, 0), w[0]),
        lerp(corner(0, 1), corner(1, 1), w[0]),
        w[1],
    )
}

/// The cloud layer over the eye: `clouds` of `voxel/lighting.wgsl`, its opacity only, on the
/// ground (`VoxelRenderer::set_space` 0, cloud opacity 1).
struct Clouds {
    up: DVec3,
    along: DVec3,
    across: DVec3,
    anchor: [f64; 2],
    focal: f64,
    height: f64,
    period: f64,
    cover: f64,
    haze: f64,
}

impl Clouds {
    fn new(position: DVec3, up: DVec3, focal: f64) -> Self {
        let side = if up.x.abs() > 0.9 { DVec3::Z } else { DVec3::X };
        let across = side.cross(up).normalize();
        let along = up.cross(across);
        let anchor = cp_render::voxel::cloud_anchor(position).as_dvec3();
        Self {
            up,
            along,
            across,
            anchor: [anchor.dot(along), anchor.dot(across)],
            focal,
            height: shader_constant("CLOUD_HEIGHT"),
            period: shader_constant("CLOUD_PERIOD"),
            cover: shader_constant("CLOUD_COVER"),
            haze: shader_constant("CLOUD_HAZE"),
        }
    }

    /// T in the unit `direction` (the home body's axes).
    fn transmission(&self, direction: DVec3) -> f64 {
        let height = direction.dot(self.up);
        if height <= 0.002 {
            return 1.;
        }
        let distance = self.height / height;
        let hit = direction * distance;
        let mut p = [
            (hit.dot(self.along) + self.anchor[0]) / self.period,
            (hit.dot(self.across) + self.anchor[1]) / self.period,
        ];
        let footprint = distance / (self.focal * height * self.period);
        let (mut density, mut weight, mut frequency, mut total) = (0., 0.5, 1., 0.);
        for _ in 0..5 {
            let sharp = (1.5 - 2. * footprint * frequency).clamp(0., 1.);
            density += weight * (0.5 + (value_noise(p) - 0.5) * sharp);
            total += weight;
            p = [1.6 * p[0] - 1.2 * p[1] + 5.3, 1.2 * p[0] + 1.6 * p[1] + 1.7];
            weight *= 0.5;
            frequency *= 2.;
        }
        let cover = smoothstep(self.cover, self.cover + 0.16, density / total);
        1. - cover * det::exp(-distance / self.haze)
    }
}

/// One frame of a pan: the runtime's light, the camera in system axes, the placed stars, and the
/// rotations from system axes to the home body's (the clouds) and the galaxy's (the panorama).
struct Frame {
    e: Exposed,
    camera: UniverseCamera,
    stars: Vec<Option<Placed>>,
    to_body: DQuat,
    up: DVec3,
    sun: DVec3,
}

/// One track's flux-normalised composite input per frame: the star through the clouds, and the
/// ring-subtracted sky behind it. T's range covers the aperture over all frames; `contrast` is
/// the centre pixel's on/off step in the first frame (`star_detection::confirmed`).
#[derive(Clone, Default)]
struct Parts {
    star: Vec<f64>,
    sky: Vec<f64>,
    t: (f64, f64),
    contrast: f64,
}

impl Parts {
    /// std/mean of the sum, infinite for a mean that is not positive.
    fn scatter(&self) -> f64 {
        let sum: Vec<f64> = (self.star.iter().zip(&self.sky))
            .map(|(s, p)| s + p)
            .collect();
        relative_std(&sum).unwrap_or(f64::INFINITY)
    }
    /// L33 (2)'s class (a).
    fn occluded(&self) -> bool {
        (self.t.1 - self.t.0) / self.t.1 > pan::OCCLUDED_T
    }
}

struct Sky<'a> {
    model: &'a Model<'a>,
    engine: &'a Engine,
    panorama: Panorama,
}

impl Sky<'_> {
    /// The 64 pan frames from `epoch`, with the clock running or held (O-U16-T). `exposure`
    /// replaces the panorama's gain by max(1, exposure / P).
    fn frames(&self, epoch: u64, held: bool, exposure: Option<f64>) -> Vec<Frame> {
        let site = &self.model.site;
        let (sys, home) = (site.sys, site.home);
        let mut p = 0.;
        (0..64)
            .map(|k| {
                let (mut time, camera) = pose(site, epoch, f64::from(k) / 60.);
                if held {
                    time = instant(Tick(epoch), 0.);
                }
                let mut e = exposed(self.model.world, home, time, camera, p, true);
                p = e.p;
                if let Some(x) = exposure {
                    e.diffuse_gain = (x / e.p).max(1.);
                }
                let (c, stars) = place(
                    sys,
                    home,
                    site.ground,
                    (time, camera),
                    &e,
                    self.model.catalogue,
                );
                let f = sys.frames_at(time);
                let body = &f[home.index()];
                Frame {
                    e,
                    camera: c,
                    stars,
                    to_body: body.orientation.conjugate(),
                    up: body.direction_to_parent(sys.gravity(home).up(site.ground)),
                    sun: (f[sys.root().index()].position - c.position).normalize(),
                }
            })
            .collect()
    }

    /// The tracks of the catalogue stars `picked` over `frames`; a star that leaves the sensor
    /// keeps fewer than 64 frames.
    fn tracks(&self, frames: &[Frame], picked: &[usize]) -> Vec<Parts> {
        let site = &self.model.site;
        let focal = 0.5 * H as f64 / (frames[0].camera.fov_y * 0.5).tan();
        let clouds = Clouds::new(
            site.ground,
            site.sys.gravity(site.home).up(site.ground),
            focal,
        );
        let texels = &self.panorama;
        let galaxy = site.sys.placement().expect("home placement");
        let out: Vec<OnceLock<Parts>> = picked.iter().map(|_| OnceLock::new()).collect();
        self.engine.jobs.par_for(picked.len(), 4, |i| {
            let mut parts = Parts {
                t: (1., 0.),
                ..Parts::default()
            };
            let still = frames[0].stars[picked[i]].expect("a picked star is placed");
            for frame in frames {
                let at = tracked_at(frames[0].camera, frame.camera, still.x, still.y);
                let (Some((u, v)), Some(splat)) =
                    (at, frame.stars[picked[i]].and_then(|s: Placed| s.splat))
                else {
                    continue;
                };
                let field = pan::field_factor((W, H), focal, (u, v));
                let (x, y) = (u.floor() as usize, v.floor() as usize);
                let (mut star, mut aperture, mut ring) = (0., 0., Vec::with_capacity(592));
                for py in y.saturating_sub(20)..=(y + 20).min(H - 1) {
                    for px in x.saturating_sub(20)..=(x + 20).min(W - 1) {
                        let d = px.abs_diff(x).max(py.abs_diff(y));
                        if d > 2 && d < 17 {
                            continue;
                        }
                        let ray = DVec3::new(
                            (px as f64 + 0.5 - W as f64 * 0.5) / focal,
                            (H as f64 * 0.5 - py as f64 - 0.5) / focal,
                            -1.,
                        );
                        let dir = frame.camera.orientation * ray.normalize();
                        let t = clouds.transmission(frame.to_body * dir);
                        let sky = |glow| {
                            let contrast = PanoramaContrast::ThroughAir;
                            sky_input(&frame.e, dir, frame.up, frame.sun, glow, contrast)
                        };
                        let clear = sky([0.; 3]);
                        let full = sky(texels.at(galaxy.direction_to_galaxy(dir)));
                        let behind = mix(clear, full, t);
                        if d > 2 {
                            ring.push(luma(behind));
                            continue;
                        }
                        let weight = splat.weight(px as i64, py as i64) * t;
                        star += luma(splat.flux) * weight;
                        aperture += luma(behind);
                        parts.t = (parts.t.0.min(t), parts.t.1.max(t));
                        if d == 0 && parts.star.is_empty() {
                            let lit = add(behind, scale(splat.flux, weight));
                            let on = codes(shown(lit), px, py);
                            let off = codes(shown(behind), px, py);
                            parts.contrast =
                                luma([0, 1, 2].map(|i| f64::from(on[i]) - f64::from(off[i])));
                        }
                    }
                }
                parts.star.push(star / field);
                parts.sky.push((aperture - 25. * median(&mut ring)) / field);
            }
            assert!(out[i].set(parts).is_ok());
        });
        out.into_iter().map(|o| o.into_inner().unwrap()).collect()
    }
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

/// O-U16-T's branch 2 (L33 (5), L36 (4)) and the composite input of classes (b) and (c) over the
/// real sky: the panorama times the clouds' T stays a background. With the panorama at the gain
/// of the 17 December run the model repeats that run's failure, and the same track passes with the
/// shipped gain, as do the five tracks it ranks worst and every gated one.
#[test]
#[allow(clippy::print_stdout)]
fn u16_held_pan_over_the_panorama_and_the_clouds() {
    // Pins of measured runs: they belong to the colours and the moon of the frozen pack.
    let engine = Engine::load(crate::content_check::Pack::Frozen).unwrap();
    let world = Worlds::without_scene(&engine).unwrap();
    let sys: &SystemDef = &world.sys;
    let home = world.home;
    let (source, _) = crate::universe::generators::build(sys, home, &engine).unwrap();
    let (face, a, b) = source.start_point();
    let cube = sys.body(home).cube().unwrap();
    let catalogue = cp_universe::StarCatalogue::new(cp_universe::HOME_SYSTEM_SEED).observed_sky(
        &HOME_POSITION,
        6.5,
        &cp_universe::ColorLut::new(),
    );
    let panorama = Panorama::bake(&engine);
    let model = Model {
        site: Site {
            sys,
            home,
            moon: sys.find("cubeplanet:kiesel").unwrap(),
            ground: crate::universe::worlds::surface_point(cube, &source, face, a, b, 1.7),
        },
        world: &world,
        catalogue: &catalogue,
        glow: catalogue.iter().map(|s| panorama.at(s.direction)).collect(),
        radius: OBSERVED_RADIUS,
        perception: true,
    };
    let sky = Sky {
        model: &model,
        engine: &engine,
        panorama,
    };
    // The measured failure: 5.914 % with a star of 0.0073984 and a sky residual of -0.0049822
    // (u16-held-349425.csv, rank 0).
    let star = catalogue.iter().position(|s| s.id.0 == STAR).unwrap();
    let held = |exposure| sky.tracks(&sky.frames(349_425, true, exposure), &[star]);
    let measured = &held(Some(MEASURED_EXPOSURE))[0];
    println!(
        "star {STAR} held, panorama at {MEASURED_EXPOSURE:e}: star {:.7}, sky {:.7}, {:.3} %",
        mean(&measured.star),
        mean(&measured.sky),
        measured.scatter() * 100.
    );
    assert!((mean(&measured.star) / 0.007_398_4 - 1.).abs() < 0.01);
    assert!((mean(&measured.sky) / -0.004_982_2 - 1.).abs() < 0.08);
    assert!((measured.scatter() / 0.059_143 - 1.).abs() < 0.1);
    let shipped = &held(None)[0];
    println!(
        "the same with the shipped gain: sky {:.7}, {:.3} %",
        mean(&shipped.sky),
        shipped.scatter() * 100.
    );
    let mut failures = Vec::new();
    if shipped.scatter() > 0.02 {
        failures.push(format!("star {STAR} held: {:.4}", shipped.scatter()));
    }
    for tick in [349_425, NIGHT_START] {
        let detected: Vec<usize> = model
            .predict(tick, PanoramaContrast::ThroughAir)
            .complete()
            .filter(|(_, t)| !t.crowded())
            .map(|(j, _)| *j)
            .collect();
        let running = sky.tracks(&sky.frames(tick, false, None), &detected);
        // The prediction has no clouds: a star that they dim below 8 codes is no track.
        let mut ranked: Vec<(usize, &Parts)> = (detected.iter().copied().zip(&running))
            .filter(|(_, t)| t.contrast >= 8.)
            .collect();
        assert!(ranked.iter().all(|(_, t)| t.star.len() == 64));
        ranked.sort_by(|a, b| b.1.scatter().total_cmp(&a.1.scatter()));
        let (occluded, gated): (Vec<_>, Vec<_>) =
            ranked.into_iter().partition(|(_, t)| t.occluded());
        let worst: Vec<usize> = occluded.iter().take(5).map(|(j, _)| *j).collect();
        let repeated = sky.tracks(&sky.frames(tick, true, None), &worst);
        println!(
            "tick {tick}: {} uncrowded tracks behind clouds, {} clear",
            occluded.len(),
            gated.len()
        );
        for ((j, run), held) in occluded.iter().zip(&repeated) {
            println!(
                "  held {} V {:.2}: running {:.3} %, held {:.3} % (T {:.3}..{:.3})",
                catalogue[*j].id.0,
                catalogue[*j].magnitude,
                run.scatter() * 100.,
                held.scatter() * 100.,
                run.t.0,
                run.t.1
            );
            if held.scatter() > 0.02 {
                failures.push(format!(
                    "tick {tick}: {} held {:.4}",
                    catalogue[*j].id.0,
                    held.scatter()
                ));
            }
        }
        for (j, run) in gated.iter().take(3) {
            println!(
                "  clear {} V {:.2}: {:.3} %",
                catalogue[*j].id.0,
                catalogue[*j].magnitude,
                run.scatter() * 100.
            );
            // The star pan is gated at the dark instant; the night start's is reported.
            if tick == 349_425 && run.scatter() > 0.02 {
                failures.push(format!("{} clear {:.4}", catalogue[*j].id.0, run.scatter()));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
