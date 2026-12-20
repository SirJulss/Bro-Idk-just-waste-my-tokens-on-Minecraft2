//! Compare the actual 192 x 108 sky pixels against a dense f64 reference.
//! The GPU case runs exclusively with the project's adapter-gated tests.
#[path = "faces.rs"]
mod faces;
use super::AtmospherePass;
use crate::atmosphere::{Medium, Profile};
use crate::bodies::UniverseData;
use crate::gpu::{GpuContext, GpuError, GpuOptions};
use cp_core::det;
use std::f64::consts::PI;

fn check_texels(reference: &Reference, sample: impl Fn(u32, u32) -> [f64; 4]) {
    let mut peak = 0.;
    let mut rows = Vec::new();
    let number = |x: f64| {
        if x.is_finite() {
            x.to_string()
        } else {
            "null".to_owned()
        }
    };
    let array = |v: [f64; 4]| format!("[{}]", v.map(number).join(","));
    for row in 0..10 {
        for col in 0..10 {
            let x = (19 * col + 13 * row + 3) % 192;
            let y = 4 * row + 3;
            let expected = reference.pixel(x, y, 1024);
            let actual = sample(x, y);
            let mut relative = 0.;
            for c in 0..4 {
                assert!(expected[c].is_finite() && expected[c] > 0.);
                relative = if actual[c].is_finite() {
                    det::max(relative, (actual[c] / expected[c] - 1.).abs())
                } else {
                    f64::INFINITY
                };
            }
            peak = det::max(peak, relative);
            rows.push(format!(
                r#"{{"pixel":[{x},{y}],"reference":{},"sample":{},"max_relative":{}}}"#,
                array(expected),
                array(actual),
                number(relative)
            ));
        }
    }
    assert_eq!(rows.len(), 100);
    assert!(
        peak <= 0.02,
        r#"{{"test":"sky_view","max_relative":{},"limit":0.02,"texels":[{}]}}"#,
        number(peak),
        rows.join(",")
    );
}

#[test]
fn the_shader_quadrature_resolves_100_physical_sky_texels_on_the_cpu() {
    let reference = Reference::new();
    check_texels(&reference, |x, y| reference.pixel(x, y, 32));
}

#[test]
fn sky_view_matches_the_dense_cpu_reference_under_the_gpu_lock() {
    crate::gpu::testing::init_logging();
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip(
                "sky_view_matches_the_dense_cpu_reference_under_the_gpu_lock",
                &error,
            );
            return;
        }
        Err(error) => panic!("sky view adapter failed to start, {error}"),
    };
    let reference = Reference::new();
    let (pixels, faces) = render_sky(&gpu, &reference.camera, reference.medium);
    check_texels(&reference, |x, y| pixels[(192 * y + x) as usize]);
    let [day, moon, night] = faces;
    let [sea, plain, snow] = faces.map(|s| s[3]);
    assert!(
        sea > 0. && sea < plain && plain < snow && snow < 0.05,
        "{faces:?}"
    );
    assert!(((sea + plain + snow) / 3. - 0.02).abs() < 1e-6);
    assert!((plain - 0.02).abs() < 1e-6);
    for c in 0..3 {
        let floor = 6e-9 * reference.camera.exposure_fill[0];
        assert!((night[c] / floor - 1.).abs() < 1e-5, "night face {night:?}");
        assert!(
            moon[c] > night[c] * 2. && moon[c] < day[c] * 0.1,
            "moonlit face {moon:?}, compared with {day:?} and {night:?}"
        );
    }
}

