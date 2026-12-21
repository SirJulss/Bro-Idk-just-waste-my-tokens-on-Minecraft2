//! The colour difference CIEDE2000 (CIE 142-2001) with all weights 1, for linear Rec. 709 colours
//! under D65. Gate G9 of GELAENDE.md §7 measures the planets' colours with it.

use cp_core::{det, math::DVec3};

/// A colour in CIELAB: lightness, green to red, blue to yellow.
pub(super) type Lab = [f64; 3];

/// D65 of sRGB (IEC 61966-2-1), `Y` = 1.
const WHITE: DVec3 = DVec3::new(0.950_455_9, 1.0, 1.089_057_8);

/// CIELAB of a linear Rec. 709 colour whose white is 1.
pub(super) fn lab(rgb: DVec3) -> Lab {
    let xyz = DVec3::new(
        rgb.dot(DVec3::new(0.412_390_8, 0.357_584_3, 0.180_480_8)),
        rgb.dot(DVec3::new(0.212_639, 0.715_168_7, 0.072_192_3)),
        rgb.dot(DVec3::new(0.019_330_8, 0.119_194_8, 0.950_532_2)),
    );
    let [x, y, z] = (xyz / WHITE).to_array().map(|t| {
        if t > 216.0 / 24_389.0 {
            det::cbrt(t)
        } else {
            (24_389.0 / 27.0 * t + 16.0) / 116.0
        }
    });
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

/// Degrees in `[0, 360)`; 0 for a colour without hue.
fn hue(a: f64, b: f64) -> f64 {
    if a == 0.0 && b == 0.0 {
        return 0.0;
    }
    let h = det::atan2(b, a).to_degrees();
    if h < 0.0 { h + 360.0 } else { h }
}

fn sin(degrees: f64) -> f64 {
    det::sin(degrees.to_radians())
}

fn cos(degrees: f64) -> f64 {
    det::cos(degrees.to_radians())
}

/// `c⁷ / (c⁷ + 25⁷)` under a root, the weight that compresses strong chroma.
fn chroma_root(c: f64) -> f64 {
    let c7 = det::powi(c, 7);
    (c7 / (c7 + 6_103_515_625.0)).sqrt()
}

/// CIEDE2000 between two colours, after Sharma, Wu and Dalal (2005).
pub(super) fn difference(p: Lab, q: Lab) -> f64 {
    let chroma = |c: Lab| det::hypot(c[1], c[2]);
    let g = 0.5 * (1.0 - chroma_root(0.5 * (chroma(p) + chroma(q))));
    let polar = |c: Lab| {
        let a = (1.0 + g) * c[1];
        (det::hypot(a, c[2]), hue(a, c[2]))
    };
    let ((c1, h1), (c2, h2)) = (polar(p), polar(q));
    let coloured = c1 * c2 != 0.0;
    let turn = h2 - h1;
    let dh = if !coloured {
        0.0
    } else if turn > 180.0 {
        turn - 360.0
    } else if turn < -180.0 {
        turn + 360.0
    } else {
        turn
    };
    let (dl, dc) = (q[0] - p[0], c2 - c1);
    let dh = 2.0 * (c1 * c2).sqrt() * sin(0.5 * dh);
    let (l, c) = (0.5 * (p[0] + q[0]), 0.5 * (c1 + c2));
    let h = if !coloured {
        h1 + h2
    } else if turn.abs() <= 180.0 {
        0.5 * (h1 + h2)
    } else if h1 + h2 < 360.0 {
        0.5 * (h1 + h2 + 360.0)
    } else {
        0.5 * (h1 + h2 - 360.0)
    };
    let t = 1.0 - 0.17 * cos(h - 30.0) + 0.24 * cos(2.0 * h) + 0.32 * cos(3.0 * h + 6.0)
        - 0.20 * cos(4.0 * h - 63.0);
    let l50 = (l - 50.0) * (l - 50.0);
    let sl = 1.0 + 0.015 * l50 / (20.0 + l50).sqrt();
    let sc = 1.0 + 0.045 * c;
    let sh = 1.0 + 0.015 * c * t;
    let bend = (h - 275.0) / 25.0;
    let rt = -2.0 * chroma_root(c) * sin(60.0 * det::exp(-bend * bend));
    let (dl, dc, dh) = (dl / sl, dc / sc, dh / sh);
    (dl * dl + dc * dc + dh * dh + rt * dc * dh).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test data of Sharma, Wu and Dalal, "The CIEDE2000 color-difference formula", Color
    /// Research & Application 30 (2005), table 1.
    #[rustfmt::skip]
    const PUBLISHED: [[f64; 7]; 34] = [
        [50.0, 2.6772, -79.7751, 50.0, 0.0, -82.7485, 2.0425],
        [50.0, 3.1571, -77.2803, 50.0, 0.0, -82.7485, 2.8615],
        [50.0, 2.8361, -74.0200, 50.0, 0.0, -82.7485, 3.4412],
        [50.0, -1.3802, -84.2814, 50.0, 0.0, -82.7485, 1.0],
        [50.0, -1.1848, -84.8006, 50.0, 0.0, -82.7485, 1.0],
        [50.0, -0.9009, -85.5211, 50.0, 0.0, -82.7485, 1.0],
        [50.0, 0.0, 0.0, 50.0, -1.0, 2.0, 2.3669],
        [50.0, -1.0, 2.0, 50.0, 0.0, 0.0, 2.3669],
        [50.0, 2.49, -0.001, 50.0, -2.49, 0.0009, 7.1792],
        [50.0, 2.49, -0.001, 50.0, -2.49, 0.001, 7.1792],
        [50.0, 2.49, -0.001, 50.0, -2.49, 0.0011, 7.2195],
        [50.0, 2.49, -0.001, 50.0, -2.49, 0.0012, 7.2195],
        [50.0, -0.001, 2.49, 50.0, 0.0009, -2.49, 4.8045],
        [50.0, -0.001, 2.49, 50.0, 0.001, -2.49, 4.8045],
        [50.0, -0.001, 2.49, 50.0, 0.0011, -2.49, 4.7461],
        [50.0, 2.5, 0.0, 50.0, 0.0, -2.5, 4.3065],
        [50.0, 2.5, 0.0, 73.0, 25.0, -18.0, 27.1492],
        [50.0, 2.5, 0.0, 61.0, -5.0, 29.0, 22.8977],
        [50.0, 2.5, 0.0, 56.0, -27.0, -3.0, 31.9030],
        [50.0, 2.5, 0.0, 58.0, 24.0, 15.0, 19.4535],
        [50.0, 2.5, 0.0, 50.0, 3.1736, 0.5854, 1.0],
        [50.0, 2.5, 0.0, 50.0, 3.2972, 0.0, 1.0],
        [50.0, 2.5, 0.0, 50.0, 1.8634, 0.5757, 1.0],
        [50.0, 2.5, 0.0, 50.0, 3.2592, 0.335, 1.0],
        [60.2574, -34.0099, 36.2677, 60.4626, -34.1751, 39.4387, 1.2644],
        [63.0109, -31.0961, -5.8663, 62.8187, -29.7946, -4.0864, 1.2630],
        [61.2901, 3.7196, -5.3901, 61.4292, 2.2480, -4.9620, 1.8731],
        [35.0831, -44.1164, 3.7933, 35.0232, -40.0716, 1.5901, 1.8645],
        [22.7233, 20.0904, -46.6940, 23.0331, 14.9730, -42.5619, 2.0373],
        [36.4612, 47.8580, 18.3852, 36.2715, 50.5065, 21.2231, 1.4146],
        [90.8027, -2.0831, 1.4410, 91.1528, -1.6435, 0.0447, 1.4441],
        [90.9257, -0.5406, -0.9208, 88.6381, -0.8985, -0.7239, 1.5381],
        [6.7747, -0.2908, -2.4247, 5.8714, -0.0985, -2.2286, 0.6377],
        [2.0776, 0.0795, -1.1350, 0.9033, -0.0636, -0.5514, 0.9082],
    ];

    #[test]
    fn ciede2000_matches_the_published_pairs_in_both_directions() {
        for [l1, a1, b1, l2, a2, b2, expected] in PUBLISHED {
            let (p, q) = ([l1, a1, b1], [l2, a2, b2]);
            for found in [difference(p, q), difference(q, p)] {
                assert!(
                    (found - expected).abs() < 5.1e-5,
                    "{p:?} {q:?}: {found}, published {expected}"
                );
            }
        }
    }

    /// Lab values of the sRGB primaries under D65, rounded as they are usually tabulated.
    #[test]
    fn lab_of_white_grey_and_the_primaries() {
        for (rgb, expected) in [
            (DVec3::ZERO, [0.0, 0.0, 0.0]),
            (DVec3::ONE, [100.0, 0.0, 0.0]),
            (DVec3::splat(0.184_187), [50.0, 0.0, 0.0]),
            (DVec3::X, [53.24, 80.09, 67.20]),
            (DVec3::Y, [87.74, -86.18, 83.18]),
            (DVec3::Z, [32.30, 79.19, -107.86]),
        ] {
            let found = lab(rgb);
            for (f, e) in found.iter().zip(expected) {
                assert!((f - e).abs() < 0.03, "{rgb:?}: {found:?}, not {expected:?}");
            }
        }
    }
}
