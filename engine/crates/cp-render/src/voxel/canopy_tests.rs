//! Device-free checks for the hand-off from the leaf layer to the closed cover.
use super::{FADE_LEVELS, Fade, FadeRamp, FadeRole, TreeInstance};
use cp_core::face::Face;

// Turn a straight-line shader function into a constant expression for fixed inputs.
fn constant_body(source: &str, name: &str, result: &str) -> String {
    source
        .split_once(name)
        .expect(name)
        .1
        .split_once('{')
        .unwrap()
        .1
        .split_once('}')
        .unwrap()
        .0
        .replace("let ", "const ")
        .replace("return ", &format!("const {result} = "))
}

#[test]
fn distant_crowns_keep_partial_shade_and_the_meadow_stays_open() {
    // Fold both ends of the G-buffer contract. The same alpha supplies
    // the sky and, after decoding, the last cascade's fallback.
    let common = include_str!("../shader/wgsl/voxel/common.wgsl");
    let constants = common
        .lines()
        .filter(|s| {
            s.starts_with("const CANOPY_SHADE:") || s.starts_with("const SUN_CANOPY_SHADE:")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let sky = constant_body(
        include_str!("../shader/wgsl/voxel/gbuffer.wgsl"),
        "fn woodland_openness(",
        "openness",
    );
    let sun = constant_body(
        include_str!("../shader/wgsl/voxel/lighting.wgsl"),
        "fn sun_openness(",
        "sun",
    );
    for (wood, leaves, ambient, direct) in [
        (0.0, false, 1.0, 1.0),
        (0.35, true, 1.0, 1.0),
        (0.575, true, 0.93, 0.895),
        (0.575, false, 0.75, 0.625),
        (0.8, true, 0.86, 0.79),
        (1.0, false, 0.50, 0.25),
    ] {
        let probe = format!(
            "{constants}
             const wood = {wood:?}f;
             const leaves = {leaves};
             {sky}
             {sun}
             const_assert abs(openness - {ambient:?}) < 0.001;
             const_assert abs(sun - {direct:?}) < 0.001;"
        );
        wgpu::naga::front::wgsl::parse_str(&probe)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&probe)));
    }
}

#[test]
fn crown_sides_have_one_rounded_cap_and_a_dark_foot_on_every_chart() {
    // Constant-fold the actual shader profile with fixed fragment inputs.
    // A tall merged rectangle must never restart the cap at each cell.
    let shader = include_str!("../shader/wgsl/voxel/gbuffer.wgsl");
    let body = constant_body(shader, "fn crown_side(", "result");
    for chart in Face::ALL {
        let up = chart.index();
        for axis in [chart.u_axis(), chart.v_axis()] {
            for level in 1..=10 {
                for half in [false, true].into_iter().filter(|&h| !h || level == 4) {
                    let pitch = (1 << (level - i32::from(half))) as f32;
                    let rows = (16. / pitch).ceil() as u32;
                    let cols = if half { 64 } else { 5 };
                    let (u, v) = if (axis + 1) % 3 == chart.axis() {
                        (rows, cols)
                    } else {
                        (cols, rows)
                    };
                    let bits = ((u - 1) << 10) | ((v - 1) << 16);
                    let h = pitch * rows as f32;
                    let w = pitch * cols as f32;
                    for (x, down, check) in [
                        (0.5, 0., "result.g > 0.18"),
                        (0.0, 0., "result.g < 0.16"),
                        (0.5, 9., "result.g < 0.12"),
                        (0.5, h, "result.g < result.r && result.g < 0.16"),
                        (0.5, 0., "result.w > 1.5"),
                        (0.0, 0., "result.w < 0.1"),
                        (0.5, 8., "result.w < -0.25"),
                        (0.5, h, "abs(result.w) < 0.001"),
                    ] {
                        let mut grid = [0.; 3];
                        grid[chart.axis()] = if chart.is_negative() { down } else { h - down };
                        grid[3 - axis - chart.axis()] = x * w;
                        let [a, b, c] = grid;
                        let probe = format!(
                            "const grid = vec3f({a:?},{b:?},{c:?});
                             const axis = {axis}u;
                             const up = {up}u;
                             const bits = {bits}u;
                             const pitch = {pitch:?}f;
                             const green = vec3f(0.1, 0.2, 0.06);
                             {body}
                             const_assert {check};"
                        );
                        wgpu::naga::front::wgsl::parse_str(&probe).unwrap_or_else(|e| {
                            panic!("{chart:?} L{level} {grid:?}: {}", e.emit_to_string(&probe))
                        });
                    }
                }
            }
        }
    }
}

#[test]
fn tall_narrow_cover_keeps_the_lower_needle_tiers() {
    // At 16 m below a 32 m tip, an 8 m wide spruce still has its
    // shaded skirt. A fixed length cap used to be bare trunk here.
    let shader = include_str!("../shader/wgsl/voxel/gbuffer.wgsl");
    let body = constant_body(shader, "fn crown_side(", "result");
    let probe = format!(
        "const grid = vec3f(4., 16., 0.);
         const axis = 2u;
         const up = 2u;
         const bits = (1u << 10u) | (7u << 16u);
         const pitch = 4.0f;
         const green = vec3f(0.1, 0.2, 0.06);
         {body}
         const_assert result.g > 0.08 && result.g > 1.5 * result.r;
         const_assert result.w < -0.25;"
    );
    wgpu::naga::front::wgsl::parse_str(&probe)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&probe)));
}

#[test]
fn leaf_layer_and_voxel_crowns_own_complementary_pixels_during_handoff() {
    let start = u32::MAX - 21;
    for ramp in [FadeRamp::Up, FadeRamp::Down] {
        for duration in [66, 250] {
            for level in 0..=FADE_LEVELS {
                let parent = Fade::ramp(FadeRole::Parent, ramp, level, start, duration);
                let mut tree = TreeInstance {
                    words: [[0.; 4]; 4],
                };
                tree.set_child_ramp(start, duration, level, ramp == FadeRamp::Down);
                // Decode the packed word as tree_level does, including clock wrap.
                let code = tree.words[1][3].to_bits();
                let direction = if code & 2 == 0 {
                    FadeRamp::Up
                } else {
                    FadeRamp::Down
                };
                let child = Fade::ramp(
                    FadeRole::Child,
                    direction,
                    ((code >> 2) & 31) as u8,
                    0,
                    ((code >> 7) & 255) as u16,
                );
                for elapsed in 0..=u32::from(duration) {
                    let now = start.wrapping_add(elapsed);
                    let age = now.wrapping_sub(code >> 15) & 8191;
                    for pixel in 0..FADE_LEVELS {
                        assert_ne!(child.keeps(pixel, age), parent.keeps(pixel, now));
                    }
                }
            }
        }
    }
}
