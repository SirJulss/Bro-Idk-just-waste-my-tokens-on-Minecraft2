//! A single unrotated template, real metre logs, and the same crown batch as
//! the forest edge. The flat source is installed before stream registration.
use super::*;
use crate::universe::{
    clouds::Ceiling,
    options::{TreeLight, TreeSolo},
};
use cp_core::math::Vec3;
use cp_universe::SystemDef;
use cp_worldgen::{CubeFlatSource, growth::Pose};

#[cfg(test)]
mod tests;

pub(super) fn specimen(lib: &Library, spec: TreeSolo) -> Result<Tree<'_>, Failure> {
    let autumn = spec.species == "autumn";
    let key = if autumn { "birch" } else { spec.species };
    let (kind, species) = lib
        .rules
        .trees
        .iter()
        .enumerate()
        .find(|(_, s)| s.key == key)
        .ok_or_else(|| failure("missing tree-solo species"))?;
    let tree = lib.templates[kind]
        .get(spec.template)
        .ok_or_else(|| failure("missing tree-solo template"))?;
    Ok(Tree {
        tree,
        species,
        root: -Vec3::Y * tree.buried as f32,
        pose: Pose::default(),
        colour: species.colours[0],
        autumn: autumn.then_some(lib.rules.autumn[0]),
    })
}

pub(super) fn logs(tree: &Tree<'_>, origin: IVec3, palette: TerrainPalette) -> Vec<CellEdit> {
    let state = match tree.species.key.as_str() {
        "birch" => palette.log_birch,
        "cherry" => palette.log_cherry,
        "spruce" => palette.log_spruce,
        _ => palette.log,
    };
    tree.tree
        .blocks
        .iter()
        .map(|&block| CellEdit {
            cell: origin + lattice(tree.root.as_ivec3() + tree.pose.cell(block)),
            state,
        })
        .collect()
}

fn epoch(light: TreeLight) -> SimTime {
    // Same noon as under-crown. At the second epoch the sun hangs low in the west.
    SimTime::at(Tick(if light == TreeLight::Evening {
        145_000
    } else {
        53_814
    }))
}

/// Use actual cloud fields. Both sunny exposures share one clearing. For
/// overcast, keep the same noon and find a bank that shades the specimen.
pub(super) fn site(
    sys: &SystemDef,
    home: BodyId,
    cube: &CubeDef,
    sky: &Ceiling,
    light: TreeLight,
) -> IVec3 {
    let g = sys.gravity(home);
    let frames = [TreeLight::Noon, TreeLight::Evening].map(|l| sys.frames_at(epoch(l)));
    let mut best = (f64::NEG_INFINITY, IVec3::ZERO);
    for y in -12..=12 {
        for x in -12..=12 {
            let p = DVec3::new(
                f64::from(x * 512) + 0.5,
                f64::from(y * 512) + 0.5,
                cube.half_edge() + CubeFlatSource::SURFACE_M,
            );
            let alt = g.altitude(p);
            let up = g.up(p);
            let sun = |i: usize| {
                let dir = sys.insolation(&frames[i], home, p).direction;
                let direct = sky.eyepiece(g, p, alt, dir);
                let region = sky.through(p, up, alt, dir);
                direct + region
            };
            let overhead = sky.at(p, up, alt)[1];
            let score = if light == TreeLight::Overcast {
                -sun(0) - overhead
            } else {
                sun(0).min(sun(1)) + overhead
            };
            if score > best.0 {
                best = (score, cube.voxel_at(p));
            }
        }
    }
    best.1
}

/// Horizontal distance from the root column centre. Frame the full height at
/// 12 m and closer detail at 5 m. From 25 m outward keep a fixed lens.
pub(super) fn orbit(
    home: BodyId,
    foot: DVec3,
    tree: &Tree<'_>,
    spec: TreeSolo,
) -> (RouteSample, Vec3) {
    let (s, c) = spec.angle.to_radians().sin_cos();
    let along = DVec3::new(c, s, 0.);
    let distance = spec.distance;
    let offset = DVec3::Z * 1.7 - along * distance;
    let top = tree
        .tree
        .lumps
        .iter()
        .map(|l| l.centre.y + l.radii.y)
        .fold(0., f64::max)
        - f64::from(tree.burial());
    let bottom = (-1.7_f64).atan2(distance);
    let tip = (top - 1.7).atan2(distance);
    let (pitch, lens) = if distance <= 3. {
        ((top * 0.55 - 1.7).atan2(distance), 78_f64.to_radians())
    } else if distance < 10. {
        ((top * 0.43 - 1.7).atan2(distance), 65_f64.to_radians())
    } else {
        let frame_at = distance.min(25.);
        let span = (top - 1.7).atan2(frame_at) - (-1.7_f64).atan2(frame_at);
        let lens = (1.25 * span).clamp(42_f64.to_radians(), 100_f64.to_radians());
        (0.5 * (bottom + tip), lens)
    };
    let mut view = camera(
        RefFrame::Body(home),
        foot + offset,
        along * pitch.cos() + DVec3::Z * pitch.sin(),
        DVec3::Z,
    );
    view.fov_y = lens;
    let sample = RouteSample {
        time: epoch(spec.light),
        camera: view,
        view: ViewMode::Eye,
        // Beyond the metre floor, keep the edited wood resident independently
        // of the camera. This tests the same isolated crown at long range.
        observer: (distance > 240.).then(|| {
            camera(
                RefFrame::Body(home),
                foot + DVec3::Z * (top + 1.),
                along,
                DVec3::Z,
            )
        }),
    };
    (sample, DVec3::new(-offset.y, offset.z, -offset.x).as_vec3())
}
