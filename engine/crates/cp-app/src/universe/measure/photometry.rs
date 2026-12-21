//! Display-space photometry. Reports label units explicitly where the runtime exports only sRGB.
use super::{
    SIZE, Session, failure, metrics,
    silhouette::{aimed, depth_mask},
};
use crate::{
    Failure,
    json::Json,
    universe::{RouteName, RouteSample, UniverseCamera, UniverseFrameReport},
};
use cp_core::{det, frames::BodyFrame, ids::BodyId, math::DVec3, time::Tick};
use cp_render::debug_view::DebugView;
use cp_universe::{RefFrame, SimTime};
use pan::{Class, Kind, PAN_FRAMES, Readout, Track};

mod held;
/// U16's pan: readbacks, sums, classes, crowding, the field factor and reports (L33 (2), (4),
/// (5); L36 (2)–(4), (6)).
mod pan;

pub(super) fn eclipse(s: &mut Session) -> Result<Json, Failure> {
    let route = s.scene.route(RouteName::Eclipse)?;
    let pose = route.sample(0.0);
    s.scene.isolate(Some(route.home));
    s.renderer
        .debug_view_mut()
        .select(DebugView::Eclipse)
        .map_err(failure)?;
    s.settle(&pose)?;
    s.warm(&pose, 32)?;
    s.renderer.request_depth_readback();
    s.frame(pose.clone())?;
    let depth = s
        .renderer
        .take_depth(&s.gpu)
        .map_err(failure)?
        .ok_or_else(|| failure("missing eclipse depth"))?;
    let image = s.image()?;
    let sys = s.scene.system();
    let f = sys.frames_at(pose.time);
    let eye = pose.camera.in_frame(RefFrame::System, sys, &f);
    let focal = 0.5 * f64::from(SIZE.1) / (eye.fov_y * 0.5).tan();
    let mut actual = Vec::new();
    let mut predicted = Vec::new();
    let mut umbra = Vec::new();
    let step = 4usize;
    for y in (0..SIZE.1).step_by(step) {
        for x in (0..SIZE.0).step_by(step) {
            let d = depth.at(x, y);
            let shade = if d > 0.0 {
                let z = 0.1 / f64::from(d);
                let dir = DVec3::new(
                    (f64::from(x) + 0.5 - f64::from(SIZE.0) * 0.5) / focal,
                    (f64::from(SIZE.1) * 0.5 - f64::from(y) - 0.5) / focal,
                    -1.0,
                );
                let pt = eye.position + eye.orientation * dir * z;
                let visibility = sys.sun_visibility(&f, pt, Some(route.home));
                if visibility <= 1e-6 {
                    umbra.push((x, y, pt));
                }
                visibility
            } else {
                1.0
            };
            predicted.push(shade <= 1e-6);
            actual.push(d > 0.0 && image.pixel(x, y)[0..3].iter().all(|c| *c <= 1));
        }
    }
    let width = SIZE.0 as usize / step;
    let a = metrics::centroid(&actual, width);
    let p = metrics::centroid(&predicted, width);
    let xmin = predicted
        .iter()
        .enumerate()
        .filter(|(_, v)| **v)
        .map(|(i, _)| i % width)
        .min();
    let xmax = predicted
        .iter()
        .enumerate()
        .filter(|(_, v)| **v)
        .map(|(i, _)| i % width)
        .max();
    let diff = a
        .zip(p)
        .zip(xmin.zip(xmax))
        .map(|(((a, _), (p, _)), (lo, hi))| {
            (a[0] - p[0]).hypot(a[1] - p[1]) / (hi - lo + 1) as f64
        });
    let centre = p
        .ok_or_else(|| failure("no predicted umbra in the orbital capture"))?
        .0;
    let offset = |&(x, y, _): &(u32, u32, DVec3)| {
        (f64::from(x) / step as f64 + 0.5 - centre[0])
            .hypot(f64::from(y) / step as f64 + 0.5 - centre[1])
    };
    let (_, _, pt) = umbra
        .iter()
        .min_by(|a, b| offset(a).total_cmp(&offset(b)))
        .ok_or_else(|| failure("no umbra surface sample"))?;
    let mut meter = super::hdr::Photometer::new(s, 128, 128)?;
    let home = f[route.home.index()];
    let (up, clearance) = meter
        .world
        .world(route.home)
        .ok_or_else(|| failure("missing ground receiver"))?
        .clearance(home.point_to_body(*pt));
    let up = home.direction_to_parent(up);
    let ground_point = *pt - up * clearance;
    let site = ground_point + up * 1.7;
    let ground = aimed(site, f[sys.root().index()].position, 30., pose.time);
    let vis = sys.sun_visibility(&f, site, Some(route.home));
    // The Eclipse debug shader returns the only changing factor of the direct
    // beam at this location, normalized to the uneclipsed beam (1).
    let down = aimed(site, ground_point, 30., pose.time);
    s.settle(&down)?;
    s.warm(&down, 32)?;
    let mask = depth_mask(s, &down)?;
    let frame = s.frame(down.clone())?;
    let centre = (128 / 2) * 128 + 128 / 2;
    let observed = meter.read(s, &down, &frame, route.home.into(), 1.)?[centre][0];
    let control = meter.read(
        s,
        &down,
        &frame,
        super::hdr::Receiver::Unoccluded(route.home),
        1.,
    )?[centre][0];
    let covered = mask[(SIZE.1 / 2 * SIZE.0 + SIZE.0 / 2) as usize];
    let direct = (covered && control > 0.).then(|| observed / control);
    s.renderer
        .debug_view_mut()
        .select(DebugView::Off)
        .map_err(failure)?;
    s.scene.isolate(None);
    s.settle(&ground)?;
    s.warm(&ground, 32)?;
    let sun = s.image()?.pixel(SIZE.0 / 2, SIZE.1 / 2);
    let frame = s.frame(ground.clone())?;
    let ground_sky = meter
        .read(s, &ground, &frame, super::hdr::Receiver::All, 1.)?
        .iter()
        .map(|p| p[1])
        .fold(0., f64::max);
    let sys = s.scene.system();
    let eclipse_tick = (0..=172800u64)
        .step_by(5)
        .find(|sec| {
            let f = sys.frames_at(SimTime::at(Tick(sec * 60)));
            let moon = f[route.moon.index()];
            let r = sys.body(route.moon).reference_radius();
            sys.sun_visibility(&f, moon.position, Some(route.moon)) == 0.0
                && (0u32..8).all(|corner| {
                    let coordinate = |bit: u32| if corner & (1u32 << bit) == 0 { -r } else { r };
                    let p = moon.point_to_parent(DVec3::new(
                        coordinate(0),
                        coordinate(1),
                        coordinate(2),
                    ));
                    sys.sun_visibility(&f, p, Some(route.moon)) == 0.0
                })
        })
        .ok_or_else(|| failure("no lunar umbra during the search interval"))?;
    let lunar_time = SimTime::at(Tick(eclipse_tick * 60));
    let f = sys.frames_at(lunar_time);
    let moon = f[route.moon.index()].position;
    // L26: the umbra criterion is sampled while Kiesel's centre lies in the umbra. The
    // search above asks more (the eight corners too); report the centre's own value at
    // the sampled tick and the entry of this passage on the five-second sampling grid.
    let centre_visibility = sys.sun_visibility(&f, moon, Some(route.moon));
    let centre_umbra_from = (0..=eclipse_tick)
        .rev()
        .step_by(5)
        .take_while(|sec| {
            let f = sys.frames_at(SimTime::at(Tick(sec * 60)));
            sys.sun_visibility(&f, f[route.moon.index()].position, Some(route.moon)) == 0.0
        })
        .last();
    let home = route.home;
    let body = route.moon;
    // Kiesel's mean luminance from 90 km on Heimat's side, eclipsed and with the
    // occluders removed from its light record.
    let mut lunar_pair = |s: &mut Session, time: SimTime| {
        let sys = s.scene.system();
        let f = sys.frames_at(time);
        let moon = f[body.index()].position;
        let toward_home = (f[home.index()].position - moon).normalize();
        let lunar = aimed(moon + 90000. * toward_home, moon, 60., time);
        s.scene.isolate(Some(body));
        s.settle(&lunar)?;
        s.warm(&lunar, 32)?;
        let mask = depth_mask(s, &lunar)?;
        let frame = s.frame(lunar.clone())?;
        let mean = |pixels: Vec<[f64; 2]>| {
            let mut sum = 0.;
            let mut count = 0;
            for (i, p) in pixels.iter().enumerate() {
                let x = (SIZE.0 as usize - 128) / 2 + i % 128;
                let y = (SIZE.1 as usize - 128) / 2 + i / 128;
                if mask[y * SIZE.0 as usize + x] {
                    sum += p[0];
                    count += 1;
                }
            }
            (count > 0).then(|| sum / f64::from(count))
        };
        let shadow = mean(meter.read(s, &lunar, &frame, body.into(), 1.)?);
        let control = mean(meter.read(
            s,
            &lunar,
            &frame,
            super::hdr::Receiver::Unoccluded(body),
            1.,
        )?);
        Ok::<_, Failure>((shadow, control))
    };
    // Reported, not gated: the first five-second sample with the centre in the umbra, where parts
    // of Kiesel are still in the penumbra.
    let entry_ratio = match centre_umbra_from {
        Some(sec) if sec != eclipse_tick => {
            let (shadow, control) = lunar_pair(s, SimTime::at(Tick(sec * 60)))?;
            shadow
                .zip(control)
                .and_then(|(a, b)| (b > 0.).then(|| a / b))
        }
        _ => None,
    };
    let (shadow, control) = lunar_pair(s, lunar_time)?;
    Ok(Json::object()
        .with("orbit_tick", pose.time.tick.0)
        .with("stride_px", step)
        .with("predicted_umbra_samples", p.map_or(0, |(_, n)| n))
        .with("actual_umbra_samples", a.map_or(0, |(_, n)| n))
        .with("centroid_width_error", diff)
        .with(
            "area_relative_error",
            p.map(|(_, n)| (a.map_or(0, |(_, n)| n) as f64 / n as f64 - 1.0).abs()),
        )
        .with("ground_tick", ground.time.tick.0)
        .with("ground_analytic_visibility", vis)
        .with("ground_depth_observed", covered)
        .with("ground_direct_ratio", direct)
        .with("ground_sky_sun_max", ground_sky)
        .with("lunar_tick", lunar_time.tick.0)
        .with("lunar_centre_sun_visibility", centre_visibility)
        .with("lunar_centre_in_umbra", centre_visibility == 0.0)
        .with(
            "lunar_centre_umbra_first_tick",
            centre_umbra_from.map(|s| s * 60),
        )
        .with(
            "lunar_luminance_ratio_at_centre_umbra_first_tick",
            entry_ratio,
        )
        .with("lunar_luminance", shadow)
        .with("uneclipsed_luminance", control)
        .with(
            "lunar_luminance_ratio",
            shadow
                .zip(control)
                .and_then(|(a, b)| (b > 0.).then(|| a / b)),
        )
        .with(
            "ground_composite_sun_centre_rgb",
            sun[..3]
                .iter()
                .map(|&c| Json::from(u32::from(c)))
                .collect::<Vec<_>>(),
        ))
}

pub(super) mod chain;

