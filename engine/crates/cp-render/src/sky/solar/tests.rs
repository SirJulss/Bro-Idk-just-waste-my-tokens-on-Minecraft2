use super::*;

#[test]
fn e5_solar_colour_preserves_luminance_and_leaves_small_and_reference_suns_untouched() {
    let mut resolved = Solar::zeroed();
    resolved.texture[0] = 1.;
    resolved.flux_width = [1.25433, 0.96583, 0.58954, 0.002];
    let y = |s: &Solar| {
        let [r, g, b, _] = s.flux_width;
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let mut tiny = resolved;
    tiny.texture[0] = 0.;
    let copy = tiny;
    appearance(&mut tiny, true, true);
    assert_eq!(bytemuck::bytes_of(&tiny), bytemuck::bytes_of(&copy));
    let mut reference = resolved;
    appearance(&mut reference, false, true);
    assert_eq!(
        bytemuck::bytes_of(&reference),
        bytemuck::bytes_of(&resolved)
    );
    let mut eye = resolved;
    appearance(&mut eye, true, false);
    assert_eq!(eye.flux_width, resolved.flux_width);
    let mut filtered = resolved;
    appearance(&mut filtered, true, true);
    assert!(filtered.flux_width[0] > resolved.flux_width[0]);
    assert!(filtered.flux_width[2] < resolved.flux_width[2]);
    assert_eq!(filtered.flux_width[3], resolved.flux_width[3]);
    assert!((y(&filtered) - y(&resolved)).abs() < 1e-6);
}

#[test]
fn e5_solar_loops_are_anchored_to_the_same_cube_edge_from_either_face() {
    for axis in 0..3 {
        for other in 0..3 {
            if axis == other {
                continue;
            }
            for a in [-1., 1.] {
                for b in [-1., 1.] {
                    let [centre, width] = loop_anchor(axis, a, other, b, true);
                    let [reverse, radius] = loop_anchor(other, b, axis, a, false);
                    assert_eq!(width, radius);
                    assert!((centre + reverse - 1.).abs() < 1e-6);
                    assert!(centre > width && centre < 1. - width);
                }
            }
        }
    }
}

#[test]
fn e5_solar_shader_has_mean_free_bounded_granulation_and_visible_filaments() {
    use crate::shader::ShaderTarget;
    let library = &super::super::library::LIBRARY;
    library
        .validate("sky/solar_e5.wgsl", &ShaderTarget::baseline())
        .unwrap();
    let shader = library.preprocess("sky/background.wgsl").unwrap();
    let source = shader.text();
    assert!(source.contains("solar_prominences(ray)"));
    assert!(source.contains("solar_faculae(uv, seed)"));
    let constant = |name| -> f64 {
        let value = source
            .split_once(name)
            .unwrap()
            .1
            .split_once('=')
            .unwrap()
            .1;
        value.split_once(';').unwrap().0.trim().parse().unwrap()
    };
    let amplitude = constant("const E5_CELL_CONTRAST:");
    let mean = constant("const SOLAR_GRANULE_MEAN:");
    for bound in [amplitude * mean, amplitude * (1. - mean)] {
        assert!((0.03..=0.05).contains(&bound));
    }
}
