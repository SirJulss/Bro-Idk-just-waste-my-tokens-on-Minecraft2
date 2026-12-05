use super::{UniverseCamera, UniverseScene};
use cp_render::overlay::{Overlay, OverlayColor};
pub(super) fn panel(s: &UniverseScene, c: UniverseCamera, alt: f64, warp: u32) -> Overlay {
    let mut hud = Overlay::new();
    let mut lines = vec![
        format!(
            "F {:?} | {:.1} m | {:.1} m/s | {:.2} deg | x{warp}",
            c.frame,
            alt,
            c.velocity.length(),
            c.fov_y.to_degrees()
        ),
        format!(
            "{} Sterne | {} Punkte",
            s.stats().stars_drawn,
            s.stats().points_drawn
        ),
    ];
    for row in &s.stats().grids {
        if let cp_core::ids::GridId::Body(b) = row.grid {
            lines.push(format!(
                "{}  {} / {}",
                s.system().body(b).display_name,
                row.resident,
                row.in_frustum
            ));
        }
    }
    let refs = lines.iter().map(String::as_str).collect::<Vec<_>>();
    hud.text_panel(8, 8, 1, &refs, OverlayColor::WHITE, OverlayColor::BLACK);
    hud
}