/// One receding pass of `probe handover`: the body's edge shrinks from `from_px` by
/// the gate's factor of 8^(1/299) per frame while the TAA history keeps running.
struct Recede<'a> {
    readback: &'a super::hdr::LinearReadback,
    /// Side of the read-back window; the outer two pixels are the background ring.
    window: usize,
    from_px: f64,
    frames: u32,
    phase_deg: f64,
    /// A lateral drift of 0.3 px per frame over every frame of the pass (L32 (9)); the
    /// read-back window follows the body.
    drift: bool,
    /// The terrain↔cube↔point chain: its reference is [`chain::exact_cube_flux`], with the
    /// far-field `lambert_cube_flux` reported next to it. The 8 → 1 px gate keeps the latter.
    chain: bool,
}
struct Receded {
    samples: Vec<Json>,
    relative_step_max: Option<f64>,
    zero_to_nonzero_steps: u32,
    relative_flux_error_max: f64,
    /// The same against the far-field `lambert_cube_flux`; chain passes report it.
    far_field_error_max: f64,
    offset_max: f64,
    /// Frames of a pass beyond 90° whose exact reference is 0 (no lit face seen).
    unreferenced_frames: u32,
    /// The eye's azimuth about the sun direction (0 below 90° phase).
    azimuth_deg: f64,
}
impl Recede<'_> {
    fn run(
        &self,
        s: &mut Session,
        body: cp_core::ids::BodyId,
        face_y: [f64; 6],
        time: SimTime,
    ) -> Result<Receded, Failure> {
        let sys = s.scene.system();
        let f = sys.frames_at(time);
        let centre = f[body.index()].position;
        let orientation = f[body.index()].orientation;
        let to_sun = (f[sys.root().index()].position - centre).normalize();
        // On the full-phase ray the eye can pass through the star before the
        // planet reaches one pixel. Keep the solar disc outside the aperture
        // for the entire sweep, starting at the pass's prescribed phase angle.
        let tangent = if self.phase_deg == 45. {
            1.
        } else {
            cp_core::det::tan(self.phase_deg.to_radians())
        };
        // Beyond 90° the tangent changes sign: the eye moves to the night side.
        let side = if self.phase_deg < 90. { 1. } else { -1. };
        let edge = 2.0 * sys.body(body).reference_radius();
        let irradiance = sys.irradiance(&f, centre) * 4. / cp_universe::SOLAR_CONSTANT;
        let along = |u: DVec3| (to_sun * side + u * (tangent * side)).normalize();
        let base = to_sun.any_orthonormal_vector();
        // At a crescent phase a cube can turn every lit face away from the eye at some
        // azimuths about the sun direction (reference 0). Take the azimuth, in 5° steps, at
        // which the cube's crescent is brightest; below 90° the azimuth stays 0.
        let (azimuth_deg, direction) = if self.phase_deg < 90. {
            (0., along(base))
        } else {
            let (_, azimuth, direction) = (0..72u32)
                .map(|k| {
                    let (sin, cos) = cp_core::det::sin_cos(f64::from(5 * k).to_radians());
                    let direction = along(base * cos + to_sun.cross(base) * sin);
                    let lambert = cp_universe::lambert_cube_flux(
                        face_y,
                        edge / 2.,
                        orientation,
                        to_sun,
                        direction,
                        1.,
                        1.,
                    );
                    (lambert, f64::from(5 * k), direction)
                })
                .fold((f64::MIN, 0., base), |best, next| {
                    if next.0 > best.0 { next } else { best }
                });
            (azimuth, direction)
        };
        let focal = 0.5 * f64::from(SIZE.1) / (30f64.to_radians()).tan();
        let (w, mid) = (self.window, 0.5 * (self.window as f64 - 1.0));
        let centred = self.readback.centred();
        let mut previous: Option<f64> = None;
        let mut out = Receded {
            samples: Vec::new(),
            relative_step_max: None,
            zero_to_nonzero_steps: 0,
            relative_flux_error_max: 0.0,
            far_field_error_max: 0.0,
            offset_max: 0.0,
            unreferenced_frames: 0,
            azimuth_deg,
        };
        for i in 0..self.frames {
            let extent = self.from_px * (1.0 / 8.0f64).powf(f64::from(i) / 299.0);
            let distance = focal * edge / extent;
            let mut pose = aimed(centre + direction * distance, centre, 60.0, time);
            // L32 (9): 0.3 px per frame from the first frame to the last (about 209 px over
            // 699 frames), so both bands are crossed off-centre.
            let offset = if self.drift { 0.3 * f64::from(i) } else { 0. };
            out.offset_max = out.offset_max.max(offset);
            let observer = if self.drift {
                // Translate the eye sideways at fixed radial distance; the optical axis
                // stays parallel to that of the centred pass. Use the actual changing
                // phase in the independent Lambert integral.
                let right = pose.camera.orientation * DVec3::X;
                let ray = (direction - right * (offset / focal)).normalize();
                pose.camera.position = centre + distance * ray;
                ray
            } else {
                direction
            };
            // The eye relative to the body's centre, without the system frame's large offsets.
            let eye = observer * distance;
            if i == 0 {
                s.settle(&pose)?;
                s.warm(&pose, 32)?;
            }
            s.frame(pose)?;
            // The window moves with the body's image by whole pixels; the body sits `offset`
            // pixels right of the frame centre.
            let shift = offset.floor();
            let samples_hdr = self
                .readback
                .submitted_at(s, [centred[0] + shift as u32, centred[1]])?;
            // Admit the projected circumsphere and the whole 16 px point PSF. Keep
            // the sky background local to the source as its image moves and shrinks.
            let half = (0.5 * 3f64.sqrt() * extent / (1. - 0.5 * 3f64.sqrt() * extent / focal)
                + 2.)
                .ceil()
                .max(18.)
                .min(mid - 2.);
            let centre_x = mid + (offset - shift);
            let mut aperture = Vec::new();
            let mut ring = Vec::new();
            for (i, [terrain, sky]) in samples_hdr.into_iter().enumerate() {
                let (x, y) = (i % w, i / w);
                let l = terrain + sky;
                let separation = (x as f64 - centre_x).abs().max((y as f64 - mid).abs());
                if (2..w - 2).contains(&x)
                    && (2..w - 2).contains(&y)
                    && (self.from_px == 8. || separation <= half)
                {
                    // The pixel's solid angle about the frame's optical axis.
                    let r2 =
                        (x as f64 - mid + shift).powi(2) + (y as f64 - mid).powi(2) + focal * focal;
                    aperture.push((l, focal / r2.powf(1.5)))
                } else if self.from_px == 8. || separation <= half + 2. {
                    ring.push(l)
                }
            }
            ring.sort_by(f64::total_cmp);
            let background = ring[ring.len() / 2];
            let flux: f64 = aperture
                .iter()
                .map(|(l, solid_angle)| (l - background) * solid_angle)
                .sum();
            if let Some(v) = previous {
                if v == 0. && flux != 0. {
                    out.zero_to_nonzero_steps += 1;
                } else {
                    let change = if v == 0. { 0. } else { (flux / v - 1.).abs() };
                    out.relative_step_max = Some(change.max(out.relative_step_max.unwrap_or(0.0)));
                }
            }
            previous = Some(flux);
            let far_field = cp_universe::lambert_cube_flux(
                face_y,
                edge / 2.0,
                orientation,
                to_sun,
                observer,
                irradiance,
                distance,
            );
            // §9 U15: in the chain each visible face's exact solid angle from this frame's eye.
            let predicted = if self.chain {
                chain::exact_cube_flux(face_y, edge / 2.0, orientation, to_sun, eye, irradiance)
            } else {
                far_field
            };
            // Below 90° a lit face always faces the eye (also from 128 px). Beyond it a crescent
            // can show no lit face from the eye: such frames have no relative error.
            if !flux.is_finite() || (self.phase_deg < 90. && (predicted <= 0.0 || far_field <= 0.0))
            {
                return Err(failure("invalid reference or HDR flux"));
            }
            if predicted > 0. {
                out.relative_flux_error_max = out
                    .relative_flux_error_max
                    .max((flux / predicted - 1.).abs());
            } else {
                out.unreferenced_frames += 1;
            }
            if far_field > 0. {
                out.far_field_error_max =
                    out.far_field_error_max.max((flux / far_field - 1.).abs());
            }
            let mut sample = Json::object()
                .with("diameter_px", extent)
                .with("offset_px", offset)
                .with(
                    "phase_deg",
                    cp_core::det::acos(to_sun.dot(observer).clamp(-1., 1.)).to_degrees(),
                )
                .with("integrated_flux", flux)
                .with("reference_flux", predicted);
            if self.chain {
                sample = sample.with("far_field_flux", far_field);
            }
            out.samples.push(sample);
        }
        Ok(out)
    }

    /// A chain row of `probe handover` (§9 U15, L32 (9)).
    fn chain_row(&self, body: cp_core::ids::BodyId, pass: Receded) -> Json {
        Json::object()
            .with("body", body.0)
            .with("from_px", self.from_px)
            .with(
                "to_px",
                self.from_px * (1.0 / 8.0f64).powf(f64::from(self.frames - 1) / 299.),
            )
            .with("phase_deg", self.phase_deg)
            .with("azimuth_deg", pass.azimuth_deg)
            .with("drift_px_per_frame", if self.drift { 0.3 } else { 0. })
            .with("drift_offset_max_px", pass.offset_max)
            .with("readback_px", self.window)
            .with("readback_follows_body", true)
            .with("reference", chain::REFERENCE)
            .with("zero_to_nonzero_steps", pass.zero_to_nonzero_steps)
            .with(
                "pass",
                pass.relative_flux_error_max <= 0.15
                    && pass.zero_to_nonzero_steps == 0
                    && pass.relative_step_max.is_some_and(|step| step <= 0.03),
            )
            .with("relative_step_max", pass.relative_step_max)
            .with("relative_flux_error_max", pass.relative_flux_error_max)
            .with(
                "far_field_relative_flux_error_max",
                pass.far_field_error_max,
            )
            .with("frames_without_lit_face_seen", pass.unreferenced_frames)
            .with("samples", pass.samples)
    }
}
/// The D19 gate (UNIVERSUM.md §5.5, L32 (1)): the cached body albedo lies within 1 % of an
/// orthographic first-hit control on every face that has a surface, on the real root meshes.
/// The independent unlit G-buffer measurement follows as a report: it reconstructs the native
/// sample on its actual cube face and separates projected area from material reflectance.
#[cfg(test)]
#[test]
fn root_terrain_photometry() {
    use cp_core::{coords::ChunkKey, face::Face, ids::GridId};
    use cp_stream::MeshBackend;
    use std::io::Write;
    let mut output = std::io::stdout().lock();
    let setup = super::Setup {
        pack: super::Pack::Live,
        ..super::Setup::e4()
    };
    let mode = cp_stream::StreamMode::DETERMINISTIC;
    let mut s = Session::open_render(mode, None, false, setup).unwrap();
    let meter = super::hdr::Photometer::new(&s, 24, 24).unwrap();
    let time = SimTime::ZERO;
    let lum = DVec3::new(0.2126, 0.7152, 0.0722);
    let materials = s.engine.assets.gpu_materials();
    let mut mesher = cp_mesh::Mesher::new();
    for w in &meter.world.worlds {
        let sys = s.scene.system();
        let key = &sys.body(w.id).key;
        let photo = sys.photometry(w.id);
        let fallback = DVec3::from_array(photo.tint) * photo.albedo;
        let grid = GridId::Body(w.id);
        let d19 = meter.world.backend.albedo(grid, fallback);
        // Orthographic first hit: one depth-tested image per face, a pixel per root cell,
        // indexed from the cell centre in metres. Every outward cell face of the eight root
        // meshes is drawn into the face its centre lies on; the outermost one stays.
        let level = w.cube.root_level();
        let unit = f64::from(1u32 << level);
        let offset = f64::from(w.cube.grid_offset);
        let side = 64usize;
        let mut image = vec![(-1f64, DVec3::ZERO, false, 0u8); 6 * side * side];
        let mut hits = 0usize;
        let mut meshes = Vec::new();
        for lod in cp_stream::RootSet::body(level).keys() {
            let padded = w.snapshot.sample_padded(lod);
            let mesh = mesher
                .mesh(&cp_mesh::MeshInput {
                    cells: padded.cells(),
                    authored: padded.authored(),
                    level: lod.level,
                    tables: s.engine.assets.mesh_tables(),
                })
                .unwrap();
            let origin = lod.origin_voxel().as_dvec3() - DVec3::splat(offset);
            let chunk = (lod.pos.to_array().iter()).fold(0u8, |m, p| 2 * m + u8::from(*p == 0));
            for layer in cp_mesh::Layer::ALL {
                for face in Face::ALL {
                    let (u, v) = (face.u_axis(), face.v_axis());
                    for quad in &mesh.quads[mesh.layer(layer).regular(face)] {
                        let mut p = origin + DVec3::from_array(quad.cell().map(f64::from)) * unit;
                        if !face.is_negative() {
                            p[face.axis()] += unit;
                        }
                        let mat = &materials[quad.material().index()];
                        for a in 0..quad.width() {
                            for b in 0..quad.height() {
                                let mut c = p;
                                c[u] += (f64::from(a) + 0.5) * unit;
                                c[v] += (f64::from(b) + 0.5) * unit;
                                if Face::from_dominant_axis(c) != face {
                                    continue;
                                }
                                let pixel = |x: f64| {
                                    let i = ((x + offset) / unit).floor() + (side / 2) as f64;
                                    assert!(i >= 0. && i < side as f64);
                                    i as usize
                                };
                                let rgb = crate::universe::albedo::surface_colour(
                                    DVec3::from_array(mat.average_color.map(f64::from)),
                                    mat.tint_class,
                                    !quad.is_authored()
                                        && mat.variation & cp_render::material::variation::FOLIAGE
                                            != 0,
                                    w.source.canopy_tint(face, c[u], c[v]),
                                );
                                let at = &mut image
                                    [(face.index() * side + pixel(c[v])) * side + pixel(c[u])];
                                let height = c[face.axis()].abs();
                                assert!(height != at.0, "two cell faces at one place");
                                if height > at.0 {
                                    *at = (height, rgb, layer == cp_mesh::Layer::Fluid, chunk);
                                }
                                hits += 1;
                            }
                        }
                    }
                }
            }
            meshes.push((lod, mesh.clone()));
        }
        let mut control = [DVec3::ZERO; 6];
        let mut count = [0usize; 6];
        let mut water = 0;
        let mut chunks = [0u8; 6];
        for (i, (height, rgb, fluid, chunk)) in image.iter().enumerate() {
            if *height >= 0. {
                control[i / (side * side)] += *rgb;
                count[i / (side * side)] += 1;
                chunks[i / (side * side)] |= 1 << chunk;
                water += usize::from(*fluid);
            }
        }
        let columns: usize = count.iter().sum();
        let mut worst = 0f64;
        for face in Face::ALL {
            let k = face.index();
            assert!(count[k] > 0, "{key}: face {k} without a surface");
            control[k] /= count[k] as f64;
            let error = ((d19[k] - control[k]) / control[k]).abs().max_element();
            worst = worst.max(error);
            assert!(
                error < 0.01,
                "{key} face {k}: D19 {:?} against the first hit {:?}",
                d19[k],
                control[k]
            );
            // The surface of a face comes from the four root chunks on its side.
            assert_eq!(chunks[k].count_ones(), 4, "{key} face {k}");
        }
        if key == "cubeplanet:thalassa" {
            // A fluid top and the rock below it both have an outward normal.
            assert!(water > 0 && hits > columns);
        }
        writeln!(
            output,
            "{key} D19 gate: {hits} outward cell faces, {columns} columns, {water} with fluid on top; worst relative deviation from the first hit {worst:.3e}; first-hit luminance {:?}, D19 luminance {:?}",
            control.map(|c| c.dot(lum)),
            d19.map(|c| c.dot(lum)),
        )
        .unwrap();
        // A root chunk prepared again replaces its candidates: give one chunk the mesh of its
        // neighbour, then its own again.
        let (first, second) = (&meshes[0], &meshes[7]);
        let prepare = |lod, mesh| {
            let backend = &meter.world.backend;
            backend.prepare(ChunkKey::new(grid, lod), mesh).unwrap();
            backend.albedo(grid, fallback)
        };
        assert_ne!(prepare(first.0, &second.1), d19, "{key}");
        assert_eq!(prepare(first.0, &first.1), d19, "{key}");
    }
    // The streamed scene measures all eight root chunks of every body at load (§5.5), so every
    // body carries the six means of the reference world before its first frame and after the
    // first settle of a showcase pose, Heimat included: the streamer refines Heimat at once
    // there and builds a root of a body it refines only when it needs that mesh (round 4 found
    // 2 of Heimat's 8 roots after one settle, so its reflected light stayed on the system
    // albedo). The streamer's own `prepare` of a root replaces its candidates with the same.
    {
        let sentinel = DVec3::splat(-1.);
        let switched = |s: &Session, when: &str| {
            for w in &meter.world.worlds {
                let key = &s.scene.system().body(w.id).key;
                assert_eq!(s.scene.roots_contributed(w.id), 8, "{key} {when}");
                let reference = meter.world.backend.albedo(GridId::Body(w.id), sentinel);
                assert_ne!(reference, [sentinel; 6], "{key}");
                assert_eq!(
                    s.scene.body_albedo(w.id, sentinel),
                    reference,
                    "{key} {when}"
                );
            }
        };
        switched(&s, "at load");
        let showcase = s.scene.showcase(0).unwrap();
        s.settle(&showcase).unwrap();
        let heimat = s.scene.system().find("cubeplanet:heimat").unwrap();
        let level = s.scene.system().body(heimat).cube().unwrap().root_level();
        let cut = s.scene.streamer().cut(GridId::Body(heimat));
        let root_leaves = cut.iter().filter(|leaf| leaf.key.level == level).count();
        // The streamer split Heimat's roots here without building every one of them.
        assert!(
            root_leaves < 8,
            "{root_leaves} of Heimat's roots are cut leaves"
        );
        switched(&s, "after the first settle of showcase 0");
        let sys = s.scene.system();
        let id = sys.find("cubeplanet:kiesel").unwrap();
        let body = sys.frames_at(time)[id.index()];
        let far = body.position + DVec3::X * 40. * sys.body(id).reference_radius();
        s.settle(&aimed(far, body.position, 60., time)).unwrap();
        switched(&s, "after a settle 40 radii from Kiesel");
        writeln!(
            output,
            "streamed scene: all {} bodies carry the measured faces at load, after the first settle of showcase 0 (Heimat: {root_leaves} of 8 roots are cut leaves, {} leaves in all) and 40 radii from Kiesel, bit-identical to the reference world",
            meter.world.worlds.len(),
            cut.len()
        )
        .unwrap();
    }
    for key in [
        "cubeplanet:kiesel",
        "cubeplanet:thalassa",
        "cubeplanet:glacia",
    ] {
        let sys = s.scene.system();
        let id = sys.find(key).unwrap();
        let f = sys.frames_at(time);
        let body = f[id.index()];
        let r = sys.body(id).reference_radius();
        let photo = sys.photometry(id);
        let albedo = meter
            .world
            .backend
            .albedo(
                cp_core::ids::GridId::Body(id),
                DVec3::from_array(photo.tint) * photo.albedo,
            )
            .map(|rgb| rgb.dot(lum));
        let sun = (f[sys.root().index()].position - body.position).normalize();
        let view = (sun + sun.any_orthonormal_vector()).normalize();
        let focal = 0.5 * f64::from(SIZE.1) / 30f64.to_radians().tan();
        let local_sun = body.orientation.conjugate() * sun;
        s.scene.isolate(Some(id));
        s.renderer
            .debug_view_mut()
            .select(DebugView::Albedo)
            .unwrap();
        for extent in [128., 64., 32., 20.] {
            let distance = 2. * r * focal / extent;
            let pose = aimed(body.position + view * distance, body.position, 60., time);
            s.settle(&pose).unwrap();
            s.warm(&pose, 8).unwrap();
            s.renderer.request_depth_readback();
            let frame = s.frame(pose.clone()).unwrap();
            let z = s.renderer.take_depth(&s.gpu).unwrap().unwrap();
            let image = s.image().unwrap();
            let jitter = cp_render::voxel::jitter_pixels(frame.render.frame);
            let mut area = [0.; 6];
            let mut material = [0.; 6];
            for (i, d) in z.depth.iter().copied().enumerate().filter(|(_, d)| *d > 0.) {
                let x = i as u32 % SIZE.0;
                let y = i as u32 / SIZE.0;
                let ray = DVec3::new(
                    (f64::from(x) + 0.5 - f64::from(SIZE.0) / 2. - f64::from(jitter[0])) / focal,
                    (f64::from(SIZE.1) / 2. - f64::from(y) - 0.5 + f64::from(jitter[1])) / focal,
                    -1.,
                );
                let point = body.point_to_body(
                    pose.camera.position + pose.camera.orientation * ray * (0.1 / f64::from(d)),
                );
                let face = cp_core::face::Face::from_dominant_axis(point).index();
                let sr = 1. / (focal * focal * ray.length().powi(3));
                let rgb = image.pixel(x, y);
                area[face] += sr;
                material[face] +=
                    sr * DVec3::new(linear(rgb[0]), linear(rgb[1]), linear(rgb[2])).dot(lum);
            }
            let predict = cp_universe::lambert_cube_flux(
                albedo,
                r,
                body.orientation,
                sun,
                view,
                std::f64::consts::PI,
                distance,
            );
            let mut native = 0.;
            let mut geometry = 0.;
            for face in cp_core::face::Face::ALL {
                let k = face.index();
                let cosine = face.normal().as_dvec3().dot(local_sun).max(0.);
                native += material[k] * cosine;
                geometry += area[k] * albedo[k] * cosine;
            }
            assert!(native.is_finite() && native > 0. && geometry.is_finite() && predict > 0.);
            writeln!(output,
                "{key} {extent} px area/D19={:.5}, sampled material/D19={:.5}, unlit reconstruction/D19={:.5}, native face means={:?}, roots={albedo:?}",
                geometry / predict,
                native / geometry,
                native / predict,
                core::array::from_fn::<_, 6, _>(|k| material[k] / area[k])
            ).unwrap();
        }
    }
}