#[test]
fn sky_view_resolves_partial_sunlight_at_the_cube_shadow_under_the_gpu_lock() {
    crate::gpu::testing::init_logging();
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip(
                "sky_view_resolves_partial_sunlight_at_the_cube_shadow_under_the_gpu_lock",
                &error,
            );
            return;
        }
        Err(error) => panic!("sky view adapter failed to start, {error}"),
    };
    // Scale all lengths of the reference profile together. The normalised
    // column fractions and optical depth are unchanged.
    let mut camera = Reference::new().camera;
    let medium = Profile {
        top: 4. * TOP,
        scale_height: 4. * HEIGHT,
        taper: 4. * TAPER,
        extinction: EXT,
        rayleigh: None,
        mie: None,
        mie_g: None,
        absorption: None,
        tint: None,
    }
    .medium()
    .unwrap()
    .with_reference_radius(20480.);
    camera.exposure_fill = [4096., 0., 100., 0.];
    let body = &mut camera.lights[0];
    body.centre_radius = [0., 0., -20580., 20480.];
    body.shadow.outer_shape = [240., 1024., 6656., 2560.];
    body.shadow.inner_slab = [12800., 20480. * 0.00254, 20480. * 0.00366, 0.];
    body.extinction_top[3] = 8000.;
    body.sun_angle = [-0.84f32.sqrt(), 0., -0.4, 0.005];
    let (pixels, _) = render_sky(&gpu, &camera, medium);

    // Independent f64 midpoint integration, 32 x 32 directions per texel
    // and 4096 steps to the bounding box. Sunlight starts at |y| = R - inset
    // along these rays. The sun is parallel to the side plane, below the
    // indirect cutoff everywhere on the chord. Red radiance in millionths.
    let red = |x: usize, y: usize| pixels[192 * y + x][0] * 1e6 / 4096.;
    for (x, y, expected) in [(117, 42, 11.596), (118, 39, 7.410), (118, 42, 194.619)] {
        for col in [x, 191 - x] {
            let actual = red(col, y);
            assert!(
                (actual / expected - 1.).abs() < 0.15,
                "({col},{y}) red {actual} vs {expected}"
            );
        }
    }
    for col in [116, 75] {
        assert!(red(col, 42) < 0.1, "lit air leaked past the shadow");
    }
}

#[test]
fn the_synthetic_night_probe_uses_the_live_irradiance_bindings() {
    let source = faces::module(&crate::shader::ShaderTarget::baseline());
    let (index, entry) = source
        .module
        .entry_points
        .iter()
        .enumerate()
        .find(|(_, e)| e.name == "cs_night_faces")
        .unwrap();
    let info = source.info.get_entry_point(index);
    let mut bindings: Vec<_> = source
        .module
        .global_variables
        .iter()
        .filter_map(|(h, var)| {
            let at = var.binding.as_ref()?;
            (!info[h].is_empty()).then_some((at.group, at.binding))
        })
        .collect();
    bindings.sort_unstable();
    assert_eq!(bindings, [(0, 5), (1, 1), (2, 2), (3, 8), (3, 12)]);
    assert!(entry.function.expressions.iter().any(|(_,e)| {
        matches!(e,wgpu::naga::Expression::CallResult(h) if source.module.functions[*h].name.as_deref()==Some("e5_sky_diffuse"))
    }));
}

const TOP: f64 = 2000.;
const HEIGHT: f64 = 625.;
const TAPER: f64 = 500.;
const ALTITUDE: f64 = 2.;
const EXT: [f64; 3] = [0.075, 0.14, 0.30];
const MIE_LOSS: f64 = 0.3 * EXT[0];
const MIE: f64 = 0.9 * MIE_LOSS;

fn density(a: f64) -> f64 {
    let x = det::clamp((TOP - a) / TAPER, 0., 1.);
    det::exp(-a / HEIGHT) * (x * x * (3. - 2. * x))
}

fn column(air: &UniverseData, fraction: f64) -> f64 {
    let u = 15. * det::clamp(fraction, 0., 1.);
    let i = u as usize;
    let at = |i: usize| f64::from(air.columns[i / 4][i % 4]);
    at(i) + u.fract() * (at((i + 1).min(15)) - at(i))
}

fn mass(sine: f64) -> f64 {
    1. / (sine + 0.50572 * det::powf(det::asin(sine).to_degrees() + 6.07995, -1.6364))
}

// Independent Hillaire response. Optical distances are given in complete
// columns, not metres. Sum the geometric response of all scattering orders.
fn multiple(fraction: f64, sun: f64) -> [f64; 3] {
    let mut light = [0.; 3];
    let mut factor = [0.; 3];
    let sun_mass = mass(sun);
    for i in 0..32 {
        let y = (f64::from(i) + 0.5) / 16. - 1.;
        let mu = y * sun
            + det::cos(2.39996323 * f64::from(i)) * ((1. - y * y) * (1. - sun * sun)).sqrt();
        let [r, m] = crate::atmosphere::medium::phases(mu, 0.8);
        let end = if y > 0. { 0. } else { 1. };
        let ds = (end - fraction).abs() / y.abs() / 8.;
        for (c, tau) in EXT.into_iter().enumerate() {
            let beam: f64 = (0..8)
                .map(|j| {
                    let step = f64::from(j);
                    let from_top = fraction + (end - fraction) * (step + 0.5) / 8.;
                    det::exp(-tau * (from_top * sun_mass + step * ds))
                })
                .sum();
            let rayleigh = tau - MIE_LOSS;
            light[c] += (rayleigh * r + MIE * m) / tau * beam * -det::exp_m1(-tau * ds);
            factor[c] += (rayleigh + MIE) / tau * -det::exp_m1(-8. * tau * ds);
        }
    }
    std::array::from_fn(|c| light[c] / (32. - factor[c]))
}

