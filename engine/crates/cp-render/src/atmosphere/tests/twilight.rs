//! Compare the actual table writer with the field meter at all sixteen
//! elevations, including the first lit air above the planet's shadow.
use super::{home, probe};
use crate::{
    atmosphere::{Medium, SkyIrradiance},
    bodies::UniverseData,
    gpu::{GpuContext, GpuError, GpuOptions},
    shader::ShaderTarget,
};
use cp_core::det;
use std::f64::consts::{PI, SQRT_2};

#[path = "dusk.rs"]
mod dusk;

const RADIUS: f64 = 20_480.;

fn columns() -> [f64; 16] {
    let profile = home();
    let ds = profile.top / 1500.;
    let mut result = [0.; 16];
    let mut column = 0.;
    for i in (0_usize..1500).rev() {
        let a = (i as f64 + 0.5) * ds;
        let t = det::clamp((profile.top - a) / profile.taper, 0., 1.);
        column += ds * det::exp(-a / profile.scale_height) * t * t * (3. - 2. * t);
        if i.is_multiple_of(100) {
            result[i / 100] = column;
        }
    }
    result.map(|v| f64::from((v / column) as f32))
}

#[test]
fn finite_face_illuminates_only_the_exposed_upper_column_at_dusk() {
    let air = home().medium().unwrap();
    let finite = air.with_reference_radius(RADIUS);
    // The optical cache must be invalidated even for otherwise identical air.
    assert_ne!(air, finite);
    assert_eq!(finite.rayleigh_per_m(), air.rayleigh_per_m());
    assert_eq!(finite.extinction_per_m(), air.extinction_per_m());
    let vacuum = Medium::default();
    assert_eq!(vacuum.with_reference_radius(RADIUS), vacuum);
    let sky = SkyIrradiance::new(finite, columns());
    let plane = SkyIrradiance::new(air, columns());
    let wider = SkyIrradiance::new(air.with_reference_radius(2. * RADIUS), columns());
    let dusk = -0.20610867001748903; // G1 dusk in Home's own frame
    assert_eq!(plane.sample(0., dusk), [0.; 3]);
    assert_eq!(wider.sample(0., dusk), [0.; 3]);
    assert_eq!(sky.sample(home().top, dusk), [0.; 3]);
    for h in [0., 1_750., 6_000.] {
        assert_eq!(sky.sample(h, 0.2), plane.sample(h, 0.2));
        for sine in [-1., -0.8, -0.3420201433256687] {
            assert_eq!(sky.sample(h, sine), [0.; 3]);
        }
        let low = sky.sample(h, dusk);
        assert!(low.into_iter().all(|v| v.is_finite() && v > 0.));
    }
    let higher = sky.sample(0., -1. / 15.);
    let lower = sky.sample(0., dusk);
    assert!(lower.into_iter().zip(higher).all(|(a, b)| a < b));

    // At fixed optical depth even the largest air-top/radius ratio in
    // home.toml (Zephyr) is entirely shadowed by -30 degrees.
    let thick = air.with_reference_radius(home().top * 9_500. / 5_000.);
    let sky = SkyIrradiance::new(thick, columns());
    for h in [0., 1_750., 6_000.] {
        assert_eq!(sky.sample(h, -0.5), [0.; 3]);
    }
}

#[test]
fn twilight_ends_where_the_meter_has_no_sunlit_air_left() {
    let air = home().medium().unwrap();
    let sky = SkyIrradiance::new(air.with_reference_radius(RADIUS), columns());
    let sine = |deg: f64| det::sin(deg.to_radians());
    // Day, both dusk views and the eclipsed noon keep all their light.
    for deg in [90., 10., 0., -6., -11.9] {
        assert_eq!(sky.twilight(0., sine(deg)), 1., "{deg}");
    }
    // U16's night starts at -20 degrees.
    for deg in [-19.4, -20., -20.0005, -45., -90.] {
        assert_eq!(sky.twilight(0., sine(deg)), 0., "{deg}");
    }
    let mut last = 1.;
    for i in 0..=1000 {
        let w = sky.twilight(0., sine(-11. - 0.009 * f64::from(i)));
        assert!(w <= last && last - w < 0.0025, "{i}: {last} to {w}");
        last = w;
    }
    assert_eq!(last, 0.);
    // The end follows the body. A lower ceiling over the same radius hides
    // the sun earlier, a smaller body under the same air later.
    let small = SkyIrradiance::new(air.with_reference_radius(0.5 * RADIUS), columns());
    assert_eq!(small.twilight(0., sine(-20.)), 1.);
    assert_eq!(small.twilight(0., sine(-36.)), 0.);
    assert_eq!(SkyIrradiance::default().twilight(0., -0.1), 0.);
    assert_eq!(SkyIrradiance::default().twilight(0., 0.1), 1.);
}