/// A session for one pass of `probe handover`: a fresh GPU context, renderer and scene (so no
/// streaming state, TAA history or frame count of another pass), fixed exposure, only the body
/// `key` drawn. Every pass starts in its own, so no value of the probe depends on the passes
/// that ran before it. Round 4 ran all passes in one session: adding Thalassa's 120° pass
/// moved Glacia's chain values (45° far-field error 3.130 → 2.703 %), and `rim_ghosts` followed
/// whatever the chain passes had left streamed (review of round 4).
fn handover_session(
    key: &str,
    setup: super::Setup,
) -> Result<(Session, cp_core::ids::BodyId), Failure> {
    let mut s = Session::open_render(cp_stream::StreamMode::DETERMINISTIC, None, false, setup)?;
    let body = s
        .scene
        .system()
        .find(key)
        .ok_or_else(|| failure("handover body absent"))?;
    s.scene.set_fixed_exposure(1.);
    s.scene.isolate(Some(body));
    Ok((s, body))
}

/// The Rec. 709 luminance of the six D19 faces of `body`, measured by the scene at load (§5.5).
fn face_luminance(s: &Session, body: cp_core::ids::BodyId) -> Result<[f64; 6], Failure> {
    let unmeasured = DVec3::splat(-1.);
    let albedo = s.scene.body_albedo(body, unmeasured);
    if albedo.contains(&unmeasured) {
        return Err(failure("handover body without measured D19 faces"));
    }
    let luminance = DVec3::new(0.2126, 0.7152, 0.0722);
    Ok(albedo.map(|rgb| rgb.dot(luminance)))
}

pub(super) fn handover(setup: super::Setup) -> Result<Json, Failure> {
    let time = SimTime::ZERO;
    let mut rows = Vec::new();
    let mut approach = Vec::new();
    let mut reported = Vec::new();
    for key in [
        "cubeplanet:kiesel",
        "cubeplanet:thalassa",
        "cubeplanet:glacia",
    ] {
        // I10 traverses both transfers in one continuous history, at U15's zoom rate. U15
        // gates these three passes per body (L32 (9)); Thalassa's crescent at 120°, the only
        // naked-eye crossing of the bands from Heimat, is reported (L32 (3)).
        let mut passes = vec![(45., false), (60., false), (45., true)];
        if key == "cubeplanet:thalassa" {
            passes.push((120., false));
        }
        for (phase_deg, drift) in passes {
            let (mut s, body) = handover_session(key, setup)?;
            let wide = super::hdr::LinearReadback::new(&s, 256, 256)?;
            let face_y = face_luminance(&s, body)?;
            let pass = Recede {
                readback: &wide,
                window: 256,
                from_px: 128.0,
                frames: 699,
                phase_deg,
                drift,
                chain: true,
            };
            let row = pass.chain_row(body, pass.run(&mut s, body, face_y, time)?);
            if phase_deg < 90. {
                approach.push(row);
            } else {
                reported.push(row.with("gated", false));
            }
        }
        let (mut s, body) = handover_session(key, setup)?;
        let readback = super::hdr::LinearReadback::new(&s, 24, 24)?;
        let face_y = face_luminance(&s, body)?;
        let gate = Recede {
            readback: &readback,
            window: 24,
            from_px: 8.0,
            frames: 300,
            phase_deg: 45.,
            drift: false,
            chain: false,
        }
        .run(&mut s, body, face_y, time)?;
        rows.push(
            Json::object()
                .with("body", body.0)
                .with("samples", gate.samples)
                .with("relative_step_max", gate.relative_step_max)
                .with("zero_to_nonzero_steps", gate.zero_to_nonzero_steps)
                .with("relative_flux_error_max", gate.relative_flux_error_max),
        );
    }
    let ghosts = rim_ghosts("cubeplanet:kiesel", time, setup)?;
    Ok(Json::object()
        .with("fixed_exposure", 1.)
        .with("phase_deg", 45.)
        .with("passes_in_fresh_sessions", true)
        .with("bodies", rows)
        .with("i10", approach)
        .with("i10_reported", reported)
        .with("rim_ghosts", ghosts))
}

/// The window of [`rim_ghosts`], centred on the output: wide enough for the body's
/// projected hull at 100 px and its lateral motion.
pub(super) const GHOST_WINDOW: (u32, u32) = (512, 320);

/// The TAA resolve's transmission and the scene depth in [`GHOST_WINDOW`], each read as the
/// bits of an f32 through one RGBA8 pixel.
pub(super) struct ResolveReadback {
    output: cp_render::headless::HeadlessTarget,
    pipeline: cp_render::wgpu::RenderPipeline,
}

impl ResolveReadback {
    pub(super) fn new(s: &Session) -> Result<Self, Failure> {
        use cp_render::wgpu;
        let (w, h) = GHOST_WINDOW;
        let output = cp_render::headless::HeadlessTarget::new(
            &s.gpu,
            2 * w,
            h,
            wgpu::TextureFormat::Rgba8Unorm,
        )
        .map_err(failure)?;
        let shader = format!(
            "@group(0) @binding(0) var resolved: texture_2d<f32>;
@group(0) @binding(1) var depth: texture_depth_2d;
@vertex fn vertex(@builtin(vertex_index) v: u32) -> @builtin(position) vec4<f32> {{
    return vec4<f32>(vec2<f32>(f32((v << 1u) & 2u), f32(v & 2u)) * 2.0 - 1.0, 0.0, 1.0);
}}
@fragment fn fragment(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {{
    let coord = vec2<i32>(i32(p.x) / 2 + {x}, i32(p.y) + {y});
    let odd = (u32(p.x) & 1u) != 0u;
    let value = select(textureLoad(resolved, coord, 0).a, textureLoad(depth, coord, 0), odd);
    return unpack4x8unorm(bitcast<u32>(value));
}}",
            x = (SIZE.0 - w) / 2,
            y = (SIZE.1 - h) / 2
        );
        let module =
            cp_render::shader::create_shader_module(&s.gpu, "E4 TAA resolve readback", &shader)
                .map_err(failure)?;
        let pipeline = cp_render::scope::capture(&s.gpu, "E4 TAA resolve readback", |d| {
            d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("E4 TAA resolve readback"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vertex"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fragment"),
                    targets: &[Some(output.format().into())],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        })
        .map_err(failure)?;
        Ok(Self { output, pipeline })
    }

    /// Per window pixel, rows first: the TAA resolve's transmission and the scene depth.
    fn read(&self, s: &Session) -> Result<Vec<[f32; 2]>, Failure> {
        let (resolved, depth) = s
            .renderer
            .taa_resolve()
            .ok_or_else(|| failure("no TAA resolve"))?;
        self.pack(s, resolved, depth)
    }

    /// Per window pixel, rows first: the transmission T that the composite applies to the sky
    /// layer (after `far_terrain` where it ran) and the depth the sky layer was drawn against.
    pub(super) fn read_displayed(&self, s: &Session) -> Result<Vec<[f32; 2]>, Failure> {
        let (resolved, _, depth, _) = s
            .renderer
            .universe_radiance()
            .ok_or_else(|| failure("no displayed universe radiance"))?;
        self.pack(s, resolved, depth)
    }

    fn pack(
        &self,
        s: &Session,
        resolved: &cp_render::wgpu::TextureView,
        depth: &cp_render::wgpu::TextureView,
    ) -> Result<Vec<[f32; 2]>, Failure> {
        use cp_render::wgpu;
        cp_render::scope::capture(&s.gpu, "E4 TAA resolve readback", |d| {
            let group = d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(resolved),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(depth),
                    },
                ],
            });
            let mut enc = d.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: self.output.view(),
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.draw(0..3, 0..1);
            }
            self.output.encode_readback(&mut enc);
            s.gpu.queue.submit([enc.finish()]);
        })
        .map_err(failure)?;
        let pixels = self.output.read_pixels(&s.gpu).map_err(failure)?;
        Ok(pixels
            .pixels
            .as_chunks::<8>()
            .0
            .iter()
            .map(|p| {
                [
                    f32::from_le_bytes([p[0], p[1], p[2], p[3]]),
                    f32::from_le_bytes([p[4], p[5], p[6], p[7]]),
                ]
            })
            .collect())
    }
}

/// Chessboard distance of every pixel of a `width`-wide grid to the nearest set pixel
/// (`u32::MAX / 2` and more without one): two passes over the eight neighbours.
fn chessboard(mask: &[bool], width: usize) -> Vec<u32> {
    let height = mask.len() / width;
    let mut d: Vec<u32> = mask
        .iter()
        .map(|&m| if m { 0 } else { u32::MAX / 2 })
        .collect();
    for y in 0..height {
        for x in 0..width {
            let i = y * width + x;
            let mut best = d[i];
            if x > 0 {
                best = best.min(d[i - 1] + 1);
            }
            if y > 0 {
                best = best.min(d[i - width] + 1);
                if x > 0 {
                    best = best.min(d[i - width - 1] + 1);
                }
                if x + 1 < width {
                    best = best.min(d[i - width + 1] + 1);
                }
            }
            d[i] = best;
        }
    }
    for y in (0..height).rev() {
        for x in (0..width).rev() {
            let i = y * width + x;
            let mut best = d[i];
            if x + 1 < width {
                best = best.min(d[i + 1] + 1);
            }
            if y + 1 < height {
                best = best.min(d[i + width] + 1);
                if x + 1 < width {
                    best = best.min(d[i + width + 1] + 1);
                }
                if x > 0 {
                    best = best.min(d[i + width - 1] + 1);
                }
            }
            d[i] = best;
        }
    }
    d
}

