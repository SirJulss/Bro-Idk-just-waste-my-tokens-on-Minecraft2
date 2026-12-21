//! Camera-relative, world-anchored cascade fitting (LICHT §4.1).

use crate::settings::{Penumbra, RenderSettings};
use crate::voxel::{Camera, Lighting};
use bytemuck::{Pod, Zeroable};
use cp_core::math::{DMat4, DVec3, DVec4, Mat4, Vec3, Z_NEAR};

/// A cached far cascade is drawn again once the eye has moved by this share of the range or
/// turned to this dot product of its orientations.
const REUSE_MOVE: f32 = 0.01;
const REUSE_TURN: f64 = 0.99999;

/// Where a cascade starts to blend into the next one, as a share of its slice
/// (`shadow_sample.wgsl`). From there on the next cascade is read as well.
const BLEND_START: f32 = 0.9;

/// Texels around the sphere of a cascade: the normal offset of one texel, the snap of half
/// a texel, the jitter of the camera and rounding. The filter kernel may reach further. It
/// does so only at the far corners, where the next cascade has already taken over.
const BORDER: f64 = 3.;

/// Scene inputs for all cascades of one universe frame.
#[derive(Clone, Copy, Debug)]
pub struct ShadowView<'a> {
    /// Camera in its current reference frame, in metres.
    pub camera: &'a Camera,
    /// The sun direction, angular radius and local up in render space.
    pub lighting: &'a Lighting,
    /// Planetshine direction xyz and angular radius in radians, if present.
    pub moon: Option<[f32; 4]>,
    /// Number of resident draw items, including offscreen casters.
    pub item_count: u32,
    /// Invalidate cached far cascades after a cut or a reference-frame change.
    pub reset: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub(super) struct Cascade {
    pub(super) matrix: [[f32; 4]; 4],
    pub(super) metrics: [f32; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub(super) struct ShadowFrame {
    pub(super) layers: [Cascade; 5],
    pub(super) source: [f32; 4],
    pub(super) control: [u32; 4],
}

#[derive(Clone, Copy, Debug)]
struct FarLayer {
    layer: Cascade,
    camera: DVec3,
    direction: Vec3,
    orientation: cp_core::math::DQuat,
    aspect: f32,
    fov_y: f32,
}

/// The texel grid of one layer: the points `anchor + texel (i x + j y)` for whole i and j, and
/// every depth along the light. A turning light turns the grid about its anchor. Pinned at the
/// frame's origin, the body's centre 20 km below the eye, Heimat's sun of 0.05 degrees a second
/// slid the grid over the scene at 18 m/s, more than a far texel a frame, and every shadow
/// edge crawled. Before the light turns, the anchor moves to the grid point next to the layer's
/// centre: the grid itself stays where it is and turns about its receivers instead.
#[derive(Clone, Copy, Debug)]
struct Grid {
    anchor: DVec3,
    direction: Vec3,
    x: DVec3,
    y: DVec3,
    texel: f64,
}

impl Grid {
    /// The anchor for the light `direction` and the layer centre `pivot`. A held light keeps
    /// the anchor bit for bit, so frames under a still sun repeat exactly.
    fn anchor(old: Option<Self>, direction: Vec3, pivot: DVec3) -> DVec3 {
        match old {
            None => DVec3::ZERO,
            Some(old) if old.direction == direction => old.anchor,
            Some(old) => {
                // The grid point next to the pivot, at the pivot's depth along the old light.
                let offset = pivot - old.anchor;
                let rest = |axis: DVec3| {
                    let along = offset.dot(axis);
                    along - (along / old.texel).round() * old.texel
                };
                pivot - old.x * rest(old.x) - old.y * rest(old.y)
            }
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct CascadeCache {
    far: Option<FarLayer>,
    grids: [Option<Grid>; 5],
}

impl CascadeCache {
    pub(super) fn prepare(
        &mut self,
        settings: RenderSettings,
        view: ShadowView<'_>,
        aspect: f32,
        index: u64,
        capacity: u32,
    ) -> Result<ShadowFrame, &'static str> {
        settings.validate()?;
        let camera = view.camera;
        if settings.cascades == 0
            || settings.shadow_size < 4
            || settings.shadow_range_m <= Z_NEAR
            || !aspect.is_finite()
            || aspect <= 0.
            || !camera.position.is_finite()
            || !camera.orientation.is_normalized()
            || !(0. ..std::f32::consts::PI).contains(&camera.fov_y)
            || camera.fov_y == 0.
            || view.item_count > capacity
        {
            return Err("invalid shadow frustum or draw capacity");
        }
        let light = view.lighting;
        let mut direction = light.sun_direction;
        let mut radius = light.sun_angular_radius;
        // A visible planetshine source replaces the sun below -2 degrees.
        if direction.dot(light.up) < -0.034_899_496
            && let Some([x, y, z, angular]) = view.moon
            && Vec3::new(x, y, z).dot(light.up) > 0.
        {
            direction = Vec3::new(x, y, z);
            radius = angular;
        }
        if !direction.is_normalized() || !radius.is_finite() || radius < 0. {
            return Err("invalid shadow light");
        }
        let count = settings.cascades;
        let range = settings.shadow_range_m;
        let far = self.far.filter(|old| {
            !view.reset
                && count >= 3
                && !index.is_multiple_of(u64::from(settings.far_cascade_period))
                && old.aspect == aspect
                && old.fov_y == camera.fov_y
                && old.layer.metrics[1] == range
                && old.direction.dot(direction) > 0.99999
                && old.orientation.dot(camera.orientation).abs() > REUSE_TURN
                && old.camera.distance(camera.position) < f64::from(range * REUSE_MOVE)
        });
        let updated = count - u32::from(far.is_some());
        let filter = match settings.penumbra {
            Penumbra::Fixed => 0,
            Penumbra::Blocker => 1,
            Penumbra::Pcss => 2,
        };
        let mut result = ShadowFrame {
            source: direction.extend(radius).to_array(),
            control: [count, updated, capacity, filter],
            ..Default::default()
        };
        if view.reset {
            // A cut starts from the frame's origin again, as every capture does.
            self.grids = [None; 5];
        }
        let mut near = Z_NEAR;
        let mut read = Z_NEAR;
        for i in 0..updated {
            // Geometric spacing gives 24, 96 and 384 m at High.
            let divisor = (1u32 << (2 * (count - 1 - i))) as f32;
            let split = range / divisor;
            if split <= near {
                return Err("shadow split falls before the near plane");
            }
            // A far layer kept over frames must also hold what the eye sees by then.
            let kept = i == count - 1 && count >= 3 && settings.far_cascade_period > 1;
            let slack = if kept {
                f64::from(range) * reuse_reach()
            } else {
                0.
            };
            let grid = &mut self.grids[i as usize];
            let (mut layer, next) = fit(
                camera,
                aspect,
                direction,
                [read, split],
                slack,
                settings,
                *grid,
            );
            *grid = Some(next);
            layer.metrics[0] = near;
            result.layers[i as usize] = layer;
            read = near + BLEND_START * (split - near);
            near = split;
        }
        let last = (count - 1) as usize;
        if let Some(old) = far {
            // Sample the previous map in its original light projection. Only
            // the render-space origin changed. Never accumulate f32 drift.
            let offset = camera.position - old.camera;
            let mut layer = old.layer;
            let previous = Mat4::from_cols_array_2d(&layer.matrix);
            layer.matrix[3] = (previous * offset.as_vec3().extend(1.)).to_array();
            result.layers[last] = layer;
        } else {
            self.far = Some(FarLayer {
                layer: result.layers[last],
                camera: camera.position,
                direction,
                orientation: camera.orientation,
                aspect,
                fov_y: camera.fov_y,
            });
        }
        Ok(result)
    }
}

// How far the read volume of a kept far layer can leave its sphere, as a share of the range.
// Two orientations with dot product c are 2 acos(c) apart, which is sqrt(8 (1 - c)) here.
fn reuse_reach() -> f64 {
    f64::from(REUSE_MOVE) + (8. * (1. - REUSE_TURN)).sqrt()
}

// The smallest sphere on the camera axis around everything inside the frustum between two
// distances from the eye, as its centre's depth and its radius. Receivers choose their layer
// by that distance, so each end is a piece of a sphere around the eye, and its corners, the
// cosine of the half diagonal times the distance deep, are its furthest points.
fn volume([near, far]: [f64; 2], slope2: f64) -> [f64; 2] {
    let cosine = (1. + slope2).sqrt().recip();
    let depth = far * cosine;
    // Equate the distances to the two rings of corners. A wide field of view puts the
    // optimum into the far ring itself. The radius never follows the orientation.
    let middle = cp_core::det::min(0.5 * (near + far) / cosine, depth);
    let radius = ((depth - middle) * (depth - middle) + depth * depth * slope2).sqrt();
    [middle, radius]
}

// The layer for the light and the grid it was snapped to. `grid` is the layer's grid of the
// frame before, `None` after a cut.
fn fit(
    camera: &Camera,
    aspect: f32,
    light: Vec3,
    read: [f32; 2],
    slack: f64,
    settings: RenderSettings,
    grid: Option<Grid>,
) -> (Cascade, Grid) {
    let projection = camera.projection(aspect);
    let dx = f64::from(projection.x_axis.x).recip();
    let dy = f64::from(projection.y_axis.y).recip();
    let [middle, radius] = volume(read.map(f64::from), dx * dx + dy * dy);
    let radius = radius + slack;
    let size = f64::from(settings.shadow_size);
    let border = cp_core::det::min(BORDER, 0.25 * size);
    let texel = 2. * radius / (size - 2. * border);
    let half = radius + border * texel;
    let z = light.as_dvec3().normalize();
    let axis = if z.y.abs() > 0.95 { DVec3::Z } else { DVec3::Y };
    let x = axis.cross(z).normalize();
    let y = z.cross(x);
    let centre = camera.orientation * DVec3::NEG_Z * middle;
    let anchor = Grid::anchor(grid, light, camera.position + centre);
    let snap = |axis: DVec3| {
        // Zero at the origin's grid: then exactly the sum without an anchor.
        let pin = anchor.dot(axis);
        let eye = camera.position.dot(axis);
        let location = eye - pin + centre.dot(axis);
        (location / texel).round() * texel + pin - eye
    };
    let span = 2. * half + f64::from(settings.shadow_range_m);
    let matrix = DMat4::from_cols(
        (x / half).extend(-snap(x) / half),
        (y / half).extend(-snap(y) / half),
        (z / span).extend((half - centre.dot(z)) / span),
        DVec4::W,
    )
    .transpose();
    let layer = Cascade {
        matrix: matrix.as_mat4().to_cols_array_2d(),
        metrics: [read[0], read[1], texel as f32, span as f32],
    };
    let grid = Grid {
        anchor,
        direction: light,
        x,
        y,
        texel,
    };
    (layer, grid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Tier;
    use crate::shader::{ShaderLibrary, ShaderTarget};
    use cp_core::math::{DQuat, DVec3, Mat4, Vec2, Vec3};

    fn high() -> RenderSettings {
        RenderSettings {
            tier: Some(Tier::High),
            cascades: 3,
            shadow_size: 2048,
            shadow_range_m: 384.,
            far_cascade_period: 2,
            ..Default::default()
        }
    }

    fn camera() -> Camera {
        Camera {
            position: DVec3::new(1.0e8, -3.0e6, 8.0e7),
            orientation: DQuat::IDENTITY,
            fov_y: 1.,
        }
    }

    fn view<'a>(camera: &'a Camera, lighting: &'a Lighting) -> ShadowView<'a> {
        ShadowView {
            camera,
            lighting,
            moon: None,
            item_count: 7,
            reset: false,
        }
    }

    /// The frustum's rays through a 9 x 9 grid, with the corners half a pixel of 1080p
    /// outside for the camera's jitter.
    fn rays(camera: &Camera, aspect: f32) -> impl Iterator<Item = Vec3> {
        let proj = camera.projection(aspect);
        (0..81u8).map(move |i| {
            let [x, y] = [i % 9, i / 9].map(|v| f32::from(v) / 4. - 1.);
            let jitter = 1. + 1. / 1080.;
            let ray = Vec3::new(x / proj.x_axis.x, y / proj.y_axis.y, -1.);
            (ray * Vec3::new(jitter, jitter, 1.)).normalize()
        })
    }

    /// Every read of a receiver at this point: the normal offset leaves it in any direction.
    fn covers(c: Cascade, p: Vec3) -> bool {
        let m = Mat4::from_cols_array_2d(&c.matrix);
        [Vec3::X, Vec3::Y, Vec3::Z]
            .into_iter()
            .flat_map(|n| [p + n * c.metrics[2], p - n * c.metrics[2]])
            .map(|p| m.transform_point3(p))
            .all(|p| p.x.abs() < 1. && p.y.abs() < 1. && (0. ..=1.).contains(&p.z))
    }

    const SUNS: [Vec3; 5] = [
        Vec3::X,
        Vec3::Y,
        Vec3::Z,
        Vec3::new(0.577_350_3, 0.577_350_3, 0.577_350_3),
        Vec3::new(0.8, 0.6, 0.),
    ];

    #[test]
    fn cascades_cover_every_receiver_that_reads_them_at_any_field_of_view() {
        let aspect = 16. / 9.;
        // Light across the view puts the camera axis into the map's plane or its depth.
        for (sun_direction, degrees) in SUNS
            .into_iter()
            .flat_map(|sun| [1f32, 10., 30., 60., 75., 100.].map(|fov| (sun, fov)))
        {
            let light = Lighting {
                sun_direction,
                ..Default::default()
            };
            let camera = Camera {
                fov_y: degrees.to_radians(),
                ..camera()
            };
            let item = CascadeCache::default()
                .prepare(high(), view(&camera, &light), aspect, 0, 100)
                .unwrap();
            assert_eq!(item.control[..3], [3, 3, 100]);
            let mut from = Z_NEAR;
            for (c, split) in item.layers.iter().zip([24., 96., 384.]) {
                let [near, far, texel, _] = c.metrics;
                assert_eq!(far, split);
                assert!(texel > 0.);
                for distance in [from, near, 0.5 * (near + far), far] {
                    for ray in rays(&camera, aspect) {
                        assert!(
                            covers(*c, ray * distance),
                            "{sun_direction} {degrees} {distance} {ray}"
                        );
                    }
                }
                // Where the shader starts to blend this layer into the next.
                from = near + 0.9 * (far - near);
            }
        }
        let sample = include_str!("../../shader/wgsl/voxel/shadow_sample.wgsl");
        assert!(sample.contains("smoothstep(mix(interval.x,interval.y,0.9),interval.y"));
        assert!(sample.contains("let receiver = position + normal * texel;"));
    }

    #[test]
    fn a_kept_far_cascade_still_covers_the_eye_that_moved_and_turned() {
        let aspect = 16. / 9.;
        for (sun_direction, degrees) in SUNS
            .into_iter()
            .flat_map(|sun| [10f32, 60., 100.].map(|fov| (sun, fov)))
        {
            let light = Lighting {
                sun_direction,
                ..Default::default()
            };
            let before = Camera {
                fov_y: degrees.to_radians(),
                ..camera()
            };
            for axis in [DVec3::X, DVec3::Y, DVec3::Z, DVec3::ONE.normalize()] {
                for side in [-1., 1.] {
                    let mut cache = CascadeCache::default();
                    cache
                        .prepare(high(), view(&before, &light), aspect, 0, 100)
                        .unwrap();
                    // Just below both limits. The camera looks along -Z.
                    let mut camera = before;
                    camera.position += axis * (side * 3.83);
                    camera.orientation = DQuat::from_axis_angle(axis, side * 0.0089);
                    let item = cache
                        .prepare(high(), view(&camera, &light), aspect, 1, 100)
                        .unwrap();
                    assert_eq!(item.control[1], 2, "the far layer is kept");
                    let c = item.layers[2];
                    for distance in [88.8, 96., 384.] {
                        for ray in rays(&camera, aspect) {
                            let p = camera.orientation.as_quat() * (ray * distance);
                            assert!(covers(c, p), "{sun_direction} {degrees} {axis} {distance}");
                        }
                    }
                }
            }
        }
    }

    /// The sphere around the frustum between two depths along the camera's axis, which the
    /// layers were fitted to before: depth of its centre and radius.
    fn axial_volume([near, far]: [f64; 2], slope2: f64) -> [f64; 2] {
        let a = near / (1. + slope2).sqrt();
        let middle = cp_core::det::min((a + far) * (1. + slope2) * 0.5, far);
        let radius = ((far - middle) * (far - middle) + far * far * slope2).sqrt();
        [middle, radius]
    }

    /// Cubes of the resident cut around an eye on a plain: 32 cells an edge, cells of at most
    /// 6 px at 1080 lines and 60 degrees, so each level reaches twice as far as the one below.
    fn plain() -> Vec<(DVec3, f64)> {
        let mut boxes = Vec::new();
        for level in 0..8 {
            let edge = 32. * f64::from(1u32 << level);
            let reach = 156. * f64::from(1u32 << level);
            let inner = if level == 0 { 0. } else { 0.5 * reach };
            let n = (reach / edge).ceil() as i32 + 1;
            for (x, z) in (-n..n).flat_map(|x| (-n..n).map(move |z| (x, z))) {
                let centre = DVec3::new(
                    (f64::from(x) + 0.5) * edge,
                    -1.7,
                    (f64::from(z) + 0.5) * edge,
                );
                let ring = DVec3::new(centre.x, 0., centre.z).abs().max_element();
                if ring < reach && ring >= inner {
                    boxes.push((centre, 0.5 * edge));
                }
            }
        }
        boxes
    }

    #[test]
    fn layers_fitted_to_the_distance_spend_finer_texels_and_draw_fewer_casters() {
        let aspect = 16. / 9.;
        let light = Vec3::new(0.6, 0.64, 0.48);
        let boxes = plain();
        // shadow_cull keeps a box that meets the light volume. The volume is a square around
        // the sphere's projection, unbounded towards the light only as far as its span.
        let casters = |[middle, radius]: [f64; 2]| {
            let z = light.as_dvec3().normalize();
            let x = DVec3::Y.cross(z).normalize();
            let y = z.cross(x);
            let centre = DVec3::NEG_Z * middle;
            let meets = |&&(c, half): &&(DVec3, f64)| {
                let reach = |axis: DVec3| half * (axis.x.abs() + axis.y.abs() + axis.z.abs());
                let d = c - centre;
                d.dot(x).abs() <= radius + reach(x)
                    && d.dot(y).abs() <= radius + reach(y)
                    && d.dot(z) >= -radius - reach(z)
                    && d.dot(z) <= radius + 384. + reach(z)
            };
            boxes.iter().filter(meets).count()
        };
        for degrees in [1f64, 10., 30., 60., 75., 100.] {
            let camera = Camera {
                fov_y: degrees.to_radians() as f32,
                ..camera()
            };
            let proj = camera.projection(aspect);
            let [dx, dy] = [proj.x_axis.x, proj.y_axis.y].map(|v| f64::from(v).recip());
            let slope2 = dx * dx + dy * dy;
            let lighting = Lighting {
                sun_direction: light,
                ..Default::default()
            };
            let item = CascadeCache::default()
                .prepare(high(), view(&camera, &lighting), aspect, 0, 100)
                .unwrap();
            let mut read = f64::from(Z_NEAR);
            for (i, c) in item.layers[..3].iter().enumerate() {
                let [near, far, texel, _] = c.metrics.map(f64::from);
                let old = axial_volume([near, far], slope2);
                let new = volume([read, far], slope2);
                let slack = if i == 2 { 384. * reuse_reach() } else { 0. };
                assert!((texel * 2042. / 2. - new[1] - slack).abs() < 1e-3 * new[1]);
                let before = 2. * old[1] / 2046.;
                let n = [old, [new[0], new[1] + slack]].map(casters);
                // At narrow views only the blend's reads and the kept far layer cost texels.
                let limit = if degrees >= 60. { 0.67 } else { 1.08 };
                assert!(texel < limit * before, "{degrees} {far}: {before} {texel}");
                assert!(degrees < 60. || n[1] < n[0], "{degrees} {far}: {n:?}");
                read = near + 0.9 * (far - near);
            }
        }
    }

    #[test]
    fn cascades_snap_in_world_space_and_preserve_the_old_far_projection() {
        let mut cache = CascadeCache::default();
        let mut camera = camera();
        let light = Lighting {
            sun_direction: Vec3::Z,
            ..Default::default()
        };
        let a = cache
            .prepare(high(), view(&camera, &light), 1., 0, 16)
            .unwrap();
        let movement = Vec3::new(0.071, 0., 0.);
        camera.position += movement.as_dvec3();
        let b = cache
            .prepare(high(), view(&camera, &light), 1., 1, 16)
            .unwrap();
        assert_eq!(b.control[1], 2);
        for i in [0, 1, 2] {
            let p = Mat4::from_cols_array_2d(&a.layers[i].matrix).transform_point3(Vec3::ZERO);
            let q = Mat4::from_cols_array_2d(&b.layers[i].matrix).transform_point3(-movement);
            let shift = (p - q) * 1024.;
            for axis in [shift.x, shift.y] {
                assert!((axis - axis.round()).abs() < 0.001);
                if i == 2 {
                    assert!(axis.abs() < 0.001);
                }
            }
        }
        let reset = ShadowView {
            reset: true,
            ..view(&camera, &light)
        };
        assert_eq!(
            cache.prepare(high(), reset, 1., 3, 16).unwrap().control[1],
            3
        );
    }

    /// On Heimat's +Z face, 20 km from the body's centre. The sun turns about the body's Y axis.
    fn ground() -> Camera {
        Camera {
            position: DVec3::new(30., -12., 20_480.),
            ..camera()
        }
    }

    fn sun(angle: f32) -> Lighting {
        let (sin, cos) = cp_core::det::sin_cos(angle);
        Lighting {
            sun_direction: Vec3::new(0.9 * cos, 0.435_889_9, 0.9 * sin),
            ..Default::default()
        }
    }

    /// Where a render-space point lies between the texel centres of a layer, in texels.
    fn phase(c: Cascade, p: Vec3) -> Vec2 {
        let clip = Mat4::from_cols_array_2d(&c.matrix).transform_point3(p);
        let t = Vec2::new(clip.x, clip.y) * (0.5 * high().shadow_size as f32);
        t - t.round()
    }

    #[test]
    fn a_turning_sun_turns_the_texel_grid_about_each_layer_not_about_the_body() {
        let camera = ground();
        let mut cache = CascadeCache::default();
        let mut before: Option<ShadowFrame> = None;
        // Heimat turns once in 6912 s. Ten seconds of frames at 60 Hz; even frames refit all.
        let frame = std::f32::consts::TAU / 6912. / 60.;
        for i in 0..600u16 {
            let light = sun(0.7 + frame * f32::from(i));
            let item = cache
                .prepare(
                    high(),
                    view(&camera, &light),
                    16. / 9.,
                    2 * u64::from(i),
                    100,
                )
                .unwrap();
            assert_eq!(item.control[1], 3);
            if let Some(before) = before {
                for (now, old) in item.layers.iter().zip(&before.layers).take(3) {
                    let [near, far, texel, _] = now.metrics;
                    // A receiver ahead in the slice, at most the layer's radius from its pivot.
                    let p = Vec3::new(0., 0., -0.5 * (near + far));
                    let moved = phase(*now, p) - phase(*old, p);
                    let moved = (moved - moved.round()).length();
                    // The texels of the layer's radius times the frame's turn, and rounding.
                    let limit = 1024. * frame + 0.002;
                    assert!(moved < limit, "frame {i}, texel {texel} m: {moved} texels");
                }
            }
            before = Some(item);
        }
    }

    #[test]
    fn a_held_sun_repeats_the_layers_bit_for_bit_and_a_cut_returns_to_the_origin_grid() {
        let camera = ground();
        let held = sun(0.7);
        let fresh = |index| {
            CascadeCache::default()
                .prepare(high(), view(&camera, &held), 1., index, 16)
                .unwrap()
        };
        let mut cache = CascadeCache::default();
        for index in [0, 2, 4] {
            let item = cache
                .prepare(high(), view(&camera, &held), 1., index, 16)
                .unwrap();
            assert_eq!(item, fresh(index));
        }
        // After a turn the grid is pinned elsewhere and stays there while the sun holds.
        cache
            .prepare(high(), view(&camera, &sun(0.71)), 1., 6, 16)
            .unwrap();
        let first = cache
            .prepare(high(), view(&camera, &held), 1., 8, 16)
            .unwrap();
        for index in [10, 12] {
            let item = cache
                .prepare(high(), view(&camera, &held), 1., index, 16)
                .unwrap();
            assert_eq!(item, first);
        }
        let cut = ShadowView {
            reset: true,
            ..view(&camera, &held)
        };
        assert_eq!(cache.prepare(high(), cut, 1., 14, 16).unwrap(), fresh(14));
    }

    #[test]
    fn night_caster_requires_sun_below_minus_two_degrees_and_a_visible_moon() {
        let camera = camera();
        let mut light = Lighting::default();
        let mut cache = CascadeCache::default();
        for (sun, moon, expected) in [
            (0., 1., 0.),
            (-0.02, 1., -0.02),
            (-0.04, 1., 1.),
            (-0.1, -1., -0.1),
        ] {
            let y: f32 = sun;
            light.sun_direction = Vec3::new((1. - y * y).sqrt(), y, 0.);
            let mut input = view(&camera, &light);
            input.moon = Some([0., moon, 0., 0.04]);
            let out = cache.prepare(high(), input, 1., 0, 16).unwrap();
            assert!((out.source[1] - expected).abs() < 1e-6);
        }
    }

    // Independent reference. A texel centre defines an orthographic light ray.
    // Intersect it in f64 with a world-space plane, without any depth bias or
    // assumptions about the light's orientation or the snapped origin.
    fn plane_hit(inv: DMat4, uv: Vec2, point: Vec3, normal: Vec3) -> f64 {
        let ndc = DVec3::new(2. * f64::from(uv.x) - 1., 1. - 2. * f64::from(uv.y), 0.);
        let origin = inv.transform_point3(ndc);
        let ray = inv.transform_vector3(DVec3::Z);
        let n = normal.as_dvec3();
        (point.as_dvec3() - origin).dot(n) / ray.dot(n)
    }

    // f32 mirror of e5_receiver_gradient. The depth axis comes from this
    // layer's actual transform, including when a far layer was reused.
    fn plane_gradient(c: Cascade, normal: Vec3, size: f32) -> Vec2 {
        let d = Mat4::from_cols_array_2d(&c.matrix).transform_vector3(normal);
        let [_, _, texel, span] = c.metrics;
        let z = d.z * span;
        Vec2::new(-d.x, d.y)
            * (0.5 * size * texel)
            * (z / cp_core::det::max(z * z, 0.0625) * (texel / span))
    }

    #[test]
    fn shadow_plane_self_blocks_at_the_old_depth_but_keeps_real_blockers() {
        let camera = Camera {
            fov_y: std::f32::consts::FRAC_PI_3,
            ..camera()
        };
        let size = high().shadow_size as f32;
        let point = Vec3::new(0.13, -0.07, -12.);
        let normal = Vec3::Z;
        let taps = [
            Vec2::new(0.13, 0.12),
            Vec2::new(-0.74, 0.32),
            Vec2::new(0.56, -0.46),
            Vec2::new(-0.35, -0.52),
            Vec2::new(0.42, 0.65),
            Vec2::new(-0.22, 0.57),
            Vec2::new(-0.79, -0.22),
            Vec2::new(0.92, 0.17),
        ];
        for side in [Vec3::X, Vec3::Y] {
            let light = normal * 0.75f32.sqrt() + side * 0.5;
            let (c, _) = fit(&camera, 16. / 9., light, [Z_NEAR, 24.], 0., high(), None);
            let [_, far, texel, span] = c.metrics;
            let m = Mat4::from_cols_array_2d(&c.matrix);
            let inv = m.as_dmat4().inverse();
            let raised = point + normal * texel;
            let clip = m.transform_point3(raised);
            let centre = Vec2::new(1. + clip.x, 1. - clip.y) * (0.5 * size);
            let old = clip.z + 0.35 * texel / span;
            let slope = plane_gradient(c, normal, size);
            // Heimat at mean distance. Also exercise the eight-tap visibility
            // kernel with a broad penumbra cast by an elevated occluder.
            let search = cp_core::det::asin(70_000f32 / 8_192_000.) * far / texel;
            assert!((11.3..11.5).contains(&search));
            for (radius, count) in [(search, 4), (6., 8)] {
                let mut self_hits = 0;
                for tap in &taps[..count] {
                    let q = (centre + *tap * radius).floor() + Vec2::splat(0.5);
                    let uv = q / size;
                    let surface = plane_hit(inv, uv, point, normal);
                    let blocker = plane_hit(inv, uv, point + normal * 0.25, normal);
                    self_hits += usize::from(surface > f64::from(old));
                    let depth = f64::from(old + slope.dot(q - centre));
                    let expected =
                        plane_hit(inv, uv, raised, normal) + f64::from(0.35 * texel / span);
                    assert!((depth - expected).abs() * f64::from(span) < 0.0001);
                    assert!(surface < depth && depth < blocker);
                }
                assert!(
                    self_hits > 0,
                    "the old comparison must reproduce self-shadowing"
                );
            }
        }
    }

    fn shadow_disc() -> [Vec2; 16] {
        let source = include_str!("../../shader/wgsl/voxel/shadow_sample.wgsl");
        let (_, definition) = source.split_once("const E5_DISC =").unwrap();
        let (disc, _) = definition.split_once(");").unwrap();
        let offsets: Vec<_> = disc
            .split("vec2f(")
            .skip(1)
            .map(|pair| {
                let (x, y) = pair.split_once(')').unwrap().0.split_once(',').unwrap();
                Vec2::new(x.trim().parse().unwrap(), y.trim().parse().unwrap())
            })
            .collect();
        offsets.try_into().unwrap()
    }

    #[test]
    fn shadow_poisson_prefixes_preserve_the_centroid_and_unit_disc_second_moments() {
        let offsets = shadow_disc();
        for n in [4, 8, 16] {
            let mut centre = Vec2::ZERO;
            let mut moments = Vec3::ZERO;
            let mut quadrants = 0u8;
            for (i, &v) in offsets[..n].iter().enumerate() {
                assert!(v.length_squared() < 1.);
                assert!(offsets[..i].iter().all(|&u| v.distance(u) > 0.35));
                quadrants |= 1 << (u8::from(v.x > 0.) + 2 * u8::from(v.y > 0.));
                centre += v;
                moments += Vec3::new(v.x * v.x, v.y * v.y, v.x * v.y);
            }
            assert_eq!(quadrants, 15);
            assert!(centre.length() < 1e-6, "{n} taps: {centre:?}");
            let expected = Vec3::new(0.25, 0.25, 0.);
            assert!((moments / n as f32 - expected).length() < 1e-6);
        }
        for k in [0, 8] {
            for i in k..k + 4 {
                assert_eq!(offsets[i], -offsets[i + 4]);
            }
        }
    }

    #[test]
    fn shadow_filter_compares_before_it_interpolates() {
        let shader = ShaderLibrary::builtin()
            .validate("voxel/shadow_sample.wgsl", &ShaderTarget::baseline())
            .unwrap();
        let module = &shader.module;
        let calls = |from: &str, to: &str| {
            let (_, function) = module
                .functions
                .iter()
                .find(|(_, f)| f.name.as_deref() == Some(from))
                .unwrap();
            function.expressions.iter().any(|(_, expr)| {
                matches!(expr, wgpu::naga::Expression::CallResult(h)
                    if module.functions[*h].name.as_deref() == Some(to))
            })
        };
        assert!(calls("e5_shadow_one", "e5_shadow_four"));
        assert!(calls("e5_shadow_four", "e5_shadow_tap"));
        assert!(calls("e5_shadow_tap", "e5_shadow_bilinear"));
        assert!(calls("e5_shadow_tap", "e5_shadow_quad"));
        assert!(calls("e5_shadow_quad", "e5_receiver_depths"));
    }

    #[test]
    fn shadow_plane_correction_is_bounded_at_grazing_and_used_by_both_kernels() {
        let size = high().shadow_size as f32;
        let (c, _) = fit(&camera(), 1., Vec3::Z, [Z_NEAR, 24.], 0., high(), None);
        for z in [-1f32, -0.25, -0.001, 0., 0.001, 0.25, 1.] {
            let normal = Vec3::new((1. - z * z).sqrt(), 0., z);
            let gradient = plane_gradient(c, normal, size);
            assert!(gradient.is_finite());
            assert!(gradient.length() * c.metrics[3] <= 4. * c.metrics[2]);
            if z == 0. || z.abs() == 1. {
                assert_eq!(gradient, Vec2::ZERO);
            }
        }
        let shader = ShaderLibrary::builtin()
            .validate("voxel/shadow_sample.wgsl", &ShaderTarget::baseline())
            .unwrap();
        for name in ["e5_receiver_gradient", "e5_receiver_depth"] {
            assert!(
                shader
                    .module
                    .functions
                    .iter()
                    .any(|(_, f)| f.name.as_deref() == Some(name))
            );
        }
        let source = include_str!("../../shader/wgsl/voxel/shadow_sample.wgsl");
        assert_eq!(
            source
                .matches("e5_receiver_depth(depth_ref, gradient, centre, q)")
                .count(),
            1
        );
        assert!(source.contains("vec2f(q) + vec2f(0.5) - centre"));
        assert!(source.contains("x + 0.5 - centre.x") && source.contains("y + 0.5 - centre.y"));
    }

    #[test]
    fn shadow_cutout_uses_the_same_tiles_as_the_visible_crown() {
        let visible = include_str!("../../shader/wgsl/voxel/gbuffer.wgsl");
        let shadow = include_str!("../../shader/wgsl/voxel/shadow.wgsl");
        // These entry modules cannot include each other: their bindings are
        // distinct. A changed texture transform must not rotate only the sun's
        // view of the holes in a leaf tile.
        fn helper<'a>(shader: &'a str, name: &str) -> &'a str {
            let (_, function) = shader.split_once(name).unwrap();
            function.split_once("\n}").unwrap().0.trim()
        }
        for name in ["fn cell_hash(", "fn tile_transform(", "fn pixel_art_uv("] {
            assert!(
                helper(shadow, name)
                    .split_ascii_whitespace()
                    .eq(helper(visible, name).split_ascii_whitespace()),
                "{name}"
            );
        }
        let shader = ShaderLibrary::builtin()
            .validate("voxel/shadow.wgsl", &ShaderTarget::baseline())
            .unwrap();
        assert!(
            shader
                .module
                .functions
                .iter()
                .any(|(_, f)| f.name.as_deref() == Some("shadow_cutout_alpha"))
        );
    }

    #[test]
    fn shadow_compute_and_draw_shaders_validate_against_the_fitted_uniform() {
        let library = ShaderLibrary::builtin();
        for (name, entry) in [
            ("voxel/shadow_cull.wgsl", "cs_shadow_cull"),
            ("voxel/shadow.wgsl", "vs_shadow"),
        ] {
            let shader = library.validate(name, &ShaderTarget::baseline()).unwrap();
            assert!(shader.module.entry_points.iter().any(|e| e.name == entry));
            let (_, ty) = shader
                .module
                .types
                .iter()
                .find(|(_, ty)| ty.name.as_deref() == Some("ShadowFrame"))
                .unwrap();
            let wgpu::naga::TypeInner::Struct { span, members } = &ty.inner else {
                panic!("ShadowFrame")
            };
            assert_eq!(*span as usize, size_of::<ShadowFrame>());
            assert_eq!(
                members.iter().map(|m| m.offset).collect::<Vec<_>>(),
                [0, 400, 416]
            );
        }
    }
}
