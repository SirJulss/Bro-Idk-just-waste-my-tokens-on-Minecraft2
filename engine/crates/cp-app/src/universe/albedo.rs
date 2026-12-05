use super::smooth;
use cp_core::face::Face;
use cp_core::math::{DVec3, Vec3};
use std::sync::LazyLock;
#[derive(Clone, Default)]
pub(super) struct FaceSums([(DVec3, u64); 6]);
impl FaceSums {
    pub fn add(&mut self, f: Face, color: DVec3, area: u64) {
        let (sum, count) = &mut self.0[f.index()];
        *sum += color * (area as f64);
        *count += area;
    }
    pub fn mean<'a>(chunks: impl Iterator<Item = &'a Self>, fallback: DVec3) -> [DVec3; 6] {
        let mut total = Self::default();
        for chunk in chunks {
            for ((sum, count), (value, area)) in total.0.iter_mut().zip(chunk.0) {
                *sum += value;
                *count += area;
            }
        }
        total.0.map(|(sum, count)| {
            if count == 0 {
                fallback
            } else {
                sum / count as f64
            }
        })
    }
}
#[cfg(test)]
#[test]
fn body_albedo_matches_brute_force_over_all_root_faces() {
    let mut chunks = Vec::new();
    let mut brute: [Vec<DVec3>; 6] = Default::default();
    for root in 0..8 {
        let mut chunk = FaceSums::default();
        for f in Face::ALL {
            for i in 1..8 {
                let area = (i + root + 1) * (i + 1);
                let tint = ground_tint([23, i * 17, root * 15, 255], u32::from(i % 4));
                let color = DVec3::new(f.index() as f64 / 8.0, 0.2, 0.7) * tint;
                chunk.add(f, color, u64::from(area));
                brute[f.index()].extend(std::iter::repeat_n(color, usize::from(area)));
            }
        }
        chunks.push(chunk);
    }
    let measured = FaceSums::mean(chunks.iter(), DVec3::ZERO);
    for f in Face::ALL {
        let colors = &brute[f.index()];
        assert!(
            measured[f.index()]
                .distance(colors.iter().copied().sum::<DVec3>() / colors.len() as f64)
                < 1e-12
        );
    }
}

static TINTS: LazyLock<[Vec3; 4]> =
    LazyLock::new(|| crate::scene::sky::daylight(crate::scene::sky::Sun::default_from(0.0)).tints);
/// Large-area mean of the far-terrain tint in land.wgsl. The sub-texel
/// grass and crown noise are integrated at their neutral mean.
pub(super) fn ground_tint(map: [u8; 4], class: u32) -> DVec3 {
    if class == 0 {
        return DVec3::ONE;
    }
    let base = TINTS[class as usize].as_dvec3();
    if class == 3 {
        return base;
    }
    let [dry, wood, alpine, weight] = map.map(|v| f64::from(v) / 255.0);
    let dryness = (0.5 + 0.55 * (2.0 * dry - 1.0)).clamp(0.0, 1.0);
    let meadow = DVec3::new(0.80, 0.96, 1.10)
        .lerp(DVec3::new(1.22, 1.08, 1.24), smooth(0.0, 0.5, dryness))
        .lerp(DVec3::new(2.4, 1.15, 1.7), smooth(0.8, 1.0, dryness))
        .lerp(DVec3::new(1.3, 0.97, 2.0), 0.8 * alpine * weight);
    if class == 2 {
        return base * DVec3::ONE.lerp(meadow / meadow.y, 0.35);
    }
    base * meadow
        * DVec3::ONE.lerp(
            DVec3::new(0.8, 0.86, 0.92),
            smooth(0.45, 0.85, wood) * weight,
        )
}