/// The unjittered projected outline of a body's reference cube in output pixels, convex and
/// in perimeter order; empty when a corner lies behind the eye.
fn projected_hull(
    c: UniverseCamera,
    centre: DVec3,
    rotation: cp_core::math::DQuat,
    r: f64,
) -> Vec<cp_core::math::DVec2> {
    use cp_core::math::DVec2;
    let focal = 0.5 * f64::from(SIZE.1) / cp_core::det::tan(0.5 * c.fov_y);
    let mut points = Vec::with_capacity(8);
    for corner in 0..8 {
        let local = DVec3::new(
            if corner & 1 == 0 { -r } else { r },
            if corner & 2 == 0 { -r } else { r },
            if corner & 4 == 0 { -r } else { r },
        );
        let v = c.orientation.conjugate() * (centre + rotation * local - c.position);
        if v.z >= 0. {
            return Vec::new();
        }
        points.push(DVec2::new(
            0.5 * f64::from(SIZE.0) + focal * v.x / -v.z,
            0.5 * f64::from(SIZE.1) - focal * v.y / -v.z,
        ));
    }
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    let mut hull = Vec::<DVec2>::with_capacity(8);
    for pass in 0..2 {
        let start = hull.len();
        for i in 0..points.len() {
            let p = points[if pass == 0 { i } else { points.len() - 1 - i }];
            while hull.len() >= start + 2
                && (hull[hull.len() - 1] - hull[hull.len() - 2]).perp_dot(p - hull[hull.len() - 1])
                    <= 0.
            {
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
    }
    hull
}

/// L32 (2), (8): Kiesel receding through its rim band with TAA, from 100 px to 10 px of
/// edge-on size at I10's zoom rate, at 45° phase: centred, with I10's lateral drift of
/// 0.3 px per frame, and panned at 3 px per frame (±150 px). Per frame it reads the TAA
/// resolve's transmission T and the scene depth around the body and the body's unjittered
/// projected reference hull (a pixel belongs to the hull when one of 4×4 samples lies inside).
/// In space T < 1 marks terrain in the resolve. Reported per size band, in chessboard pixels:
/// how far resolved terrain without a terrain sample in this frame (TAA ghosts) and this
/// frame's own terrain lie outside the hull, how far the ghosts lie from this frame's terrain
/// (`far_terrain`'s 3×3 search reaches 1), and how far hull pixels lie from it (the rim fill
/// takes a terrain sample within 1). Not gated. Each of the three passes runs in its own fresh
/// session ([`handover_session`]).
fn rim_ghosts(key: &str, time: SimTime, setup: super::Setup) -> Result<Json, Failure> {
    let (w, h) = (GHOST_WINDOW.0 as usize, GHOST_WINDOW.1 as usize);
    let origin = (
        f64::from((SIZE.0 - GHOST_WINDOW.0) / 2),
        f64::from((SIZE.1 - GHOST_WINDOW.1) / 2),
    );
    // Kiesel's 42 root cells across an edge: the rim band is 84 → 42 px.
    let bands = [(84., 100.5), (42., 84.), (20., 42.), (9.9, 20.)];
    let mut passes = Vec::new();
    let mut body_id = None;
    for (label, rate) in [
        ("centred", 0.),
        ("drift 0.3 px/frame", 0.3),
        ("pan 3 px/frame", 3.),
    ] {
        let (mut s, body) = handover_session(key, setup)?;
        body_id = Some(body);
        let s = &mut s;
        let readback = ResolveReadback::new(s)?;
        let sys = s.scene.system();
        let f = sys.frames_at(time);
        let centre = f[body.index()].position;
        let rotation = f[body.index()].orientation;
        let r = sys.body(body).reference_radius();
        let to_sun = (f[sys.root().index()].position - centre).normalize();
        let direction = (to_sun + to_sun.any_orthonormal_vector()).normalize();
        let focal = 0.5 * f64::from(SIZE.1) / (30f64.to_radians()).tan();
        // Per band: ghost beyond the hull, own terrain beyond the hull, ghost from terrain,
        // hull from terrain, hull pixels more than 1 px from terrain, ghost pixels more than
        // 1 px from terrain, frames.
        let mut worst = [[0u32; 7]; 4];
        let mut at = [[0f64; 4]; 4];
        for i in 0..=332u32 {
            let extent = 100. * (1.0 / 8.0f64).powf(f64::from(i) / 299.);
            let distance = focal * 2. * r / extent;
            let mut pose = aimed(centre + direction * distance, centre, 60.0, time);
            let travel = rate * f64::from(i);
            let offset = 150. - ((travel + 150.).rem_euclid(600.) - 300.).abs();
            let right = pose.camera.orientation * DVec3::X;
            let ray = (direction - right * (offset / focal)).normalize();
            pose.camera.position = centre + distance * ray;
            if i == 0 {
                s.settle(&pose)?;
                s.warm(&pose, 32)?;
            }
            s.frame(pose.clone())?;
            let pixels = readback.read(s)?;
            let hull = projected_hull(pose.camera, centre, rotation, r);
            if hull.len() < 3 {
                return Err(failure("rim diagnostics: the hull is behind the eye"));
            }
            let inside = |p: cp_core::math::DVec2| {
                (0..hull.len())
                    .all(|k| (hull[(k + 1) % hull.len()] - hull[k]).perp_dot(p - hull[k]) >= 0.)
                    || (0..hull.len())
                        .all(|k| (hull[(k + 1) % hull.len()] - hull[k]).perp_dot(p - hull[k]) <= 0.)
            };
            let hull_mask: Vec<bool> = (0..w * h)
                .map(|k| {
                    let (x, y) = ((k % w) as f64 + origin.0, (k / w) as f64 + origin.1);
                    (0..16).any(|q| {
                        inside(cp_core::math::DVec2::new(
                            x + (f64::from(q % 4) + 0.5) / 4.,
                            y + (f64::from(q / 4) + 0.5) / 4.,
                        ))
                    })
                })
                .collect();
            let terrain: Vec<bool> = pixels.iter().map(|p| p[1] > 0.).collect();
            let ghost: Vec<bool> = pixels.iter().map(|p| p[1] <= 0. && p[0] < 0.999).collect();
            let from_hull = chessboard(&hull_mask, w);
            let from_terrain = chessboard(&terrain, w);
            // The body, its ghosts and its hull must lie inside the window.
            let edge =
                |k: usize| k.is_multiple_of(w) || k % w == w - 1 || k / w == 0 || k / w == h - 1;
            if (0..w * h).any(|k| edge(k) && (terrain[k] || ghost[k] || hull_mask[k])) {
                return Err(failure("rim diagnostics: the body leaves the window"));
            }
            let Some(band) = bands
                .iter()
                .position(|(lo, hi)| extent >= *lo && extent < *hi)
            else {
                continue;
            };
            let mut frame = [0u32; 7];
            for k in 0..w * h {
                if ghost[k] {
                    frame[0] = frame[0].max(from_hull[k]);
                    frame[2] = frame[2].max(from_terrain[k]);
                    frame[5] += u32::from(from_terrain[k] > 1);
                }
                if terrain[k] {
                    frame[1] = frame[1].max(from_hull[k]);
                }
                if hull_mask[k] {
                    frame[3] = frame[3].max(from_terrain[k]);
                    frame[4] += u32::from(from_terrain[k] > 1);
                }
            }
            frame[6] = 1;
            for m in 0..6 {
                if frame[m] > worst[band][m] {
                    worst[band][m] = frame[m];
                    if m < 4 {
                        at[band][m] = extent;
                    }
                }
            }
            worst[band][6] += 1;
        }
        let rows: Vec<Json> = bands
            .iter()
            .zip(worst.iter().zip(at))
            .map(|((lo, hi), (m, at))| {
                Json::object()
                    .with("from_px", *hi)
                    .with("to_px", *lo)
                    .with("frames", m[6])
                    .with("ghost_beyond_hull_px", m[0])
                    .with("ghost_beyond_hull_at_px", at[0])
                    .with("terrain_beyond_hull_px", m[1])
                    .with("terrain_beyond_hull_at_px", at[1])
                    .with("ghost_from_terrain_px", m[2])
                    .with("ghost_from_terrain_at_px", at[2])
                    .with("hull_from_terrain_px", m[3])
                    .with("hull_from_terrain_at_px", at[3])
                    .with("hull_pixels_beyond_1px_max", m[4])
                    .with("ghost_pixels_beyond_1px_max", m[5])
            })
            .collect();
        passes.push(
            Json::object()
                .with("pass", label)
                .with("lateral_px_per_frame", rate)
                .with("bands", rows),
        );
    }
    let body = body_id.ok_or_else(|| failure("rim diagnostics without a pass"))?;
    Ok(Json::object()
        .with("body", body.0)
        .with("phase_deg", 45.)
        .with(
            "window_px",
            [GHOST_WINDOW.0, GHOST_WINDOW.1].map(Json::from).to_vec(),
        )
        .with("ghost_transmission_below", 0.999)
        .with("passes", passes))
}
fn linear(c: u8) -> f64 {
    let x = f64::from(c) / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}
/// The still sample of a pixel: Rec. 709-weighted display codes over 255 (U16's still check).
fn code_luminance([r, g, b, _]: [u8; 4]) -> f64 {
    (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)) / 255.0
}

fn pan_max(tracks: &[Vec<f64>]) -> Option<f64> {
    // An undefined relative deviation in any complete track invalidates the metric.
    let mut max: Option<f64> = None;
    for track in tracks.iter().filter(|v| v.len() == 64) {
        let relative = metrics::shimmer(track)?.1?;
        max = Some(max.unwrap_or(0.).max(relative));
    }
    max
}
fn stars(l: &[f64], mask: &[bool]) -> Vec<(usize, usize)> {
    let w = SIZE.0 as usize;
    let mut points = Vec::new();
    for y in 4..SIZE.1 as usize - 4 {
        for x in 4..w - 4 {
            let i = y * w + x;
            let peak = l[i];
            if mask[i] || peak < linear(8) {
                continue;
            }
            let mut sky = true;
            let mut background = 0.0;
            for dy in y - 2..=y + 2 {
                for dx in x - 2..=x + 2 {
                    let j = dy * w + dx;
                    sky &= !mask[j] && (j == i || l[j] < peak || (l[j] == peak && j > i));
                    if dy.abs_diff(y) == 2 || dx.abs_diff(x) == 2 {
                        background += l[j];
                    }
                }
            }
            if sky && peak - background / 16.0 > linear(8) {
                points.push((x, y));
            }
        }
    }
    points
}
/// The sub-pixel position in camera `b` of what pixel position (x, y) shows in camera `a`, if the
/// 5 × 5 aperture around the pixel that holds it lies on the sensor.
fn tracked_at(a: UniverseCamera, b: UniverseCamera, x: f64, y: f64) -> Option<(f64, f64)> {
    let cx = f64::from(SIZE.0) * 0.5;
    let cy = f64::from(SIZE.1) * 0.5;
    let f = cy / (a.fov_y * 0.5).tan();
    let dir =
        b.orientation.conjugate() * a.orientation * DVec3::new((x - cx) / f, (cy - y) / f, -1.0);
    let u = cx - f * dir.x / dir.z;
    let v = cy + f * dir.y / dir.z;
    let (px, py) = (u.floor(), v.floor());
    (dir.z < 0.0 && px >= 2.0 && py >= 2.0 && px < 2.0 * cx - 2.0 && py < 2.0 * cy - 2.0)
        .then_some((u, v))
}
type Matches = std::collections::BTreeMap<(usize, usize), (cp_universe::SkyStar, [f64; 2])>;

/// The catalogue entries that project into the matching frame at the eye (at least 2 px inside
/// the sensor), with their positions; L33 (1)'s catalogue stars in the unmasked frame.
fn project_catalogue(
    s: &Session,
    pose: &RouteSample,
    catalogue: &[cp_universe::SkyStar],
) -> Vec<(cp_universe::SkyStar, [f64; 2])> {
    project_window(s, pose, catalogue, 2.)
}

/// The catalogue entries in front of the eye at `pose` that project into [`inset`, W − `inset`) ×
/// [`inset`, H − `inset`), with their positions; a negative inset reaches past the sensor.
fn project_window(
    s: &Session,
    pose: &RouteSample,
    catalogue: &[cp_universe::SkyStar],
    inset: f64,
) -> Vec<(cp_universe::SkyStar, [f64; 2])> {
    let sys = s.scene.system();
    let c = pose
        .camera
        .in_frame(RefFrame::System, sys, &sys.frames_at(pose.time));
    let Some(place) = sys.placement() else {
        return Vec::new();
    };
    let focal = 0.5 * f64::from(SIZE.1) / (c.fov_y * 0.5).tan();
    let mut framed = Vec::new();
    for star in catalogue {
        let pos = place.direction_from_galaxy(star.direction) * star.distance;
        let v = c.orientation.conjugate() * (pos - c.position);
        if v.z >= 0. {
            continue;
        }
        let x = f64::from(SIZE.0) * 0.5 - focal * v.x / v.z;
        let y = f64::from(SIZE.1) * 0.5 + focal * v.y / v.z;
        if (inset..f64::from(SIZE.0) - inset).contains(&x)
            && (inset..f64::from(SIZE.1) - inset).contains(&y)
        {
            framed.push((*star, [x, y]));
        }
    }
    framed
}

/// `splat.wgsl` draws a catalogue star whose centre lies within this many pixels of the sensor.
const SPLAT_REACH_PX: f64 = 17.;

/// Whether `splat.wgsl` draws a star centred at `at` (pixels): not when its centre lies more than
/// 17 px outside the sensor in either axis (`any(centre < -17) || any(centre > viewport.xy + 17)`).
fn within_splat_reach([x, y]: [f64; 2]) -> bool {
    (-SPLAT_REACH_PX..=f64::from(SIZE.0) + SPLAT_REACH_PX).contains(&x)
        && (-SPLAT_REACH_PX..=f64::from(SIZE.1) + SPLAT_REACH_PX).contains(&y)
}

/// The Rec. 709 luminance of an RGB flux.
fn luminance(rgb: [f64; 3]) -> f64 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

/// A catalogue star as a drawn source (L36 (2)), its position still unset: its id, magnitude and
/// the Rec. 709 luminance of its flux (`star_vertex`, before extinction).
fn star_source(star: &cp_universe::SkyStar) -> pan::Source {
    let flux = crate::universe::sky_data::star_vertex(star)
        .flux_rgb
        .map(f64::from);
    pan::Source::point(
        Kind::Star,
        star.id.0,
        Some(star.magnitude),
        [0.; 2],
        luminance(flux),
    )
}

/// L36 (2)'s drawn sources, from the catalogue and the ephemeris with each frame's pose, never from
/// pixels: every catalogue star of V ≤ 6.5 whose centre lies within 17 px of the sensor, whatever
/// its flux; and every body other than the home body and the sun that the sky pass draws (one with
/// a voxel world that the sun does not hide; `light.rs` draws neither point nor hull for the
/// others), above or below the horizon: a planetary point at its projected centre, or, when the
/// bounding box of its projected reference hull spans 2 px or more, that box. A hull with a corner
/// behind the eye is no source. Fluxes are luminances at the eye before extinction in the runtime's
/// units: the stars' `star_vertex`, the bodies' reflected light from their D19 faces
/// (`light::reflected_fluxes`) at the instant.
struct Drawing<'a> {
    sys: &'a cp_universe::SystemDef,
    home: BodyId,
    /// The eye in the home body's frame (m).
    ground: DVec3,
    /// Every catalogue star's position in system axes, with its source.
    stars: Vec<(DVec3, pan::Source)>,
    /// Each body's luminance at the eye, by body index (0 for a body without reflected light).
    bodies: Vec<f64>,
}

impl<'a> Drawing<'a> {
    /// The drawn sources of the eye `ground` (home body frame) of `world`'s system, the bodies'
    /// luminances taken at `time`.
    fn new(
        world: &'a crate::universe::Worlds,
        home: BodyId,
        ground: DVec3,
        time: SimTime,
        catalogue: &[cp_universe::SkyStar],
    ) -> Self {
        let sys: &cp_universe::SystemDef = &world.sys;
        let stars = sys.placement().map_or_else(Vec::new, |place| {
            catalogue
                .iter()
                .map(|star| {
                    (
                        place.direction_from_galaxy(star.direction) * star.distance,
                        star_source(star),
                    )
                })
                .collect()
        });
        let f = sys.frames_at(time);
        let eye = f[home.index()].point_to_parent(ground);
        let mut bodies = vec![0.; sys.ids().len()];
        for (b, rgb) in crate::universe::light::reflected_fluxes(world, &f, eye) {
            bodies[b.index()] = luminance(rgb.to_array());
        }
        Self {
            sys,
            home,
            ground,
            stars,
            bodies,
        }
    }

