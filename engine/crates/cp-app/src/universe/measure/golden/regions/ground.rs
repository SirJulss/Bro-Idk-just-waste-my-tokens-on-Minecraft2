use super::{BodyId, Cave, DVec3, Failure, Json, Masks, View};
use crate::{scene::generators::CubeSource, universe::worlds::World};
use cp_core::{det, face::Face};
use std::collections::BTreeMap;

pub(super) fn ground(
    view: &View<'_>,
    body: &World,
    noon: bool,
    sun: DVec3,
    masks: &mut Masks,
    info: Json,
) -> Result<Json, Failure> {
    let info=info.with("ground_limit_m",128.).with("shadow_below",0.5)
        .with("horizon_elevation_deg",vec![Json::from(0),Json::from(3)])
        .with("zenith_radius_deg",2.)
        .with("shade_method","at noon, verify a leaf or log on the ray from the quarter-metre ground cell to the sun");
    let centre_x = masks.width as f64 * 0.5;
    let centre_y = masks.height as f64 * 0.5;
    if noon && view.frame.zenith.is_some() {
        let radius = det::tan(2f64.to_radians()) / view.pixel_step;
        for y in 0..masks.height {
            let dy = y as f64 + 0.5 - centre_y;
            if dy.abs() > radius {
                continue;
            }
            for x in 0..masks.width {
                let dx = x as f64 + 0.5 - centre_x;
                if dx * dx + dy * dy <= radius * radius {
                    masks.mark(y * masks.width + x, 3);
                }
            }
        }
    }
    let Some(depth) = view.frame.depth_m else {
        return Ok(info);
    };
    let CubeSource::Hills(hills) = &body.source else {
        return Err(Failure::new("G1 requires Home's tree palette"));
    };
    let palette = hills.palettes().faces[Face::PosZ.index()];
    let tree = [
        palette.leaves,
        palette.leaves_birch,
        palette.leaves_cherry,
        palette.leaves_spruce,
        palette.log,
        palette.log_birch,
        palette.log_cherry,
        palette.log_spruce,
    ];
    // Both surface fixtures are on the +Z chart. Use the actual level-zero
    // column top to exclude crowns, trunks and towers from the ground masks.
    let mut surface = BTreeMap::new();
    let mut shade = BTreeMap::new();
    let horizon = det::sin(3f64.to_radians());
    for (i, &z) in depth.iter().enumerate() {
        if z == 0. {
            if noon && (0.0..=horizon).contains(&view.ray(i).normalize().z) {
                masks.mark(i, 2);
            }
            continue;
        }
        if z > 128. || !view.accepts(i, body.id) || view.frame.ground.is_some_and(|g| !g[i]) {
            continue;
        }
        let Some(n) = view.normal(i) else {
            continue;
        };
        let p = view.eye + view.ray(i) * f64::from(z);
        let inside = p - n * 0.05;
        let key = (inside.x.floor() as i32, inside.y.floor() as i32);
        let top = *surface
            .entry(key)
            .or_insert_with(|| body.surface(Face::PosZ, inside.x, inside.y, 0.).z);
        if top <= body.cube.half_edge() + body.cube.sea_level {
            continue;
        }
        let diff = top - p.z;
        if !noon && n.z.abs() < 0.05 && (-0.05..=1.05).contains(&diff) {
            masks.mark(i, 2);
            masks.mark(i, 3);
            masks.note_riser(i, diff);
            continue;
        }
        if n.z < 0.98 || diff.abs() > 0.1 {
            continue;
        }
        if !noon {
            masks.mark(i, 3);
        }
        let Some(shadow) = view.frame.in_shadow(i) else {
            continue;
        };
        if noon && shadow {
            let key = ((4. * p.x).floor() as i32, (4. * p.y).floor() as i32);
            let tree_shade = shade.entry(key).or_insert_with(|| {
                let q = DVec3::new(
                    (f64::from(key.0) + 0.5) / 4.,
                    (f64::from(key.1) + 0.5) / 4.,
                    top + 0.02,
                );
                body.snapshot
                    .raycast(body.cube.body_to_lattice(q), sun, 48.)
                    .is_some_and(|hit| tree.contains(&hit.state))
            });
            if !*tree_shade {
                continue;
            }
        }
        masks.mark(i, usize::from(!shadow));
    }
    Ok(info)
}

pub(super) fn cave(view: &View<'_>, home: BodyId, cave: &Cave, masks: &mut Masks) {
    let Some(depth) = view.frame.depth_m else {
        return;
    };
    let local = |v: DVec3| DVec3::new(v.dot(cave.inward), v.dot(cave.right), v.dot(cave.up));
    let eye = local(view.eye - cave.mouth);
    let pool = DVec3::new(6.5, 0.5, Cave::floor(6) - 0.5);
    let half = DVec3::new(1., 1., 0.5);
    for (i, &z) in depth.iter().enumerate() {
        let ray = local(view.ray(i));
        if ray.x < 0. {
            // The local origin is the centre of the first metre-wide
            // column. Its exterior face is a half-metre farther out.
            let t = (-0.5 - eye.x) / ray.x;
            let p = eye + ray * t;
            if (z == 0. || f64::from(z) >= t)
                && (-2.5..1.5).contains(&p.y)
                && (Cave::floor(0)..Cave::floor(0) + 3.).contains(&p.z)
            {
                masks.mark(i, 1);
            }
        }
        if z == 0. || !view.accepts(i, home) {
            continue;
        }
        let Some(n) = view.normal(i) else {
            continue;
        };
        let p = eye + ray * f64::from(z);
        // Tunnel cells are centred at side indices -2..=1. The inner
        // faces of the rock are at -2.5 and +1.5. Exclude the vertical
        // one-metre floor riser at x=5.5 and any exposed side of the lava.
        let side = n.dot(cave.right);
        let column = (p.x + 0.5).floor() as i32;
        if !(0..20).contains(&column) || side.abs() < 0.98 {
            continue;
        }
        let wall = if side > 0. { -2.5 } else { 1.5 };
        let floor = Cave::floor(column);
        if (p.y - wall).abs() > 0.001 || !(floor..floor + 3.).contains(&p.z) {
            continue;
        }
        let closest = ((p - pool).abs() - half).max(DVec3::ZERO);
        if closest.length_squared() <= 16. {
            masks.mark(i, 0);
        }
    }
}