struct Reference {
    camera: UniverseData,
    medium: Medium,
    multi: [[f64; 3]; 32],
}

impl Reference {
    fn new() -> Self {
        // A flat face of a synthetic 40 km cube. Even the lowest test ray
        // reaches the top before the rounded edge. The oblique sun varies
        // the scattering angle in both dimensions of the sky view.
        let medium = Profile {
            top: TOP,
            scale_height: HEIGHT,
            taper: TAPER,
            extinction: EXT,
            rayleigh: None,
            mie: None,
            mie_g: None,
            absorption: None,
            tint: None,
        }
        .medium()
        .unwrap();
        let mut camera = UniverseData {
            header: [1, 1, 0, 0],
            exposure_fill: [1.5, 0., ALTITUDE as f32, 0.],
            ..Default::default()
        };
        camera.air.up_column = [0., 0., 1., 1.];
        let body = &mut camera.lights[0];
        body.rotation = [0., 0., 0., 1.];
        body.centre_radius = [0., 0., -20002., 20000.];
        body.shadow.outer_shape = [64., 2500., 1000., 500.];
        body.shadow.inner_slab = [500., 5., 1., 0.];
        body.extinction_top = [EXT[0] as f32, EXT[1] as f32, EXT[2] as f32, TOP as f32];
        body.sun_angle = [0.75f32.sqrt(), 0., 0.5, 0.004];
        body.solar_rgb = [1., 0.8, 0.6, 0.];
        // Below the horizon at the observer, above the opposite face.
        body.shine_dir = [0., 0., -1., 0.005];
        body.shine_rgb = [0.002, 0.003, 0.004, 0.];
        body.rim[2] = 0.02;
        camera.face_albedo[0][1] = [0.4, 0.4, 0.4, 0.];
        for i in 0..16 {
            let start = TOP * i as f64 / 15.;
            let ds = (TOP - start) / 1024.;
            let area: f64 = (0..1024)
                .map(|j| density(start + (f64::from(j) + 0.5) * ds) * ds)
                .sum();
            camera.columns[i / 4][i % 4] = (area / medium.column_m()) as f32;
        }
        let multi = std::array::from_fn(|x| {
            let fraction = column(&camera, x as f64 / 31.);
            // 0.5 maps to row 23.25 on the 32 x 32 grid.
            let a = multiple(fraction, 15. / 31.);
            let b = multiple(fraction, 17. / 31.);
            std::array::from_fn(|c| 0.75 * a[c] + 0.25 * b[c])
        });
        Self {
            camera,
            medium,
            multi,
        }
    }

    fn pixel(&self, x: u32, y: u32, steps: u32) -> [f64; 4] {
        let t = 1. - 2. * (f64::from(y) + 0.5) / 108.;
        let elevation = t * t * PI / 2.;
        let azimuth = ((f64::from(x) + 0.5) / 192. - 0.5) * 2. * PI;
        let z = det::sin(elevation);
        let mu = 0.5 * z + 0.75f64.sqrt() * det::cos(elevation) * det::cos(azimuth);
        let [r, m] = crate::atmosphere::medium::phases(mu, 0.8);
        let mut light = [0.; 3];
        let mut transmit = [1.; 3];
        let mut a = ALTITUDE;
        let beam_mass = mass(0.5);
        for i in 1..=steps {
            let f = f64::from(i) / f64::from(steps);
            let weight = if steps == 32 {
                f * f * (3. - 2. * f)
            } else {
                f
            };
            let b = ALTITUDE + (TOP - ALTITUDE) * weight;
            let mid = 0.5 * (a + b);
            let path = (b - a) * density(mid) / (z * self.medium.column_m());
            let sun_column = column(&self.camera, mid / TOP) * beam_mass;
            let at = 31. * mid / TOP;
            let k = at as usize;
            for (c, tau) in EXT.into_iter().enumerate() {
                let diffuse =
                    self.multi[k][c] + (self.multi[k + 1][c] - self.multi[k][c]) * at.fract();
                let direct = det::exp(-tau * sun_column) * ((tau - MIE_LOSS) * r + MIE * m);
                let source = (direct + diffuse * (tau - MIE_LOSS + MIE)) / tau;
                light[c] += transmit[c] * source * -det::exp_m1(-tau * path);
                transmit[c] *= det::exp(-tau * path);
            }
            a = b;
        }
        let sun = self.camera.lights[0].solar_rgb.map(f64::from);
        [
            light[0] * sun[0] * 1.5,
            light[1] * sun[1] * 1.5,
            light[2] * sun[2] * 1.5,
            0.2126 * transmit[0] + 0.7152 * transmit[1] + 0.0722 * transmit[2],
        ]
    }
}