    /// A body's luminance at the eye.
    fn body_luminance(&self, b: BodyId) -> f64 {
        self.bodies[b.index()]
    }

    /// The drawn sources of the frame of `camera` (any frame) at `time`.
    fn field(&self, time: SimTime, camera: UniverseCamera) -> pan::Field {
        let sys = self.sys;
        let f = sys.frames_at(time);
        let c = camera.in_frame(RefFrame::System, sys, &f);
        let (w, h) = (f64::from(SIZE.0), f64::from(SIZE.1));
        let focal = 0.5 * h / (c.fov_y * 0.5).tan();
        let project = |p: DVec3| {
            let v = c.orientation.conjugate() * (p - c.position);
            (v.z < 0.).then(|| [0.5 * w - focal * v.x / v.z, 0.5 * h + focal * v.y / v.z])
        };
        let mut sources: Vec<pan::Source> = self
            .stars
            .iter()
            .filter_map(|(position, star)| {
                project(*position)
                    .filter(|at| within_splat_reach(*at))
                    .map(|at| pan::Source {
                        min: at,
                        max: at,
                        ..*star
                    })
            })
            .collect();
        // L36 (2) has no horizon condition (review of round 4, A2): a body below the horizon is a
        // source too; the terrain in front of it falls under T.
        let eye = f[self.home.index()].point_to_parent(self.ground);
        for b in sys.ids() {
            let body = sys.body(b);
            let frame = f[b.index()];
            if b == self.home
                || b == sys.root()
                || body.cube().is_none()
                || super::super::represent::behind_sun(sys, &f, eye, b)
            {
                continue;
            }
            let r = body.reference_radius();
            let corners: Option<Vec<[f64; 2]>> = (0..8u32)
                .map(|k| {
                    let side = |bit: u32| if k & bit == 0 { -r } else { r };
                    project(frame.point_to_parent(DVec3::new(side(1), side(2), side(4))))
                })
                .collect();
            let Some(corners) = corners else {
                continue;
            };
            let bound = |pick: fn(f64, f64) -> f64, axis: usize| {
                corners
                    .iter()
                    .map(|p| p[axis])
                    .reduce(pick)
                    .unwrap_or(f64::NAN)
            };
            let (min, max) = (
                [bound(f64::min, 0), bound(f64::min, 1)],
                [bound(f64::max, 0), bound(f64::max, 1)],
            );
            // All corners lie in front of the eye, and so does the centre.
            if let Some(centre) = project(frame.position) {
                sources.push(pan::Source::body(
                    u64::from(b.0),
                    (min, max),
                    centre,
                    self.bodies[b.index()],
                ));
            }
        }
        pan::Field::new(sources)
    }

    /// The planetary points and bodies of `field` (L36 (2)), with their keys and boxes.
    fn bodies_json(&self, field: &pan::Field) -> Json {
        Json::Array(
            field
                .sources()
                .iter()
                .filter(|s| s.kind != Kind::Star)
                .map(|s| {
                    let key = self
                        .sys
                        .ids()
                        .find(|b| u64::from(b.0) == s.id)
                        .map(|b| self.sys.body(b).key.as_str());
                    Json::object()
                        .with("kind", s.kind.key())
                        .with("body", s.id)
                        .with("key", key)
                        .with("min_px", s.min.map(Json::from).to_vec())
                        .with("max_px", s.max.map(Json::from).to_vec())
                        .with("luminance", s.luminance)
                })
                .collect(),
        )
    }
}

/// Match distinct image peaks to independently projected catalogue entries at the eye.
fn catalogue_matches(
    s: &Session,
    pose: &RouteSample,
    catalogue: &[cp_universe::SkyStar],
    peaks: &[(usize, usize)],
) -> Matches {
    let detected: std::collections::BTreeSet<_> = peaks.iter().copied().collect();
    let mut matched = Matches::new();
    for (star, [x, y]) in project_catalogue(s, pose, catalogue) {
        let (ix, iy) = (x.floor() as usize, y.floor() as usize);
        let mut nearest = None;
        for py in iy - 1..=iy + 1 {
            for px in ix - 1..=ix + 1 {
                let d = (px as f64 + 0.5 - x).hypot(py as f64 + 0.5 - y);
                if d <= 0.75
                    && detected.contains(&(px, py))
                    && nearest.is_none_or(|(best, _)| d < best)
                {
                    nearest = Some((d, (px, py)));
                }
            }
        }
        if let Some((_, p)) = nearest {
            matched.entry(p).or_insert((star, [x, y]));
        }
    }
    matched
}

/// Disjoint 5x5 apertures including the full 16-pixel glare footprint and pan margin.
/// Every confirmed star is measured, including blended sources in neighbouring groups.
fn separated_fields(
    s: &Session,
    points: &[(usize, usize)],
    matches: &Matches,
) -> Result<Vec<(cp_render::sky::SkyRenderer, Vec<usize>)>, Failure> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, &(x, y)) in points.iter().enumerate() {
        let free = groups.iter_mut().find(|group| {
            group
                .iter()
                .all(|&j| x.abs_diff(points[j].0).max(y.abs_diff(points[j].1)) > 40)
        });
        if let Some(group) = free {
            group.push(i)
        } else {
            groups.push(vec![i])
        }
    }
    groups
        .into_iter()
        .map(|group| {
            let mut sky = cp_render::sky::SkyRenderer::new(&s.gpu).map_err(failure)?;
            let sources: Vec<_> = group
                .iter()
                .map(|&i| crate::universe::sky_data::star_vertex(&matches[&points[i]].0))
                .collect();
            sky.set_stars(&s.gpu, &sources).map_err(failure)?;
            Ok((sky, group))
        })
        .collect()
}
/// The sine of −20°. The sun stands below −20° when the sine of its altitude is smaller; the
/// zenith sample and U16's night (§8.3, L33 (1)) share this test.
fn twenty_below_sine() -> f64 {
    cp_core::det::sin((-20_f64).to_radians())
}

/// The `night` route's observer. The night searches read nothing else, so they stay pure
/// functions of the tick (L33 (1)).
#[derive(Clone, Copy)]
struct Site<'a> {
    sys: &'a cp_universe::SystemDef,
    home: BodyId,
    moon: BodyId,
    /// The eye in the home body's frame (m).
    ground: DVec3,
}

impl<'a> Site<'a> {
    fn of(route: &'a crate::universe::Route) -> Self {
        Self {
            sys: &route.sys,
            home: route.home,
            moon: route.moon,
            ground: route.ground,
        }
    }

    /// Sine of the sun centre's altitude at the eye.
    fn solar_sine(&self, tick: u64) -> f64 {
        let sys = self.sys;
        let up = sys.gravity(self.home).up(self.ground);
        let t = SimTime::at(Tick(tick));
        let h = sys.body_frame_at(self.home, t);
        let sun = sys.body_frame_at(sys.root(), t).position;
        (h.point_to_body(sun) - self.ground).normalize().dot(up)
    }

    /// The eye and the local vertical in system axes.
    fn eye(&self, f: &[BodyFrame]) -> (DVec3, DVec3) {
        let home = f[self.home.index()];
        (
            home.point_to_parent(self.ground),
            home.direction_to_parent(self.sys.gravity(self.home).up(self.ground)),
        )
    }

    /// Sine of the altitude of Kiesel's centre, the test of the `night` route's start (§8.3).
    fn kiesel_sine(&self, tick: u64) -> f64 {
        let f = self.sys.frames_at(SimTime::at(Tick(tick)));
        let (eye, up) = self.eye(&f);
        up.dot((f[self.moon.index()].position - eye).normalize())
    }

    /// Each reflecting body's horizontal illuminance at the eye from the system file's photometry
    /// (`sky_objects`), in the runtime's SUN_TOP = 4 units; zero below the horizon.
    fn reflectors(&self, tick: u64) -> Vec<(BodyId, f64)> {
        let sys = self.sys;
        let f = sys.frames_at(SimTime::at(Tick(tick)));
        let (eye, up) = self.eye(&f);
        sys.sky_objects(&f, eye, None)
            .iter()
            .filter(|o| o.body != sys.root() && o.body != self.home)
            .map(|o| {
                (
                    o.body,
                    o.flux
                        * (4. / cp_universe::SOLAR_CONSTANT)
                        * o.sun_visible
                        * up.dot(o.direction).max(0.),
                )
            })
            .collect()
    }

    /// The horizontal illuminance from all reflecting bodies, which L33 (1) minimises.
    fn reflector(&self, tick: u64) -> f64 {
        self.reflectors(tick).iter().map(|(_, e)| e).sum()
    }

    /// L33 (1)'s report of one tick: each reflecting body above the horizon with its altitude and
    /// its contribution to `reflector`.
    fn above(&self, tick: u64) -> Json {
        let f = self.sys.frames_at(SimTime::at(Tick(tick)));
        let (eye, up) = self.eye(&f);
        Json::Array(
            self.reflectors(tick)
                .into_iter()
                .filter_map(|(body, e)| {
                    let sine = up.dot((f[body.index()].position - eye).normalize());
                    (sine > 0.).then(|| {
                        Json::object()
                            .with("body", body.0)
                            .with("key", self.sys.body(body).key.as_str())
                            .with("altitude_deg", det::asin(sine).to_degrees())
                            .with("illuminance", e)
                    })
                })
                .collect(),
        )
    }
}

/// The search model's exposure from the reflector light (§6.5 for the eye on the ground with the
/// sun below −20° and Kiesel down): the night gain 4.5 (`1 + DUSK_EXPOSURE_RISE`), the night floor
/// 6e-9 and the moonless sky term 0.25 · 3 · 6e-9; L33 (1)'s target P next to the runtime's.
fn search_exposure(reflector: f64) -> f64 {
    4.5 * det::powf(3. / (reflector + 6e-9 + 0.75 * 6e-9), 0.7).clamp(1., 1e6)
}

/// The E_eff that §6.5's night formula, P = 4.5 · (3 / E_eff)^0.7, gives for a runtime P.
fn night_e_eff(p: f64) -> f64 {
    3. / det::powf(p / 4.5, 1. / 0.7)
}

/// Sample the dark side of the first -20° crossing to one simulation tick at which
/// every body in `down` is below the horizon (§8.3's night needs only Kiesel down).
fn twilight_zenith(site: &Site, down: &[BodyId]) -> Result<(RouteSample, f64), Failure> {
    let sys = site.sys;
    let local_up = sys.gravity(site.home).up(site.ground);
    let sine = |tick| site.solar_sine(tick);
    let target = twenty_below_sine();
    let mut last = sine(0);
    for hi in (600..=172800 * 60).step_by(600) {
        let next = sine(hi);
        if (last < target) != (next < target) {
            let (mut lo, mut end) = (hi - 600, hi);
            while end - lo > 1 {
                let mid = (lo + end) / 2;
                if (sine(mid) < target) == (last < target) {
                    lo = mid
                } else {
                    end = mid
                }
            }
            let tick = if last < target { lo } else { end };
            let time = SimTime::at(Tick(tick));
            let f = sys.frames_at(time);
            let home = f[site.home.index()];
            let eye = home.point_to_parent(site.ground);
            let up = home.direction_to_parent(local_up);
            if down
                .iter()
                .all(|b| (f[b.index()].position - eye).dot(up) < 0.0)
            {
                return Ok((
                    aimed(eye, eye + up, 60., time),
                    sine(tick).asin().to_degrees(),
                ));
            }
        }
        last = next;
    }
    Err(failure(
        "no moonless astronomical-twilight crossing in the search interval",
    ))
}

/// Linear zenith radiance before pre-exposure, or None if terrain covers the aperture.
fn zenith_radiance(
    s: &mut Session,
    meter: &mut super::hdr::Photometer,
    zenith: &RouteSample,
) -> Result<Option<f64>, Failure> {
    s.settle(zenith)?;
    s.warm(zenith, 32)?;
    s.renderer.request_depth_readback();
    let frame = s.frame(zenith.clone())?;
    let depth = s
        .renderer
        .take_depth(&s.gpu)
        .map_err(failure)?
        .ok_or_else(|| failure("missing zenith depth"))?;
    let aperture_clear = (SIZE.1 / 2 - 2..SIZE.1 / 2 + 2)
        .all(|y| (SIZE.0 / 2 - 2..SIZE.0 / 2 + 2).all(|x| depth.at(x, y) == 0.0));
    if !aperture_clear {
        return Ok(None);
    }
    // Amplify before binary16 storage, then undo the fixed gain in the readback.
    let mut l: Vec<_> = meter
        .read(s, zenith, &frame, super::hdr::Receiver::All, 65536.)?
        .iter()
        .map(|p| p[0] + p[1])
        .collect();
    l.sort_by(f64::total_cmp);
    Ok(Some(0.5 * (l[7] + l[8])))
}

/// Ticks per coarse step of the night's run ends: ten seconds, in which the sun and Kiesel move by
/// about half a degree, so neither the −20° test nor Kiesel's horizon test changes twice within
/// one step (`u16_night_route_crossings_and_dark_instant` checks every tick of the route's
/// night). The least reflector illuminance is searched over every eligible tick (`first_least`).
const NIGHT_STEP: u64 = 600;
/// L33 (1)'s margin (A): a tick is eligible when the sun stays below −20° and Kiesel below the
/// horizon from that tick through the following 600 ticks, the span of the measured frames.
const DARK_MARGIN: u64 = 600;
/// How far the night searches look past the night start: one year of Heimat (172,800 s).
const NIGHT_SPAN: u64 = 172_800 * 60;

/// The night that contains the `night` route's start, and its dark instant (L33 (1)).
#[derive(Clone, Debug, PartialEq)]
struct DarkInstant {
    /// The first and the last tick of the run of ticks with the sun below −20° that contains the
    /// start: the evening and the morning −20° crossings, each on its dark side.
    evening: u64,
    morning: u64,
    /// The night: the longest contiguous run of ticks around the start with the sun below −20°
    /// and Kiesel below the horizon.
    first: u64,
    last: u64,
    /// The last eligible tick, `last - margin`; the eligible ticks are `first..=last_eligible`.
    last_eligible: u64,
    /// The first eligible tick with the least reflector illuminance, and that illuminance.
    tick: u64,
    value: f64,
    /// Diagnostic: the first tick after the morning crossing with the sun's centre at or above
    /// the horizon (the end of the search window that L33 replaced).
    sunrise: Option<u64>,
}