#[test]
fn twilight_compares_the_shadow_with_the_height_of_the_eye() {
    let air = home().medium().unwrap();
    let sky = SkyIrradiance::new(air.with_reference_radius(RADIUS), columns());
    let top = home().top;
    let sine = |deg: f64| det::sin(deg.to_radians());
    let at = |h: f64, deg: f64| sky.twilight(h * top, sine(deg));
    for i in 0..=100 {
        let h = f64::from(i) * 0.01;
        // Full day and full night do not depend on the altitude.
        assert_eq!(at(h, -11.9), 1., "{h}");
        assert_eq!(at(h, -19.4), 0., "{h}");
        assert_eq!(at(h, -90.), 0., "{h}");
        // Below the start of the fade the lit air overhead is the same.
        if h <= 0.6 {
            assert_eq!(at(h, -16.), at(0., -16.), "{h}");
        }
    }
    // With the sun at -16 degrees the shadow stands at 0.8 of the top. An eye
    // above it is in the sunlight and keeps the whole sky.
    assert!((0.4..0.6).contains(&at(0., -16.)));
    assert_eq!(at(0.82, -16.), 1.);
    // No jump in either direction, at the air's top and beyond it either.
    for i in 0..=220 {
        let h = f64::from(i) * 0.005;
        for j in 0..=900 {
            let deg = -11. - 0.01 * f64::from(j);
            let here = at(h, deg);
            assert!((0.0..=1.).contains(&here));
            let (higher, later) = (at(h + 0.005, deg), at(h, deg - 0.01));
            assert!(higher >= here && higher - here < 0.046, "{h} {deg}");
            assert!(later <= here && here - later < 0.012, "{h} {deg}");
        }
    }
}

#[test]
fn twilight_flux_matches_the_closed_form_single_scattering_integral() {
    // At row six the actual angle determines the shadow edge, while E4's
    // slant air mass has already reached its upper bound of fifty.
    let sine = -0.2_f64;
    let air = home().medium().unwrap().with_reference_radius(RADIUS);
    let columns = columns();
    let measured = SkyIrradiance::new(air, columns).sample(0., sine);
    let slab = RADIUS * (1. - 0.00254);
    let mean_half_width = slab * (4. / PI) * det::ln(1. + SQRT_2);
    let grazing = slab - mean_half_width * det::tan(det::asin(sine));
    let row = (grazing - RADIUS) * 15. / home().top;
    let j = row as usize;
    let lit = columns[j] + row.fract() * (columns[j + 1] - columns[j]);
    // Integrate exp(-tau * ((1-x)/y + mass*x)) from x=0 to x=lit
    // exactly in vertical column x. The projected solid angle cancels
    // the 1/y factor in the path length. Use the same angular grid.
    let mie_loss = 0.3 * home().extinction[0]; // §6.1 fallback for the test profile
    for (c, tau) in home().extinction.into_iter().enumerate() {
        let mut reference = 0.;
        for i in 16..32 {
            let y = (f64::from(i) + 0.5) / 16. - 1.;
            let mu = y * sine
                + det::cos(2.39996323 * f64::from(i)) * ((1. - y * y) * (1. - sine * sine)).sqrt();
            let [rayleigh, mie] = super::phases(mu, 0.8);
            let beta = (tau - mie_loss) * rayleigh + 0.9 * mie_loss * mie;
            let rate = tau * (1. / y - 50.);
            reference += beta * det::exp(-tau / y) * det::exp_m1(rate * lit) / rate;
        }
        reference *= 4. * PI / 32.;
        assert!((measured[c] / reference - 1.).abs() < 0.002);
    }
}

const PROBE: &str = r#"
#include "atmosphere/sky.wgsl"
@group(0) @binding(1) var<storage, read_write> samples: array<vec4f,64>;

@compute @workgroup_size(64)
fn cs_twilight(@builtin(local_invocation_index) i: u32) {
    let uv = vec2f(f32(i/16u)/3., f32(i%16u)/15.);
    let s = 2.*uv.y-1.;
    let a = uv.x * air_medium.profile.x;
    let flux = air_tabulate(a,s,true);
    // The probe's empty indirect table must contribute zero.
    samples[i] = vec4f(flux,air_multiple(a,s).x);
}
"#;

#[test]
fn twilight_probe_validates_with_the_production_table_writer() {
    let shader = probe::module(&ShaderTarget::baseline(), PROBE);
    assert!(
        shader
            .module
            .functions
            .iter()
            .any(|(_, f)| f.name.as_deref() == Some("air_lit_column"))
    );
}

#[test]
fn twilight_matches_the_cpu_meter_under_the_gpu_lock() {
    crate::gpu::testing::init_logging();
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip("twilight_matches_the_cpu_meter_under_the_gpu_lock", &error);
            return;
        }
        Err(error) => panic!("twilight adapter failed to start, {error}"),
    };
    let columns = columns();
    let mut scene = UniverseData::default();
    for (out, v) in scene.columns.as_flattened_mut().iter_mut().zip(columns) {
        *out = v as f32;
    }
    let air = home().medium().unwrap().with_reference_radius(RADIUS);
    let sky = SkyIrradiance::new(air, columns);
    let data = probe::read(&gpu, &scene, PROBE, "cs_twilight", Some(air));
    for (i, sample) in data.into_iter().enumerate() {
        let h = home().top * (i / 16) as f64 / 3.;
        let sine = 2. * (i % 16) as f64 / 15. - 1.;
        let expected = sky.sample(h, sine);
        assert_eq!(sample[3], 0.);
        for (c, e) in expected.into_iter().enumerate() {
            let actual = f64::from(sample[c]);
            if e == 0. {
                assert_eq!(actual, 0., "sample {i}, channel {c}");
            } else {
                assert!(
                    (actual - e).abs() <= 2e-6 + 0.001 * e,
                    "sample {i}, channel {c}, GPU {actual}, CPU {e}"
                );
            }
        }
    }
}