// The table contains only nonnegative linear values. A NaN, infinity or
// negative sample must fail the comparison without producing invalid JSON.
fn binary16(bits: u16) -> f64 {
    let fraction = u32::from(bits & 1023);
    match bits >> 10 {
        0 => f64::from(fraction) / 16_777_216.,
        e @ 1..=30 => f64::from(f32::from_bits(
            (u32::from(e + 112) << 23) | (fraction << 13),
        )),
        _ => f64::NAN,
    }
}

fn render_sky(
    gpu: &GpuContext,
    data: &UniverseData,
    medium: Medium,
) -> (Vec<[f64; 4]>, faces::Samples) {
    use wgpu::BindingResource::{Sampler, TextureView};
    let pass = AtmospherePass::new(gpu).unwrap();
    let device = &gpu.device;
    let size = wgpu::Extent3d {
        width: 192,
        height: 108,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("sky test"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let buffer = |size, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            size,
            usage,
            mapped_at_creation: false,
            label: Some("sky test"),
        })
    };
    let uniform = buffer(
        size_of::<UniverseData>() as u64,
        wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    );
    gpu.queue.write_buffer(&uniform, 0, data.bytes());
    gpu.queue
        .write_buffer(&pass.params, 0, bytemuck::bytes_of(&medium));
    let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
    let group = |pipeline: &wgpu::ComputePipeline, entries: &[wgpu::BindGroupEntry<'_>]| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sky test"),
            layout: &pipeline.get_bind_group_layout(0),
            entries,
        })
    };
    let tables = group(
        &pass.tables,
        &[
            entry(2, pass.params.as_entire_binding()),
            entry(5, uniform.as_entire_binding()),
            entry(7, TextureView(&pass.table_view)),
        ],
    );
    // A zeroed light frame shows no clouds, so the mirrored table stays untouched.
    let [camera, light] = [
        size_of::<crate::voxel::GpuFrame>(),
        size_of::<crate::voxel::light_frame::LightFrame>(),
    ]
    .map(|bytes| buffer(bytes as u64, wgpu::BufferUsages::UNIFORM));
    let sky = group(
        &pass.sky,
        &[
            entry(0, camera.as_entire_binding()),
            entry(1, light.as_entire_binding()),
            entry(2, pass.params.as_entire_binding()),
            entry(4, TextureView(&pass.table_view)),
            entry(5, uniform.as_entire_binding()),
            entry(6, TextureView(&view)),
            entry(8, TextureView(&pass.moon_view)),
            entry(9, Sampler(&pass.sampler)),
            entry(11, TextureView(&pass.cloud_view)),
        ],
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut compute = encoder.begin_compute_pass(&Default::default());
        compute.set_pipeline(&pass.tables);
        compute.set_bind_group(0, &tables, &[]);
        compute.dispatch_workgroups(8, 6, 1);
        compute.set_pipeline(&pass.sky);
        compute.set_bind_group(0, &sky, &[]);
        compute.dispatch_workgroups(24, 14, 1);
    }
    let bytes = size.width * 8;
    assert_eq!(bytes % wgpu::COPY_BYTES_PER_ROW_ALIGNMENT, 0);
    let face_offset = u64::from(bytes * size.height);
    let read = buffer(
        face_offset + faces::BYTES,
        wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
    );
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes),
                rows_per_image: Some(size.height),
            },
        },
        size,
    );
    faces::dispatch(gpu, &pass, &uniform, &mut encoder, &read, face_offset);
    gpu.queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.map_async(wgpu::MapMode::Read, .., move |r| tx.send(r).unwrap());
    gpu.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.try_recv().unwrap().unwrap();
    let result = {
        let bytes = read.get_mapped_range(..).unwrap();
        let (raw, faces) = bytes.split_at(face_offset as usize);
        let pixels = raw
            .as_chunks::<8>()
            .0
            .iter()
            .map(|pixel| {
                std::array::from_fn(|c| {
                    binary16(u16::from_ne_bytes([pixel[c * 2], pixel[c * 2 + 1]]))
                })
            })
            .collect();
        (pixels, bytemuck::pod_read_unaligned(faces))
    };
    read.unmap();
    result
}