/// L33 (1)'s search: the night of `start` with its crossings, then the first eligible tick with
/// the least `reflector` illuminance (never negative). The run ends coarse to fine, every `step`
/// ticks and then bisection where a run ends (as `twilight_zenith` does); the illuminance at every
/// eligible tick. `margin` is L33's 600 ticks (A).
fn dark_instant(
    start: u64,
    margin: u64,
    step: u64,
    solar: impl Fn(u64) -> f64,
    kiesel_down: impl Fn(u64) -> bool,
    reflector: impl Fn(u64) -> f64,
) -> Result<DarkInstant, Failure> {
    let limit = twenty_below_sine();
    let below = |t| solar(t) < limit;
    let dark = |t| below(t) && kiesel_down(t);
    if !dark(start) {
        return Err(failure(
            "the night route starts outside a night (sun below -20 degrees, Kiesel down)",
        ));
    }
    let end = start + NIGHT_SPAN;
    let evening = run_end(start, 0, step, below);
    if evening == 0 {
        return Err(failure(
            "no evening -20 degree crossing before the night start",
        ));
    }
    let morning = run_end(start, end, step, below);
    if morning == end {
        return Err(failure(
            "no morning -20 degree crossing after the night start",
        ));
    }
    let first = run_end(start, evening, step, dark);
    let last = run_end(start, morning, step, dark);
    let last_eligible = last
        .checked_sub(margin)
        .filter(|&t| t >= first)
        .ok_or_else(|| failure("no eligible tick in the night (L33 (1)): U16 is not measurable"))?;
    let (tick, value) = first_least(first, last_eligible, reflector);
    let day = run_end(morning, end, step, |t| solar(t) < 0.);
    Ok(DarkInstant {
        evening,
        morning,
        first,
        last,
        last_eligible,
        tick,
        value,
        sunrise: (day < end).then_some(day + 1),
    })
}

/// The last tick of the run of `inside` that contains `from` (where `inside` holds), searched
/// towards `limit` every `step` ticks and bisected in the step where the run ends; `limit` if the
/// run reaches it. `inside` must not change twice within `step` ticks.
fn run_end(from: u64, limit: u64, step: u64, inside: impl Fn(u64) -> bool) -> u64 {
    let mut last = from;
    while last != limit {
        let next = if limit > last {
            last.saturating_add(step).min(limit)
        } else {
            last.saturating_sub(step).max(limit)
        };
        if inside(next) {
            last = next;
            continue;
        }
        let mut out = next;
        while last.abs_diff(out) > 1 {
            let mid = last.min(out) + last.abs_diff(out) / 2;
            if inside(mid) { last = mid } else { out = mid }
        }
        return last;
    }
    last
}

/// The first tick of `lo..=hi` with the least `value`, which is never negative. Every tick is
/// evaluated, so the result needs no assumption about the shape of `value`: a coarse search
/// misses a dip narrower than its step (round 3 review, M4). The route's night takes about half a
/// second in the dev profile.
fn first_least(lo: u64, hi: u64, value: impl Fn(u64) -> f64) -> (u64, f64) {
    let mut best = (lo, value(lo));
    for t in lo + 1..=hi {
        // Zero is the global lower bound; a later tick cannot be chosen over it.
        if best.1 == 0. {
            break;
        }
        let v = value(t);
        if v < best.1 {
            best = (t, v);
        }
    }
    best
}

/// The camera of a pose in system axes.
fn system_camera(s: &Session, p: &RouteSample) -> UniverseCamera {
    p.camera.in_frame(
        RefFrame::System,
        s.scene.system(),
        &s.scene.system().frames_at(p.time),
    )
}

/// The readbacks of a measured frame: the shot, the composite input, T and the depth mask.
struct Readers {
    linear: super::hdr::LinearReadback,
    transmission: super::star_detection::Transmission,
}

impl Readers {
    fn new(s: &Session) -> Result<Self, Failure> {
        Ok(Self {
            linear: super::hdr::LinearReadback::new(s, SIZE.0, SIZE.1)?,
            transmission: super::star_detection::Transmission::new(s)?,
        })
    }

    /// Renders `pose` and reads the frame back.
    fn frame(
        &self,
        s: &mut Session,
        pose: RouteSample,
        layers: Option<&mut Vec<[f64; 2]>>,
    ) -> Result<(UniverseFrameReport, Readout), Failure> {
        // The focal length of `tracked_at`, for the field factor of the tracked positions:
        // computed from the camera's vertical field, it equals the sky pass's `viewport.z`
        // (`0.5 · height · projection.y_axis.y`, an f32) to f32 rounding (L36 (3)).
        let focal = f64::from(SIZE.1) * 0.5 / (pose.camera.fov_y * 0.5).tan();
        s.renderer.request_depth_readback();
        let frame = s.frame(pose)?;
        let depth = s
            .renderer
            .take_depth(&s.gpu)
            .map_err(failure)?
            .ok_or_else(|| failure("missing pan depth"))?;
        let image = s.image()?;
        let hdr = self.linear.composite(s)?;
        let alpha = self.transmission.read(s)?;
        let exposure = s
            .renderer
            .universe_radiance()
            .ok_or_else(|| failure("missing pan exposure"))?
            .3;
        let combined = hdr.iter().map(|p| p[0] + p[1]).collect();
        if let Some(layers) = layers {
            *layers = hdr;
        }
        Ok((
            frame,
            Readout {
                width: SIZE.0 as usize,
                height: SIZE.1 as usize,
                shot: metrics::luminance(&image),
                image,
                hdr: combined,
                exposure: f64::from(exposure),
                t: alpha
                    .pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|p| f64::from(f32::from_le_bytes(*p)))
                    .collect(),
                depth: depth.depth.iter().map(|d| *d > 0.0).collect(),
                focal,
            },
        ))
    }
}

/// One instant of U16 under measurement: its tick t, the readers, the catalogue matches, the still
/// camera, its focal length in pixels (the field factor's f, L36 (3)) and the least and largest
/// tick of a measured frame.
struct Instant<'a> {
    meter: &'a super::hdr::Photometer,
    readers: Readers,
    matches: Matches,
    original: UniverseCamera,
    focal: f64,
    tick: u64,
    span: (u64, u64),
}

impl Instant<'_> {
    /// L33 (1): the probe fails if a measured frame lies outside [t, t + 600].
    fn within(&mut self, pose: &RouteSample) -> Result<(), Failure> {
        let (t, tick) = (self.tick, pose.time.tick.0);
        if tick < t || tick as f64 + pose.time.frac > (t + DARK_MARGIN) as f64 {
            return Err(failure(format!(
                "U16 frame at tick {tick} outside [{t}, {}] (L33 (1))",
                t + DARK_MARGIN
            )));
        }
        self.span = (self.span.0.min(tick), self.span.1.max(tick));
        Ok(())
    }

    /// The pan of the stars at `points` (keys of `matches`): `PAN_FRAMES` frames of `pose(k)`, each
    /// star tracked from its catalogue position in the still camera, with its isolated splat field
    /// rendered in separated groups. Also returns each frame's pre-exposure.
    fn pan(
        &mut self,
        s: &mut Session,
        points: &[(usize, usize)],
        mut trace: Option<held::Trace>,
        pose: impl Fn(usize) -> RouteSample,
    ) -> Result<(Vec<Track>, Vec<f64>), Failure> {
        let mut fields = separated_fields(s, points, &self.matches)?;
        let mut tracks = vec![Track::default(); points.len()];
        let mut exposures = Vec::with_capacity(PAN_FRAMES);
        for k in 0..PAN_FRAMES {
            let pose = pose(k);
            self.within(&pose)?;
            let c = system_camera(s, &pose);
            let mut layers = Vec::new();
            let (frame, readout) =
                self.readers
                    .frame(s, pose.clone(), trace.is_some().then_some(&mut layers))?;
            // The report states one focal length per instant, which the evaluator pins (L36 (11)).
            if readout.focal != self.focal {
                return Err(failure(format!(
                    "U16 pan frame with focal length {} px, the instant's is {} px (L36 (3))",
                    readout.focal, self.focal
                )));
            }
            exposures.push(readout.exposure);
            // Only CP_U16_LAYER_DIR requests this replay. Reuse the submitted
            // sky bindings before drawing the separated fields on the same
            // scratch target. No extra simulation or temporal resolve.
            let panorama = trace.as_mut().and_then(|trace| {
                trace.capture(|| self.readers.linear.panorama_field(s, self.meter))
            });
            for (sky, group) in &mut fields {
                let isolated: Vec<f64> = self
                    .readers
                    .linear
                    .star_field(s, self.meter, &pose, &frame, sky)?
                    .into_iter()
                    .map(|p| p[1])
                    .collect();
                for &j in group.iter() {
                    let [x, y] = self.matches[&points[j]].1;
                    if let Some(at) = tracked_at(self.original, c, x, y) {
                        tracks[j].sample(&readout, at, Some(isolated.as_slice()));
                        if let Some(trace) = &mut trace {
                            let star = self.matches[&points[j]].0.id.0;
                            let samples = held::Layers {
                                scene_sky: &layers,
                                panorama: panorama.as_deref(),
                                isolated: &isolated,
                            };
                            trace.record(k, j, star, samples, &readout, &tracks[j]);
                        }
                    }
                }
            }
        }
        if let Some(trace) = trace {
            trace.save();
        }
        Ok((tracks, exposures))
    }
}

/// One instant of U16 (L33 (1)–(3), (5)): the catalogue stars in the unmasked frame, the candidates
/// and the confirmed stars; their still frames; the pan of every confirmed star with L33 (2)'s
/// classes, L36 (2)'s crowding from the drawn sources of every pan frame and L36 (3)'s field
/// factor; and O-U16-T's repeat with the clock held at the instant's tick t of L36 (4)'s five worst
/// uncrowded class (a) tracks and of L33 (5)'s five. Every measured frame lies in [t, t + 600].
fn star_tracks(
    s: &mut Session,
    route: &crate::universe::Route,
    catalogue: &[cp_universe::SkyStar],
    meter: &super::hdr::Photometer,
) -> Result<Json, Failure> {
    let initial = route.sample(0.0);
    // The focal length of `Readers::frame`, computed from the camera's vertical field; it equals
    // the sky pass's `viewport.z` to f32 rounding (L36 (3)).
    let focal = f64::from(SIZE.1) * 0.5 / (initial.camera.fov_y * 0.5).tan();
    s.settle(&initial)?;
    s.warm(&initial, 32)?;
    let mask = depth_mask(s, &initial)?;
    let first = metrics::luminance(&s.image()?);
    let framed = project_catalogue(s, &initial, catalogue).len();
    let matches = catalogue_matches(s, &initial, catalogue, &stars(&first, &mask));
    let points: Vec<_> = matches.keys().copied().collect();
    let night_candidates = points.len();
    let frame = s.frame(initial.clone())?;
    let night_exposure = s
        .renderer
        .universe_radiance()
        .ok_or_else(|| failure("missing night exposure"))?
        .3;
    let points = super::star_detection::confirmed(s, &meter.world, &initial, &frame, &points)?;
    s.warm(&initial, 32)?;
    let mut at = Instant {
        meter,
        readers: Readers::new(s)?,
        matches,
        original: system_camera(s, &initial),
        focal,
        tick: initial.time.tick.0,
        span: (u64::MAX, 0),
    };
    // L33 (3): the still frames, each confirmed star's peak pixel in display codes.
    let mut still = vec![Vec::new(); points.len()];
    let mut clipped = vec![false; points.len()];
    for _ in 0..32 {
        at.within(&initial)?;
        s.frame(initial.clone())?;
        let im = s.image()?;
        for ((samples, clip), &(x, y)) in still.iter_mut().zip(&mut clipped).zip(&points) {
            let p = im.pixel(x as u32, y as u32);
            samples.push(code_luminance(p));
            *clip |= p[..3].contains(&255);
        }
    }
    let (mut tracks, exposures) = at.pan(s, &points, None, |k| route.sample(k as f64 / 60.0))?;
    // L36 (2): every complete track against the drawn sources of each of its 64 pan frames, from
    // the catalogue and the ephemeris with the frame's pose, never from the scatter.
    let drawing = Drawing::new(
        &meter.world,
        route.home,
        route.ground,
        initial.time,
        catalogue,
    );
    let fields: Vec<pan::Field> = (0..PAN_FRAMES)
        .map(|k| {
            let pose = route.sample(k as f64 / 60.0);
            drawing.field(pose.time, pose.camera)
        })
        .collect();
    for (j, track) in tracks.iter_mut().enumerate() {
        if track.complete() {
            let own = star_source(&at.matches[&points[j]].0);
            track.test_crowding(&fields, (Kind::Star, own.id), own.luminance);
        }
    }
    // O-U16-T (L36 (4), L33 (5)): the pan again with the clock held at t, of L36's five worst
    // uncrowded class (a) tracks by flux-normalised composite input and of L33's five by the
    // undivided input, which stay reported.
    let occluded = pan::members(&tracks, Class::Occluded);
    let mut repeated = pan::worst_uncrowded_occluded(&occluded);
    let trace = held::Trace::new(at.tick, repeated.len());
    for j in pan::worst_occluded(&occluded) {
        if !repeated.contains(&j) {
            repeated.push(j);
        }
    }
    let mut held = Vec::new();
    if !repeated.is_empty() {
        s.warm(&initial, 32)?;
        let subset: Vec<_> = repeated.iter().map(|&j| points[j]).collect();
        let (repeats, _) = at.pan(s, &subset, trace, |k| RouteSample {
            time: initial.time,
            ..route.sample(k as f64 / 60.0)
        })?;
        held = repeated.into_iter().zip(repeats).collect();
    }
    let id = |j: usize| {
        let (star, [x, y]) = at.matches[&points[j]];
        Json::object()
            .with("star_id", star.id.0)
            .with("magnitude", star.magnitude)
            .with("start_x_px", x)
            .with("start_y_px", y)
    };
    let complete = || tracks.iter().enumerate().filter(|(_, t)| t.complete());
    let worst_isolated = complete()
        .filter_map(|(i, t)| Some((i, pan::relative(&t.isolated)?)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, scatter)| {
            let t = &tracks[i];
            let (low, high) = t.t_range().unzip();
            id(i)
                .with("relative_std", scatter)
                .with("min_pixel_t", low)
                .with("max_pixel_t", high)
                .with(
                    "invertible_frames",
                    t.t_undone.iter().filter(|v| v.is_some()).count(),
                )
                .with("without_t_relative_std", t.t_undone_scatter())
        });
    let worst_track = complete()
        .filter_map(|(i, t)| Some((i, pan::relative(&t.ring9)?)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, scatter)| {
            let t = &tracks[i];
            id(i)
                .with("shot_relative_std", scatter)
                .with("full_hdr_relative_std", pan::relative(&t.hdr9))
                .with("isolated_relative_std", pan::relative(&t.isolated))
                .with("shot_min", t.ring9.iter().copied().min_by(f64::total_cmp))
                .with("shot_max", t.ring9.iter().copied().max_by(f64::total_cmp))
        });
    let series =
        |f: fn(&Track) -> &Vec<f64>| tracks.iter().map(|t| f(t).clone()).collect::<Vec<_>>();
    Ok(Json::object()
        .with("tick", initial.time.tick.0)
        .with("night_detections", points.len())
        .with("night_pre_exposure", night_exposure)
        .with("night_e_eff", night_e_eff(f64::from(night_exposure)))
        .with("night_candidate_peaks", night_candidates)
        .with("catalogue_stars_in_frame", framed)
        .with("catalogue_on_off_min_display_codes", 8)
        .with("catalogue_magnitude_limit", 6.5)
        .with("matching_radius_px", 0.75)
        .with("first_frame_tick", at.span.0)
        .with("last_frame_tick", at.span.1)
        .with("pan_first_pre_exposure", exposures.first().copied())
        .with("pan_last_pre_exposure", exposures.last().copied())
        .with(
            "pan_display_relative_std_max",
            pan_max(&series(|t| &t.ring9)),
        )
        .with(
            "pan_display_raw_relative_std_max",
            pan_max(&series(|t| &t.raw)),
        )
        .with("pan_worst_track", worst_track.unwrap_or(Json::Null))
        .with("isolated_worst_track", worst_isolated.unwrap_or(Json::Null))
        .with(
            "pan_background",
            "median of on-sensor pixels in the 9x9 minus 5x5 annulus",
        )
        .with(
            "still_std_max",
            still
                .iter()
                .filter_map(|v| metrics::shimmer(v).map(|j| j.0))
                .max_by(f64::total_cmp),
        )
        .with(
            "still_clipped_centres",
            clipped.iter().filter(|c| **c).count(),
        )
        .with(
            "pan_relative_std_max",
            complete()
                .filter_map(|(_, t)| pan::relative(&t.isolated))
                .max_by(f64::total_cmp),
        )
        .with("pan_tracks", complete().count())
        .with(
            "pan_ring",
            "25 x the median of the on-sensor square ring at Chebyshev distances 17-20 px (L33 (2))",
        )
        // L36 (2), (3) and (11): the reach of the crowding test, the span from which a body is a
        // box, and the field factor's focal length and centre, which the evaluator pins.
        .with("crowding_reach_px", pan::CROWDING_PX)
        .with("body_span_px", pan::BODY_SPAN_PX)
        .with("focal_length_px", focal)
        .with("image_size_px", [SIZE.0, SIZE.1].map(Json::from).to_vec())
        .with(
            "field_factor_centre_px",
            [f64::from(SIZE.0) * 0.5, f64::from(SIZE.1) * 0.5]
                .map(Json::from)
                .to_vec(),
        )
        .with("classes", pan::classes_report(&tracks, &id))
        .with("o_u16_t", pan::o_u16_t_report(&occluded, &held, &id))
        .with(
            "drawn_stars_in_reach",
            fields[0]
                .sources()
                .iter()
                .filter(|s| s.kind == Kind::Star)
                .count(),
        )
        .with("bodies_in_view", drawing.bodies_json(&fields[0])))
}

