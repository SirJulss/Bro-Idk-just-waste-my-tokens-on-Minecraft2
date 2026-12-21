//! A short scaffold carries a deep crown with a soft terminal shoot.
use super::*;

impl Habit {
    pub(super) fn birch(
        &self,
        seed: u64,
        size: f64,
        height: f64,
        radius: f64,
        leader: usize,
        mut points: Vec<DVec3>,
    ) -> Template {
        let mut rng = Rng::new(seed, hash_str("birch.forks"));
        // The lean starts well above the player's head. Each change of
        // direction includes the horizontal connecting block.
        let leader = leader.min((height * 0.54) as usize);
        let drift = (size * (1.7 + self.gnarl * rng.f64())).round();
        let mut nodes = Vec::with_capacity(leader + 10);
        for y in 0..=leader {
            let at = y as f64 / leader.max(1) as f64;
            let x = -(drift * det::clamp((at - 0.82) / 0.16, 0., 1.)).round();
            nodes.push(Node::new(
                DVec3::new(x, y as f64 + 0.5, 0.),
                y.saturating_sub(1),
            ));
        }
        // Keep the light field centred about the leaning leader.
        for p in &mut points {
            p.x += nodes[(p.y as usize).min(leader)].pos.x;
        }
        // The lowest fork sits near the foot of the crown. Save the lean
        // for the upper stem where the shoulders cover its horizontal steps.
        let first =
            (det::max(self.fork, 0.51 * height - 2.) as usize).min(leader.saturating_sub(2));
        let span = leader.saturating_sub(first + 3);
        let mut buds = Vec::with_capacity(4);
        for k in 0..4 {
            let start = first + (k * span + 1) / 3;
            if start + 2 <= leader {
                buds.push(Node::new(nodes[start].pos, start));
            }
        }
        let votes = attract(&buds, &mut points, self.influence, self.kill);
        let slope = det::tan(self.angle_deg * TAU / 360.);
        let reach = det::clamp((0.59 * radius).round(), 2., 3.);
        let mut tips = Vec::with_capacity(5);
        for (i, (bud, vote)) in buds.iter().zip(votes).enumerate() {
            // The low fans reach out on opposite sides of the bole.
            let (side, depth) = match i {
                0 => (reach, 1.),
                1 => (-reach, 1.),
                2 => (if vote.x < 0. { -2. } else { -1. }, -2.),
                _ => (2., if vote.z < 0. { -2. } else { -1. }),
            };
            let run = DVec3::new(side, 0., depth);
            let rise = det::clamp((slope * run.length()).round(), 1., 2.);
            // Share the first step up the bole. Starting horizontally
            // here used to leave a metre-wide cross under the crown.
            let foot = bud.pos + DVec3::Y + DVec3::X * side.signum();
            let end = bud.pos + run + DVec3::Y * rise;
            nodes.push(Node::new(foot, bud.parent + 1));
            nodes.push(Node::new(end, nodes.len() - 1));
            tips.push(nodes.len() - 1);
        }
        // The last flush grows from a short spur on the bent leader.
        let spur = nodes.len();
        nodes.push(Node::new(nodes[leader].pos + DVec3::Z, leader));
        tips.push(spur);
        count_pipes(&mut nodes);
        let (blocks, supports) = wood::raster(&nodes, 1, leader);
        let mut lumps = Vec::with_capacity(tips.len());
        for i in tips {
            let centre = nodes[i].pos;
            let width = self.lump * (1.55 + 0.61 * size);
            let radii = if i == spur {
                DVec3::new(
                    width * rng.range_f64(0.94, 1.05),
                    det::max(0.5, height - centre.y),
                    1.10 * width * rng.range_f64(0.94, 1.05),
                )
            } else if centre.z > 0. {
                DVec3::new(
                    det::max(1.5, 0.263 * height - reach),
                    0.17 * height,
                    det::min(1.88, 0.112 * height),
                )
            } else {
                DVec3::new(
                    det::clamp(0.232 * height - centre.x.abs(), 1.5, det::max(1.5, width)),
                    0.18 * height,
                    det::max(1.6, 0.282 * height + centre.z),
                )
            };
            let area = 2. * TAU * (radii.x * radii.y + radii.x * radii.z + radii.y * radii.z) / 3.;
            lumps.push(Lump {
                centre,
                radii,
                support: supports[i],
                seed: hash_combine(seed, i as u64),
                leaves: (area * self.leaves_per_m2).ceil() as u32,
                leader: i == spur,
            });
        }
        Template {
            buried: 0,
            blocks: blocks.into(),
            lumps: lumps.into(),
        }
    }
}
