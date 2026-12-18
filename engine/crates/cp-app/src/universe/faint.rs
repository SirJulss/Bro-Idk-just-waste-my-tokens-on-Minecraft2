//! The telescope's faint stars (beauty round 1, action 7): [`cp_universe::FaintSky`] generated for
//! the eyepiece's cone off the frame thread, and shown a fixed number of frames after the cone
//! first needs them, so the content and the frame of their appearance are the same in every run
//! (U23). The eye and the map never show them.
use cp_core::math::DVec3;
use cp_render::sky::{MAG_ZERO_FLUX, StarVertex};
use cp_universe::{ColorLut, FaintSky, HOME_POSITION, HOME_SYSTEM_SEED, PARSEC, StarCatalogue};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;

/// The widest eyepiece (degrees) that shows the faint stars. The 20° finder keeps the catalogue
/// alone: its 300 square degrees would hold up to a million stars of the population.
pub(super) const FAINT_EYEPIECE_DEG: f64 = 3.5;
/// Frames from the request of a cone to the frame that shows its stars. The generation runs off
/// the frame thread meanwhile (a 3.5° cone takes some 10 ms, the first one 30 ms more for the
/// population sample); the frame thread waits only when it runs late.
const DELAY: u64 = 4;
/// How far the generated cone reaches beyond the eyepiece: a third of its radius plus 0.2°, so
/// tracking and small slews keep the stars without a new generation.
const MARGIN_RAD: f64 = 0.2 * std::f64::consts::PI / 180.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Cone {
    axis: DVec3,
    half_angle: f64,
}
impl Cone {
    fn covers(&self, axis: DVec3, half_angle: f64) -> bool {
        self.axis.angle_between(axis) + half_angle <= self.half_angle
    }
}

struct Pending {
    cone: Cone,
    due: u64,
    worker: JoinHandle<Vec<StarVertex>>,
}

/// The faint stars of the frames shown so far.
#[derive(Default)]
pub(super) struct FaintField {
    sky: Arc<OnceLock<(FaintSky, ColorLut)>>,
    frame: u64,
    shown: Option<Cone>,
    pending: Option<Pending>,
}

impl FaintField {
    /// One frame. `view` is the eyepiece's axis in galaxy axes and its radius (radians), or
    /// `None` outside a telescope eyepiece of at most [`FAINT_EYEPIECE_DEG`]. Returns the stars
    /// to show when they change; an empty list removes them.
    pub(super) fn update(&mut self, view: Option<(DVec3, f64)>) -> Option<Vec<StarVertex>> {
        self.frame += 1;
        let Some((axis, half_angle)) = view else {
            // A running worker finishes on its own.
            self.pending = None;
            return self.shown.take().map(|_| Vec::new());
        };
        if self.shown.is_some_and(|c| c.covers(axis, half_angle)) {
            self.pending = None;
            return None;
        }
        if !self
            .pending
            .as_ref()
            .is_some_and(|p| p.cone.covers(axis, half_angle))
        {
            let cone = Cone {
                axis,
                half_angle: half_angle * 4.0 / 3.0 + MARGIN_RAD,
            };
            let sky = Arc::clone(&self.sky);
            let worker = std::thread::Builder::new()
                .name("faint stars".into())
                .spawn(move || vertices(&sky, cone));
            self.pending = match worker {
                Ok(worker) => Some(Pending {
                    cone,
                    due: self.frame + DELAY,
                    worker,
                }),
                Err(_) => None,
            };
        }
        if self.pending.as_ref()?.due > self.frame {
            return None;
        }
        let done = self.pending.take()?;
        self.shown = Some(done.cone);
        // A failed worker shows no faint stars.
        Some(done.worker.join().unwrap_or_default())
    }
}

/// The faint stars of `cone` as catalogue vertices: home-relative offsets in galaxy axes and the
/// catalogue's flux law.
fn vertices(sky: &OnceLock<(FaintSky, ColorLut)>, cone: Cone) -> Vec<StarVertex> {
    let (sky, lut) = sky.get_or_init(|| {
        (
            FaintSky::new(&StarCatalogue::new(HOME_SYSTEM_SEED), &HOME_POSITION),
            ColorLut::new(),
        )
    });
    FaintSky::cone(cone.axis, cone.half_angle)
        .into_iter()
        .flat_map(|cell| sky.stars(cell))
        .map(|s| StarVertex {
            offset_pc: (s.direction * (s.distance / PARSEC)).as_vec3().to_array(),
            flux_rgb: s
                .color(lut)
                .map(|c| c * MAG_ZERO_FLUX * 10f32.powf(-0.4 * s.magnitude as f32)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stars of a cone appear exactly DELAY frames after it is first needed, stay while the
    /// eyepiece moves inside the generated cone, and leave with the eyepiece.
    #[test]
    fn the_stars_appear_a_fixed_number_of_frames_after_their_cone() {
        let mut field = FaintField::default();
        let axis = DVec3::new(-0.55, -0.76, 0.34).normalize();
        let radius = 0.5_f64.to_radians();
        let mut shown = None;
        for frame in 1..=DELAY + 2 {
            let update = field.update(Some((axis, radius)));
            if frame == DELAY + 1 {
                shown = update;
            } else {
                assert!(update.is_none(), "frame {frame}");
            }
        }
        let stars = shown.expect("the cone's stars");
        assert!(stars.len() > 100, "{}", stars.len());
        // A slew of 0.1° stays inside the generated cone.
        let slewed = (axis + axis.any_orthonormal_vector() * 0.1_f64.to_radians()).normalize();
        assert!(field.update(Some((slewed, radius))).is_none());
        // The same cone gives the same stars in another run.
        let mut again = FaintField::default();
        let mut repeat = None;
        for _ in 0..=DELAY {
            if let Some(stars) = again.update(Some((axis, radius))) {
                repeat = Some(stars);
            }
        }
        let bits = |v: &[StarVertex]| {
            v.iter()
                .flat_map(|s| s.offset_pc.into_iter().chain(s.flux_rgb))
                .map(f32::to_bits)
                .collect::<Vec<_>>()
        };
        assert_eq!(bits(&stars), bits(&repeat.expect("the cone's stars")));
        // Leaving the eyepiece removes them once.
        assert_eq!(field.update(None).map(|v| v.len()), Some(0));
        assert!(field.update(None).is_none());
    }
}