/// The planetary points of one instant (L33 (4)): every body under 2 px above the horizon and not
/// behind the sun, with its on/off contrast (both steps and the larger, L36 (6)), its still over
/// the 5 × 5 aperture around the image centre, and its pan about the camera's vertical axis at
/// 0.3 px per frame with the clock held, measured with the stars' ring, classes and field factor,
/// with its isolated signal (its own point alone, `LinearReadback::point_field`), and tested for
/// crowding in that aimed pan (L36 (2), (3)).
fn point_tracks(
    s: &mut Session,
    meter: &super::hdr::Photometer,
    route: &crate::universe::Route,
    catalogue: &[cp_universe::SkyStar],
    point_time: SimTime,
) -> Result<Vec<Json>, Failure> {
    // The planetary points belong to the route's own night (§9 U16: "points the same").
    let sys = s.scene.system();

    let f = sys.frames_at(point_time);
    let home = f[route.home.index()];
    let eye = home.point_to_parent(route.ground);
    let up = home.direction_to_parent(sys.gravity(route.home).up(route.ground));
    let bodies: Vec<_> = sys
        .ids()
        .filter(|&b| {
            let d = f[b.index()].position - eye;
            sys.body(b).cube().is_some()
                && b != route.home
                && d.dot(up) > 0.
                && super::super::represent::pixels(
                    sys.body(b).reference_radius() * 2.,
                    d.length(),
                    60f64.to_radians(),
                    SIZE.1,
                ) < 2.
                && !super::super::represent::behind_sun(sys, &f, eye, b)
        })
        .map(|body| (body, f[body.index()].position))
        .collect();
    let readers = Readers::new(s)?;
    let drawing = Drawing::new(
        &meter.world,
        route.home,
        route.ground,
        point_time,
        catalogue,
    );
    let (cx, cy) = (SIZE.0 as usize / 2, SIZE.1 as usize / 2);
    let mut point_stats = Vec::new();
    for (b, target) in bodies {
        let start = aimed(eye, target, 60., point_time);
        s.settle(&start)?;
        s.warm(&start, 32)?;
        let frame = s.frame(start.clone())?;
        let (source, background) =
            super::star_detection::on_off(s, &meter.world, &start, &frame, Some(b))?;
        // The 2 × 2 pixels around the image centre: round 2's largest channel step, and the
        // Rec. 709-weighted step of the stars' 8-code rule (`star_detection::confirmed`).
        let mut contrast = 0u8;
        let mut weighted = f64::NEG_INFINITY;
        for y in SIZE.1 / 2 - 1..=SIZE.1 / 2 {
            for x in SIZE.0 / 2 - 1..=SIZE.0 / 2 {
                let a = source.pixel(x, y);
                let c = background.pixel(x, y);
                for k in 0..3 {
                    contrast = contrast.max(a[k].saturating_sub(c[k]));
                }
                let step = |k: usize| f64::from(a[k]) - f64::from(c[k]);
                weighted = weighted.max(0.2126 * step(0) + 0.7152 * step(1) + 0.0722 * step(2));
            }
        }
        s.warm(&start, 32)?;
        // L33 (4): the still over the 5 × 5 aperture around the centre pixel, for the
        // clipped-centre rule.
        let mut still = vec![Vec::new(); 25];
        let mut clipped = [false; 25];
        for _ in 0..32 {
            s.frame(start.clone())?;
            let image = s.image()?;
            for (k, (samples, clip)) in still.iter_mut().zip(&mut clipped).enumerate() {
                let p = image.pixel((cx + k % 5 - 2) as u32, (cy + k / 5 - 2) as u32);
                samples.push(code_luminance(p));
                *clip |= p[..3].contains(&255);
            }
        }
        // As `Readers::frame` computes it from the camera's vertical field; it equals the sky
        // pass's `viewport.z` to f32 rounding (L36 (3)).
        let focal = f64::from(SIZE.1) * 0.5 / (start.camera.fov_y * 0.5).tan();
        let mut track = Track::default();
        let mut fields = Vec::with_capacity(PAN_FRAMES);
        // L36 (2), (3): the point's isolated signal, its own point alone as the light frame draws
        // it, with the frame's depth, extinction and T, and no star.
        let mut alone = cp_render::sky::SkyRenderer::new(&s.gpu).map_err(failure)?;
        for k in 0..PAN_FRAMES {
            let mut pose = start.clone();
            let offset = k as f64 * 0.3;
            pose.camera.orientation *=
                cp_core::math::DQuat::from_rotation_y((offset / focal).atan());
            fields.push(drawing.field(pose.time, pose.camera));
            let (frame, readout) = readers.frame(s, pose.clone(), None)?;
            if readout.focal != focal {
                return Err(failure(format!(
                    "U16 point pan frame with focal length {} px, not {focal} px (L36 (3))",
                    readout.focal
                )));
            }
            let isolated: Vec<f64> = readers
                .linear
                .point_field(s, meter, &pose, &frame, &mut alone, b)?
                .into_iter()
                .map(|p| p[1])
                .collect();
            track.sample(
                &readout,
                (f64::from(SIZE.0) / 2. + offset, f64::from(SIZE.1) / 2.),
                Some(isolated.as_slice()),
            );
        }
        // L36 (2), (6): the point against the drawn sources of its own aimed pan.
        track.test_crowding(
            &fields,
            (Kind::Point, u64::from(b.0)),
            drawing.body_luminance(b),
        );
        point_stats.push(pan::point_report(
            Json::object()
                .with("body", b.0)
                .with("key", s.scene.system().body(b).key.as_str())
                .with("focal_length_px", focal),
            (contrast, weighted),
            (&still, &clipped, 5),
            &track,
        ));
    }
    Ok(point_stats)
}

pub(super) fn shimmer(s: &mut Session) -> Result<Json, Failure> {
    let route = s.scene.route(RouteName::Night)?;
    let initial = route.sample(0.);
    let site = Site::of(&route);
    // L33 (1): the night that contains the route start, and its dark instant. A night without
    // an eligible tick fails the probe before any frame is drawn.
    let night = dark_instant(
        route.epoch.0,
        DARK_MARGIN,
        NIGHT_STEP,
        |t| site.solar_sine(t),
        |t| site.kiesel_sine(t) < 0.,
        |t| site.reflector(t),
    )?;
    let catalogue = cp_universe::StarCatalogue::new(cp_universe::HOME_SYSTEM_SEED).observed_sky(
        &cp_universe::HOME_POSITION,
        6.5,
        &cp_universe::ColorLut::new(),
    );
    let mut meter = super::hdr::Photometer::new(s, 4, 4)?;
    let start_stars = star_tracks(s, &route, &catalogue, &meter)?;
    // L33 (2): each class's size at the night start, reported before the dark instant's pan is
    // evaluated, so cloud cover that would empty the gated classes shows early.
    let count = |path: &str| start_stars.at(path).and_then(Json::as_i64).unwrap_or(0);
    log::info!(
        "U16 night start (tick {}): {} complete star tracks; class (a) {}, (b) {}, (c) {}",
        route.epoch.0,
        count("classes.complete_tracks"),
        count("classes.a.size"),
        count("classes.b.size"),
        count("classes.c.size"),
    );
    let mut dark_route = route.clone();
    dark_route.epoch = Tick(night.tick);
    let dark_stars = star_tracks(s, &dark_route, &catalogue, &meter)?;
    let elevation = |sec: u64| site.solar_sine(sec * 60);
    let noon = (0..7200)
        .step_by(10)
        .max_by(|a, b| elevation(*a).total_cmp(&elevation(*b)))
        .ok_or_else(|| failure("no noon sample"))?;
    let mut pose = initial.clone();
    pose.time = SimTime::at(Tick(noon * 60));
    s.settle(&pose)?;
    s.warm(&pose, 32)?;
    let mask = depth_mask(s, &pose)?;
    let noon_candidates = catalogue_matches(
        s,
        &pose,
        &catalogue,
        &stars(&metrics::luminance(&s.image()?), &mask),
    );
    let frame = s.frame(pose.clone())?;
    let noon_count = super::star_detection::confirmed(
        s,
        &meter.world,
        &pose,
        &frame,
        &noon_candidates.keys().copied().collect::<Vec<_>>(),
    )?
    .len();
    // §8.3's night needs only Kiesel down. Planets may be above the horizon.
    let (zenith, solar_elevation) = twilight_zenith(&site, &[route.moon])?;
    let zenith_l = zenith_radiance(s, &mut meter, &zenith)?
        .ok_or_else(|| failure("the zenith aperture intersects terrain"))?;
    // L26 diagnostic: the first crossing with every reflecting body down.
    let reflecting: Vec<_> = s
        .scene
        .system()
        .ids()
        .filter(|&b| b != route.home && b != s.scene.system().root())
        .collect();
    let planet_free = match twilight_zenith(&site, &reflecting) {
        Ok((pose, elevation)) => {
            zenith_radiance(s, &mut meter, &pose)?.map(|l| (pose.time.tick.0, elevation, l))
        }
        Err(_) => None,
    };
    // Historical whole-second sample on 539a7985, on the same twilight crossing.
    let historic_time = SimTime::at(Tick(77_928 * 60));
    let home_frame = route.sys.body_frame_at(route.home, historic_time);
    let historic_eye = home_frame.point_to_parent(route.ground);
    let historic_up =
        home_frame.direction_to_parent(route.sys.gravity(route.home).up(route.ground));
    let historic_pose = aimed(historic_eye, historic_eye + historic_up, 60., historic_time);
    let historic_sun = (route
        .sys
        .body_frame_at(route.sys.root(), historic_time)
        .position
        - historic_eye)
        .normalize();
    let historic_elevation = historic_sun.dot(historic_up).asin().to_degrees();
    let historic_radiance = zenith_radiance(s, &mut meter, &historic_pose)?;
    let sys = &route.sys;
    let home = sys.body_frame_at(route.home, initial.time);
    let eye = home.point_to_parent(route.ground);
    let up = home.direction_to_parent(sys.gravity(route.home).up(route.ground));
    let start_zenith = zenith_radiance(s, &mut meter, &aimed(eye, eye + up, 60., initial.time))?;
    let f = sys.frames_at(zenith.time);
    let h = f[route.home.index()];
    let zenith_up = h.direction_to_parent(sys.gravity(route.home).up(route.ground));
    let zenith_eye = h.point_to_parent(route.ground);
    let above: Vec<_> = reflecting
        .iter()
        .filter(|b| (f[b.index()].position - zenith_eye).dot(zenith_up) > 0.)
        .map(|b| Json::from(b.0))
        .collect();
    let point_stats = point_tracks(s, &meter, &route, &catalogue, initial.time)?;
    let dark_points = point_tracks(s, &meter, &route, &catalogue, SimTime::at(Tick(night.tick)))?;
    // L33 (1): the reflector illuminance every 600 ticks over the night, and at its last tick.
    let mut profile: Vec<u64> = (night.first..=night.last).step_by(600).collect();
    if profile.last() != Some(&night.last) {
        profile.push(night.last);
    }
    let start = initial.time.tick.0;
    Ok(dark_stars
        .with("zenith_radiance", zenith_l)
        .with("zenith_tick", zenith.time.tick.0)
        .with("zenith_sun_elevation_deg", solar_elevation)
        .with("historical_77928s_sun_elevation_deg", historic_elevation)
        .with("historical_77928s_zenith_radiance", historic_radiance)
        .with(
            "planet_free_zenith_radiance",
            planet_free.map_or(Json::Null, |p| p.2.into()),
        )
        .with(
            "planet_free_zenith_tick",
            planet_free.map_or(Json::Null, |p| p.0.into()),
        )
        .with(
            "planet_free_zenith_sun_elevation_deg",
            planet_free.map_or(Json::Null, |p| p.1.into()),
        )
        .with("planetary_point_tick", initial.time.tick.0)
        .with("planetary_points", point_stats)
        .with("darkest_tick", night.tick)
        // `det::asin`, as the search's other angles (§2.5; L36, "Open").
        .with(
            "darkest_sun_elevation_deg",
            det::asin(site.solar_sine(night.tick)).to_degrees(),
        )
        .with(
            "darkest_kiesel_altitude_deg",
            det::asin(site.kiesel_sine(night.tick)).to_degrees(),
        )
        .with("evening_crossing_tick", night.evening)
        .with("morning_crossing_tick", night.morning)
        .with("night_first_tick", night.first)
        .with("night_last_tick", night.last)
        .with("first_eligible_tick", night.first)
        .with("last_eligible_tick", night.last_eligible)
        .with("eligibility_margin_ticks", DARK_MARGIN)
        .with("next_sunrise_tick", night.sunrise)
        .with("reflector_horizontal_darkest", night.value)
        .with("reflector_horizontal_start", site.reflector(start))
        .with("reflectors_darkest", site.above(night.tick))
        .with("reflectors_start", site.above(start))
        .with(
            "search_model_pre_exposure_darkest",
            search_exposure(night.value),
        )
        .with(
            "search_model_pre_exposure_start",
            search_exposure(site.reflector(start)),
        )
        .with(
            "night_reflector_profile",
            Json::object()
                .with(
                    "ticks",
                    profile.iter().map(|&t| Json::from(t)).collect::<Vec<_>>(),
                )
                .with(
                    "illuminance",
                    profile
                        .iter()
                        .map(|&t| Json::from(site.reflector(t)))
                        .collect::<Vec<_>>(),
                ),
        )
        .with("night_start", start_stars)
        .with("night_start_zenith_radiance", start_zenith)
        .with("zenith_reflectors_above_horizon", above)
        .with("darkest_planetary_points", dark_points)
        .with("noon_detections", noon_count)
        .with("noon_candidate_peaks", noon_candidates.len()))
}

