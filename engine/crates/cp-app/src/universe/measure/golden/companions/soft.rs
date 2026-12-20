//! C25. The red and blue marker channels are constant inside each
//! protected tile. Only the green checkerboard may change under either blur.
use super::{Failure, Json, Path, Session};
use crate::universe::{MapFocus, MapState, ViewMode, frame::allows_haze};
use cp_render::post::{SoftPixel, SoftSettings, soft_reference};
use cp_render::voxel::light_frame::LightFrame;

pub(super) const SIZE: (u32, u32) = (32, 16);
const W: usize = SIZE.0 as usize;
const H: usize = SIZE.1 as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Case {
    Band,
    Haze,
    Map,
    Telescope,
}

impl Case {
    fn settings(self) -> SoftSettings {
        let mode = match self {
            Self::Band | Self::Haze => ViewMode::Eye,
            Self::Map => ViewMode::Map(MapState {
                focus: MapFocus::System,
                distance_m: 300_000.,
                yaw: 0.,
                pitch: 0.,
            }),
            Self::Telescope => ViewMode::Telescope(Default::default()),
        };
        SoftSettings {
            pre_exposure: 1.,
            band: self == Self::Band,
            haze: self != Self::Band && allows_haze(&mode),
            sharpen: false,
            scotopic: false,
            local_rod_weight: 0.,
        }
    }
    fn eligible(self, p: SoftPixel) -> bool {
        p.depth > 0.
            && match self {
                Self::Band => (1..=34).contains(&p.fade),
                Self::Haze => p.fade != 0 && (p.material_b & 15) == p.material_b >> 4,
                _ => false,
            }
    }
}

pub(super) fn fixture() -> Vec<SoftPixel> {
    let mut pixels = Vec::with_capacity(W * H);
    for y in 0..H {
        for x in 0..W {
            let pair = |level| if (x + y) % 2 == 0 { level } else { level + 17 };
            let (z, material_b, fade) = match x / 4 {
                0 => (0., 0x55, 0),
                1 => (0.25, 0x55, 255),
                2 => (0.25, 0x55, pair(3)),
                3 => (0.25, 0x55, pair(4)),
                4 => (0.25, 0x54, pair(4)),
                5 => (0.5, 0x54, pair(4)),
                6 => (0.5, 0x55, 255),
                _ => (0.5, 0x55, 0),
            };
            pixels.push(SoftPixel {
                scene: [
                    ((x / 4) % 2) as f32,
                    ((x + y) % 2) as f32,
                    (y / 8) as f32,
                    1.,
                ],
                // The two depth rows must also differ across diagonal
                // taps. A factor of 1/2 makes 0.5 and 0.25 coincide there.
                depth: if y < 8 { z } else { z * 0.25 },
                fade,
                material_b,
                aerial: [0.; 3],
            });
        }
    }
    pixels
}

pub(super) fn reference(pixels: &[SoftPixel], light: &LightFrame, case: Case) -> Vec<[f32; 4]> {
    let settings = case.settings();
    (0..pixels.len())
        .map(|i| {
            let patch = std::array::from_fn(|j| {
                let x = (i % W + j % 3).saturating_sub(1).min(W - 1);
                let y = (i / W + j / 3).saturating_sub(1).min(H - 1);
                pixels[y * W + x]
            });
            soft_reference(light, settings, &patch)
        })
        .collect()
}

#[derive(Default)]
pub(super) struct Report {
    pub eligible_changes: usize,
    pub protected_changes: usize,
    pub mixed: usize,
    eligible: usize,
    mask: Vec<[u8; 4]>,
}

impl Report {
    pub fn pass(&self, case: Case) -> bool {
        self.mixed == 0
            && self.protected_changes == 0
            && self.mask.len() == W * H
            && (self.eligible_changes > 0 || matches!(case, Case::Map | Case::Telescope))
    }
}

pub(super) fn compare(input: &[SoftPixel], output: &[[f32; 4]], case: Case) -> Report {
    let mut report = Report::default();
    for (&p, &q) in input.iter().zip(output) {
        let eligible = case.eligible(p);
        let change = q != p.scene;
        let mixed =
            q[0] != p.scene[0] || q[2] != p.scene[2] || q[3] != p.scene[3] || !q[1].is_finite();
        report.eligible += usize::from(eligible);
        report.eligible_changes += usize::from(eligible && change);
        report.protected_changes += usize::from(!eligible && change);
        report.mixed += usize::from(mixed);
        report.mask.push([
            u8::from(eligible) * 255,
            u8::from(change) * 255,
            u8::from(mixed) * 255,
            255,
        ]);
    }
    report
}

pub(super) fn setup_shader() -> String {
    include_str!("soft_setup.wgsl").to_owned()
}

mod gpu;

pub(in super::super) fn measure(session: &Session, path: &Path) -> Result<Json, Failure> {
    let mut settings = session.renderer.render_settings();
    // Haze is isolated and deliberately enabled even on tiers whose menu default is off.
    settings.haze_blur = true;
    let light = LightFrame::new(settings, SIZE, 0, None).map_err(Failure::new)?;
    let pixels = fixture();
    let mut fixture = gpu::Fixture::new(&session.gpu, &pixels, &light)?;
    let input = super::artifact(path, ".c25.input.bin", &gpu::data(&pixels))?;
    let mut reports = Vec::new();
    let mut passed = true;
    for case in [Case::Band, Case::Haze, Case::Map, Case::Telescope] {
        let bytes = fixture.run(&session.gpu, case)?;
        let output = gpu::decode(&bytes)?;
        let report = compare(&pixels, &output, case);
        let reference = reference(&pixels, &light, case);
        let max_error = reference
            .iter()
            .flatten()
            .zip(output.iter().flatten())
            .map(|(a, b)| (a - b).abs())
            .fold(0., cp_core::det::max);
        let rgba: Vec<_> = report.mask.iter().flatten().copied().collect();
        let mask = crate::image::encode_rgba(SIZE.0, SIZE.1, &rgba).map_err(Failure::new)?;
        let stem = format!(".c25.{case:?}").to_ascii_lowercase();
        let mask = super::artifact(path, &format!("{stem}.png"), &mask)?;
        let result = super::artifact(path, &format!("{stem}.rgba16f"), &bytes)?;
        passed &= report.pass(case);
        reports.push(
            Json::object()
                .with("case", format!("{case:?}"))
                .with(
                    "status",
                    if report.pass(case) {
                        "passed"
                    } else {
                        "failed"
                    },
                )
                .with("mask_png", mask)
                .with("output", result)
                .with("samples", report.mask.len())
                .with("eligible", report.eligible)
                .with("eligible_changes", report.eligible_changes)
                .with("protected_changes", report.protected_changes)
                .with("mixed", report.mixed)
                .with("cpu_reference_max_error", max_error),
        );
    }
    Ok(Json::object()
        .with("status", if passed { "passed" } else { "failed" })
        .with("input", input)
        .with("width", SIZE.0)
        .with("height", SIZE.1)
        .with(
            "input_format",
            "row-major f32le RGBA, reversed Z, fade byte, packed material B, grey T",
        )
        .with(
            "mask_format",
            "R eligible, G changed, B protected marker mixed",
        )
        .with("output_format", "row-major RGBA16Float before tonemapping")
        .with("cases", reports))
}
