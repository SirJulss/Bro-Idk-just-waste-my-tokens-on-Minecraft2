//! Catalogue stars in galaxy axes and a reusable table of blackbody colours.
use crate::{HOME_SYSTEM_ID, StarCatalogue, blackbody_color, star_magnitude_v};
use cp_core::{det, frames::GalaxyPos, ids::SystemId, math::DVec3};

#[derive(Clone, Debug)]
/// Chromaticities sampled at 256 log-spaced temperatures from 1,000 to 50,000 K.
pub struct ColorLut {
    samples: [DVec3; 256],
}
impl Default for ColorLut {
    fn default() -> Self {
        Self::new()
    }
}
impl ColorLut {
    pub fn new() -> Self {
        Self {
            samples: core::array::from_fn(|i| {
                let rgb = blackbody_color(1000.0 * det::exp(det::ln(50.0) * i as f64 / 255.0));
                rgb / rgb.element_sum()
            }),
        }
    }
    /// Linear RGB with the brightest channel equal to one, looked up in log temperature.
    pub fn color(&self, temperature: f64) -> DVec3 {
        if !(1000.0..=50_000.0).contains(&temperature) {
            return blackbody_color(temperature);
        }
        let x = det::clamp(
            det::ln(temperature / 1000.0) * (255.0 / det::ln(50.0)),
            0.0,
            255.0,
        );
        let i = (x as usize).min(254);
        let rgb = self.samples[i].lerp(self.samples[i + 1], x - i as f64);
        rgb / det::max(rgb.x, det::max(rgb.y, rgb.z))
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
/// An apparent catalogue star, with galaxy-axis direction and physical distance (m).
pub struct SkyStar {
    pub id: SystemId,
    pub direction: DVec3,
    pub distance: f64,
    pub magnitude: f64,
    pub color: [f32; 3],
}
impl StarCatalogue {
    /// Nearby telescope catalogue plus naked-eye stars from the 50–150 pc shell (L7).
    /// Both populations come from the same visitable cells. The outer shell contributes
    /// only stars that reach magnitude 6.5 at the observer's actual position.
    pub fn observed_sky(
        &self,
        observer: &GalaxyPos,
        magnitude_limit: f64,
        lut: &ColorLut,
    ) -> Vec<SkyStar> {
        use crate::catalogue::{
            CELL_SECTOR_BITS, CELL_SIZE, MAX_QUERY_RADIUS, NAKED_EYE_LIMIT, OBSERVED_RADIUS,
            cell_of,
        };
        let mut sky = self.sky_stars(observer, MAX_QUERY_RADIUS, magnitude_limit, lut);
        let outer = OBSERVED_RADIUS;
        let low = cell_of(&observer.offset(DVec3::splat(-outer)));
        let high = cell_of(&observer.offset(DVec3::splat(outer)));
        let inner2 = MAX_QUERY_RADIUS * MAX_QUERY_RADIUS;
        let outer2 = outer * outer;
        for x in low[0]..=high[0] {
            for y in low[1]..=high[1] {
                for z in low[2]..=high[2] {
                    let cell = [x, y, z];
                    let centre = GalaxyPos {
                        sector: cell.map(|v| v << CELL_SECTOR_BITS),
                        local: DVec3::ZERO,
                    };
                    let half = DVec3::splat(CELL_SIZE * 0.5);
                    let offset = (GalaxyPos::delta(observer, &centre) + half).abs();
                    if (offset - half).max(DVec3::ZERO).length_squared() > outer2
                        || (offset + half).length_squared() <= inner2
                    {
                        continue;
                    }
                    for star in self.cell_stars(cell) {
                        let delta = GalaxyPos::delta(observer, &star.position);
                        let d2 = delta.length_squared();
                        if d2 <= inner2 || d2 > outer2 || star.id == HOME_SYSTEM_ID {
                            continue;
                        }
                        let distance = d2.sqrt();
                        let magnitude = star_magnitude_v(&star, distance);
                        if magnitude <= det::min(magnitude_limit, NAKED_EYE_LIMIT) {
                            sky.push(SkyStar {
                                id: star.id,
                                direction: delta / distance,
                                distance,
                                magnitude,
                                color: lut.color(star.temperature).as_vec3().to_array(),
                            });
                        }
                    }
                }
            }
        }
        sky.sort_by(|a, b| a.magnitude.total_cmp(&b.magnitude).then(a.id.cmp(&b.id)));
        sky
    }
    /// All stars through the limiting V magnitude, brightest first, ties by system ID.
    pub fn sky_stars(
        &self,
        observer: &GalaxyPos,
        radius: f64,
        magnitude_limit: f64,
        lut: &ColorLut,
    ) -> Vec<SkyStar> {
        let mut stars: Vec<_> = self
            .stars_within(observer, radius)
            .into_iter()
            .filter(|s| s.id != HOME_SYSTEM_ID)
            .filter_map(|s| {
                let delta = GalaxyPos::delta(observer, &s.position);
                let distance = delta.length();
                let magnitude = star_magnitude_v(&s, distance);
                (distance > 0.0 && magnitude <= magnitude_limit).then(|| SkyStar {
                    id: s.id,
                    direction: delta / distance,
                    distance,
                    magnitude,
                    color: lut.color(s.temperature).as_vec3().to_array(),
                })
            })
            .collect();
        stars.sort_by(|a, b| a.magnitude.total_cmp(&b.magnitude).then(a.id.cmp(&b.id)));
        stars
    }
}

#[cfg(test)]
mod tests;