/// L33 (2)'s CPU pre-report of U16 at the dark instant, before any GPU run.
#[cfg(test)]
mod prereport;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u16_dark_instant_is_the_first_least_lit_eligible_tick_of_the_night() {
        // The sun stands below -20° at ticks 3 to 7. Ticks 8 and 9 are dawn: the sun below the
        // horizon but above -20°, with less reflector light than any tick of the night.
        let solar = |t| match t {
            0..=2 | 10.. => 0.,
            3..=7 => -0.5,
            _ => -0.1,
        };
        for minimum in [0., 0.125] {
            let light = |t| match t {
                3 | 10 => 0.25,
                4 => 0.,
                5 => 0.5,
                8 | 9 => minimum,
                _ => 1.,
            };
            // Kiesel down all night (tick 4 lit like the rest): the night is the sun's whole run
            // below -20°, and its first tick is chosen, not dawn's darker ticks.
            let lit = |t| if t == 4 { 1. } else { light(t) };
            let night = dark_instant(5, 0, 1, solar, |_| true, lit).unwrap();
            assert_eq!(
                (night.evening, night.morning, night.tick, night.value),
                (3, 7, 3, 0.25)
            );
            assert_eq!((night.first, night.last, night.sunrise), (3, 7, Some(10)));
            // Kiesel above the horizon at tick 4, where no reflector lights the ground: the night
            // around the start (tick 5) begins at tick 5, so neither tick 4 nor the darker tick 3
            // belongs to it. Margin 1 keeps tick 5 and ends the eligible ticks at 6.
            for margin in [0, 1] {
                assert_eq!(
                    dark_instant(5, margin, 1, solar, |t| t != 4, light).unwrap(),
                    DarkInstant {
                        evening: 3,
                        morning: 7,
                        first: 5,
                        last: 7,
                        last_eligible: 7 - margin,
                        tick: 5,
                        value: 0.5,
                        sunrise: Some(10),
                    }
                );
            }
        }
        // The margin keeps the measured frames inside the night: the night's last tick is its
        // darkest, so margin 1 chooses the darkest of the earlier ticks.
        let dusk = |t| match t {
            3 => 0.25,
            7 => 0.125,
            _ => 1.,
        };
        assert_eq!(
            dark_instant(5, 0, 1, solar, |_| true, dusk).unwrap().tick,
            7
        );
        let night = dark_instant(5, 1, 1, solar, |_| true, dusk).unwrap();
        assert_eq!((night.tick, night.value, night.last_eligible), (3, 0.25, 6));
        // A night shorter than the margin has no eligible tick, and the probe fails; so does a
        // start outside a night (Kiesel up, or the sun above -20°).
        assert_eq!(
            dark_instant(5, 2, 1, solar, |t| t != 4, dusk).unwrap().tick,
            5
        );
        assert!(dark_instant(5, 3, 1, solar, |t| t != 4, dusk).is_err());
        assert!(dark_instant(5, 0, 1, solar, |_| false, dusk).is_err());
        assert!(dark_instant(8, 0, 1, solar, |_| true, dusk).is_err());
    }

    #[test]
    fn u16_coarse_to_fine_night_search_matches_a_scan_of_every_tick() {
        // A two-hour day, a moon on a longer period and three reflectors at different hour
        // angles, one of them dimmed for a minute as if eclipsed.
        let turn = |t: u64, period: f64, offset: f64| {
            2. * std::f64::consts::PI * (t as f64 / period + offset)
        };
        let solar = |t| -cp_core::det::cos(turn(t, 432_000., 0.));
        let kiesel_down = |t| cp_core::det::sin(turn(t, 301_000., 0.2)) < 0.3;
        let body =
            |t, gain: f64, offset| gain * cp_core::det::sin(turn(t, 432_000., offset)).max(0.);
        let eclipse = |t| {
            if (480_000..483_600).contains(&t) {
                0.2
            } else {
                1.
            }
        };
        let reflectors = |t| body(t, 1., 0.1) * eclipse(t) + body(t, 0.5, 0.45) + body(t, 0.3, 0.7);
        // A kink between two coarse samples, and a plateau at zero whose first tick counts. The
        // run ends are coarse to fine; the minimum is a scan of every eligible tick.
        let kink = |t: u64| t.abs_diff(450_123) as f64;
        let plateau = |t: u64| t.abs_diff(450_000).saturating_sub(5_000) as f64;
        let night = |step, light: &dyn Fn(u64) -> f64| {
            dark_instant(432_000, DARK_MARGIN, step, solar, kiesel_down, light).unwrap()
        };
        for light in [&reflectors as &dyn Fn(u64) -> f64, &kink, &plateau] {
            assert_eq!(night(NIGHT_STEP, light), night(1, light));
        }
        assert_eq!(night(NIGHT_STEP, &kink).tick, 450_123);
        assert_eq!(
            (
                night(NIGHT_STEP, &plateau).tick,
                night(NIGHT_STEP, &plateau).value
            ),
            (445_000, 0.)
        );
        // Round 3 review (M4): a dip narrower than a coarse step on a falling flank. Refining only
        // around the minima of 600-tick samples would end at tick 1,200 (value 400); every tick
        // is evaluated, so the dip at tick 300 is found.
        let flank = |t: u64| if t == 300 { 1. } else { 1000. - t as f64 / 2. };
        assert_eq!(first_least(0, 1200, flank), (300, 1.));
        assert_eq!(first_least(7, 7, flank), (7, 996.5));
        // The first of equal least values counts.
        assert_eq!(
            first_least(0, 10, |t| if t % 4 == 1 { 0.5 } else { 1. }),
            (1, 0.5)
        );
    }

    #[test]
    fn u16_night_route_crossings_and_dark_instant() {
        // The `night` route's observer, as `Route::build` places it on Heimat's start point.
        // The pins below belong to the moon of the frozen pack.
        let (engine, sys, home) = crate::universe::tests::frozen();
        let (source, _) = crate::universe::generators::build(&sys, home, &engine).unwrap();
        let (face, a, b) = source.start_point();
        let cube = sys.body(home).cube().unwrap();
        let site = Site {
            sys: &sys,
            home,
            moon: sys.find("cubeplanet:kiesel").unwrap(),
            ground: crate::universe::worlds::surface_point(cube, &source, face, a, b, 1.7),
        };
        let night = dark_instant(
            214_800,
            DARK_MARGIN,
            NIGHT_STEP,
            |t| site.solar_sine(t),
            |t| site.kiesel_sine(t) < 0.,
            |t| site.reflector(t),
        )
        .unwrap();
        assert_eq!((night.evening, night.morning), (185_226, 352_883));
        assert_eq!(night.tick, 349_425);
        assert!((night.value - 3.7112e-6).abs() < 5e-11, "{}", night.value);
        // Kiesel sets at tick 214,344, so the night runs to the morning crossing; the old
        // window's end (round 2's exhaustive search) stays as the sunrise diagnostic.
        assert_eq!((night.first, night.last), (214_344, 352_883));
        assert_eq!(night.last_eligible, 352_883 - DARK_MARGIN);
        assert_eq!(night.sunrise, Some(376_910));
        // The zenith sample stays at the morning crossing (L25, L33 (1)).
        let (zenith, _) = twilight_zenith(&site, &[site.moon]).unwrap();
        assert_eq!(zenith.time.tick.0, night.morning);
        // Round 3 review (M4): the run ends search in 600-tick steps with bisection, which holds
        // only if neither test changes twice within a step. Every tick of the sun's run below
        // -20° and of the night is checked here, with the ticks just outside both runs, so a
        // change of the system file cannot break the search silently.
        let below = |t: u64| site.solar_sine(t) < twenty_below_sine();
        let dark = |t: u64| below(t) && site.kiesel_sine(t) < 0.;
        assert!((night.evening..=night.morning).all(below));
        assert!(!below(night.evening - 1) && !below(night.morning + 1));
        assert!((night.first..=night.last).all(dark));
        assert!(!dark(night.first - 1) && !dark(night.last + 1));
    }

    /// L36 (2)'s drawn sources of a frame on the home system (review of round 4, A5): the home
    /// body and the sun are never sources; a body with a hull corner behind the eye is none, the
    /// same body in front of the eye is its box; a catalogue star is drawn while its centre lies
    /// within 17 px of the sensor, inclusive, and not beyond.
    #[test]
    fn u16_drawn_sources_on_the_home_system() {
        use cp_universe::{PARSEC, SkyStar};
        let engine = crate::stage::Engine::new().unwrap();
        let world = crate::universe::Worlds::without_scene(&engine).unwrap();
        let sys: &cp_universe::SystemDef = &world.sys;
        let home = world.home;
        let kiesel = sys.find("cubeplanet:kiesel").unwrap();
        let ground = DVec3::Z * (sys.body(home).reference_radius() + 1.7);
        let time = SimTime::at(Tick(214_800));
        let f = sys.frames_at(time);
        let place = sys.placement().unwrap();
        // The splat's reach is inclusive (`splat.wgsl` culls a centre below −17 or above the
        // sensor + 17 px).
        for (at, drawn) in [
            ([-17., 540.], true),
            ([-17.000_001, 540.], false),
            ([1_937., 0.], true),
            ([1_937.000_001, 0.], false),
            ([960., -17.], true),
            ([960., 1_097.], true),
            ([960., 1_097.000_001], false),
        ] {
            assert_eq!(within_splat_reach(at), drawn, "{at:?}");
        }
        let camera = |eye: DVec3, toward: DVec3| aimed(eye, toward, 60., time).camera;
        let eye = f[home.index()].point_to_parent(ground);
        let up = f[home.index()].direction_to_parent(sys.gravity(home).up(ground));
        // Catalogue stars placed at pixels of a view up from Heimat's ground.
        let view = camera(eye, eye + up);
        let star_at = |[x, y]: [f64; 2], id: u64| {
            let focal = 540. / (0.5 * view.fov_y).tan();
            let d = view.orientation * DVec3::new((x - 960.) / focal, (540. - y) / focal, -1.);
            let p = view.position + d.normalize() * 10. * PARSEC;
            SkyStar {
                id: cp_core::ids::SystemId(id),
                direction: place.direction_to_galaxy(p.normalize()),
                distance: p.length(),
                magnitude: 5.,
                color: [1.; 3],
            }
        };
        let catalogue = [
            star_at([-16.99, 540.], 1),
            star_at([-17.01, 540.], 2),
            star_at([1936.99, 300.], 3),
            star_at([1937.01, 300.], 4),
            star_at([960., 540.], 5),
        ];
        let drawing = Drawing::new(&world, home, ground, time, &catalogue);
        let ids = |field: &pan::Field, kind: Kind| -> Vec<u64> {
            field
                .sources()
                .iter()
                .filter(|s| s.kind == kind)
                .map(|s| s.id)
                .collect()
        };
        assert_eq!(ids(&drawing.field(time, view), Kind::Star), [1, 3, 5]);
        // Beside Kiesel, 1.2 half edges from its centre: looking along its −y axis, the corners at
        // +y lie behind the eye and Kiesel is no source; looking at its centre, it is its box.
        let r = sys.body(kiesel).reference_radius();
        let k = f[kiesel.index()];
        let beside = k.point_to_parent(DVec3::new(1.2 * r, 0., 0.));
        let along = camera(beside, beside + k.direction_to_parent(DVec3::NEG_Y));
        let bodies = |field: &pan::Field| -> Vec<(u64, Kind)> {
            field
                .sources()
                .iter()
                .filter(|s| s.kind != Kind::Star)
                .map(|s| (s.id, s.kind))
                .collect()
        };
        let kiesel_id = u64::from(kiesel.0);
        assert!(
            !bodies(&drawing.field(time, along))
                .iter()
                .any(|(id, _)| *id == kiesel_id)
        );
        let at_kiesel = bodies(&drawing.field(time, camera(beside, k.position)));
        assert!(
            at_kiesel.contains(&(kiesel_id, Kind::Body)),
            "{at_kiesel:?}"
        );
        // Heimat from 50 half edges and the sun: in front of the eye, neither is a source.
        let far = f[home.index()].position + DVec3::X * 50. * sys.body(home).reference_radius();
        for toward in [f[home.index()].position, f[sys.root().index()].position] {
            let listed = bodies(&drawing.field(time, camera(far, toward)));
            for excluded in [home, sys.root()] {
                assert!(
                    !listed.iter().any(|(id, _)| *id == u64::from(excluded.0)),
                    "{listed:?}"
                );
            }
        }
    }

    #[test]
    fn u16_shot_annulus_preserves_flux_at_the_sensor_edge() {
        // Round 2's 9 × 9 annulus and L33 (2)'s 17–20 px ring both keep the star's flux; at the
        // sensor edge only their on-sensor pixels count.
        for (x, y) in [(2usize, 2usize), (32, 32)] {
            let (raw, near, far) =
                pan::sums(x, y, (SIZE.0 as usize, SIZE.1 as usize), |col, row| {
                    if (col, row) == (x, y) {
                        0.625
                    } else if (col, row) == (x + 3, y) {
                        1.
                    } else {
                        0.125
                    }
                });
            assert_eq!(raw, 25. * 0.125 + 0.5);
            assert_eq!(raw - 25. * near, 0.5);
            assert_eq!(raw - 25. * far, 0.5);
        }
        assert_eq!(pan_max(&[vec![1.; 64], vec![0.; 64]]), None);
    }
}
