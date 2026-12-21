//! Shared E5 per-frame values. The cameras and radiometry stay in E4's GpuFrame.

use crate::debug_view::E5DebugView;
use crate::settings::{Penumbra, RenderSettings};
use bytemuck::{Pod, Zeroable};

/// Per-frame uniform of E5. Fields are 16-byte WGSL vectors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[repr(C, align(16))]
pub struct LightFrame {
    /// Render width and height, output width and height in pixels.
    pub sizes: [u32; 4],
    /// Frame index (low, high), E5 debug number (0 for none), live perception (0 or 1).
    pub frame: [u32; 4],
    /// Cascade count, side in texels, far update interval in frames, penumbra (0 fixed, 1 blocker, 2 PCSS).
    pub shadows: [u32; 4],
    /// Contact steps, GTAO directions, GTAO divisor, clipmap levels.
    pub ambient: [u32; 4],
    /// Froxel grid in xyz, clipmap level side in cells.
    pub volume: [u32; 4],
    /// Limb steps, resolution divisor, emission strength and ray range (f32 bits).
    pub limb: [u32; 4],
    /// E5 flags (bit 0 enabled, bit 1 half-size diffuse), cloud layer, bloom and haze blur.
    pub features: [u32; 4],
    /// Shadow and contact ranges in metres, effective render scale and its reciprocal.
    pub ranges: [f32; 4],
}

impl LightFrame {
    /// Build a physical frame. Only live images opt into perception via [`Self::with_live`].
    /// The caller supplies the effective settings after governors and view restrictions.
    ///
    /// # Errors
    /// Invalid settings or output size, or an E5 debug selection on the E4 path.
    pub fn new(
        settings: RenderSettings,
        output: (u32, u32),
        frame_index: u64,
        debug: Option<E5DebugView>,
    ) -> Result<Self, &'static str> {
        settings.validate()?;
        let (width, height) = settings.render_size(output)?;
        let (p, q) = settings.scale_ratio()?;
        let scale = p as f32 / q as f32;
        let enabled = settings.tier.is_some();
        if !enabled && debug.is_some() {
            return Err("E5 debug view requires an E5 tier");
        }
        let penumbra = match settings.penumbra {
            Penumbra::Fixed => 0,
            Penumbra::Blocker => 1,
            Penumbra::Pcss => 2,
        };
        let [x, y, z] = settings.froxels;
        // A disabled effect may retain the last custom distances in the settings.
        // Do not upload stale or non-finite ranges when its work is turned off.
        let range = |count, value| if count == 0 { 0. } else { value };
        Ok(Self {
            sizes: [width, height, output.0, output.1],
            frame: [
                frame_index as u32,
                (frame_index >> 32) as u32,
                debug.map_or(0, E5DebugView::shader_value),
                0,
            ],
            shadows: [
                settings.cascades,
                settings.shadow_size,
                settings.far_cascade_period,
                penumbra,
            ],
            ambient: [
                settings.contact_steps,
                settings.gtao_directions,
                if settings.gtao_half { 2 } else { 1 },
                settings.clipmap_levels,
            ],
            volume: [x, y, z, settings.clipmap_size],
            limb: [settings.limb_steps, settings.limb_divisor, 0, 0],
            features: [
                u32::from(enabled),
                u32::from(settings.clouds),
                u32::from(settings.bloom),
                u32::from(settings.haze_blur),
            ],
            ranges: [
                range(settings.cascades, settings.shadow_range_m),
                range(settings.contact_steps, settings.contact_range_m),
                scale,
                scale.recip(),
            ],
        })
    }

    /// Enable or disable live-only exposure and perception terms (LICHT I3).
    /// The E4 path never sets this flag.
    #[must_use]
    pub fn with_live(mut self, live: bool) -> Self {
        self.frame[3] = u32::from(live && self.features[0] != 0);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Tier;
    use crate::shader::{ShaderFile, ShaderLibrary, ShaderTarget};
    use std::mem::offset_of;
    use wgpu::naga;

    #[test]
    fn leaf_floor_rejection_covers_only_impossible_donors() {
        use cp_core::{face::Face, math::Vec3};

        for face in Face::ALL {
            let up = face.normal().as_vec3();
            let across = Vec3::AXES[face.u_axis()];
            for h in [3.999_999_8_f32, 4., 4.1, 16., 40.] {
                let point = h * up + 8. * across;
                for normal in [-up, across, -across] {
                    if normal.dot(-point) > 0. && up.dot(point) < 4. {
                        continue;
                    }
                    for drop in [0., 0.5, 1_f32.next_down()] {
                        let first = point + across - up * drop;
                        for k in 0..4 {
                            let aim = first - up * (k as f32);
                            assert!(normal.dot(-point) <= 0. || up.dot(-aim) <= 0.);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn e5_floor_search_resolves_geometry_before_a_single_secondary_shadow() {
        use naga::{Block, Module, Statement as Stmt};
        fn inspect(module: &Module, block: &Block, searching: bool, found: &mut [usize; 4]) {
            for statement in block.iter() {
                match statement {
                    Stmt::If { accept, reject, .. } => {
                        inspect(module, accept, searching, found);
                        inspect(module, reject, searching, found);
                    }
                    Stmt::Block(body) => inspect(module, body, searching, found),
                    Stmt::Loop {
                        body, continuing, ..
                    } => {
                        found[0] += 1;
                        inspect(module, body, true, found);
                        inspect(module, continuing, true, found);
                    }
                    Stmt::Call { function, .. } => {
                        match module.functions[*function].name.as_deref() {
                            Some("e5_floor_match") => {
                                assert!(searching);
                                found[1] += 1;
                            }
                            Some("e5_floor_factor") => {
                                assert!(!searching);
                                found[2] += 1;
                            }
                            Some("e5_donor_visibility") => {
                                assert!(!searching);
                                assert_eq!(found[1], 1);
                                found[3] += 1;
                            }
                            Some("e5_shadow_visibility" | "e5_shadow_one") => {
                                panic!("duplicate direct filter")
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
        let shader = ShaderLibrary::builtin()
            .validate("voxel/lighting_e5.wgsl", &ShaderTarget::baseline())
            .unwrap();
        let module = &shader.module;
        let (_, f) = module
            .functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some("e5_ground_return"))
            .unwrap();
        let mut found = [0; 4];
        inspect(module, &f.body, false, &mut found);
        assert_eq!(found, [1; 4]);
    }

    #[test]
    fn e5_floor_factors_integrate_a_finite_patch_for_walls_and_undersides() {
        use cp_core::det;
        use std::f64::consts::PI;
        // Independent quadrature of cos(receiver)*cos(floor)/(pi*r^2)
        // on the disk cut by a four-metre sphere, after azimuth integration.
        for height in [0.125_f64, 0.75, 1., 2.2, 3., 3.99, 4.] {
            let radius = (16. - height * height).sqrt();
            let dr = radius / 4096.;
            let (mut wall, mut down) = (0., 0.);
            for i in 0..4096 {
                let r = dr * (f64::from(i) + 0.5);
                let d2 = r * r + height * height;
                let ring = 2. * r * height * dr / (d2 * d2);
                wall += ring * r / PI;
                down += ring * height;
            }
            let s = height / 4.;
            let area = 1. - s * s;
            assert!((wall - (det::acos(s) - s * area.sqrt()) / PI).abs() < 1e-5);
            assert!((down - area).abs() < 1e-5);
        }
    }

    #[test]
    fn e5_floor_search_rejects_grazing_misses_and_finds_lower_integer_planes() {
        use cp_core::math::DVec3;
        // Project each candidate from the eye onto an actual horizontal
        // floor. At grazing angles a neighbouring pixel can miss by metres.
        let hit = |height: f64, down: bool, eye: DVec3, jitter: f64| {
            let offset = if down { DVec3::ZERO } else { DVec3::X };
            let point = height * DVec3::Z;
            (0..4).find(|&k| {
                let drop = height.fract() + f64::from(k);
                let aim = point + offset - drop * DVec3::Z;
                let ray = aim - eye + DVec3::Z * jitter;
                if drop <= 0. || ray.z >= 0. || eye.z <= 0. {
                    return false;
                }
                let floor = eye - ray * (eye.z / ray.z);
                floor.distance_squared(aim) <= 0.25
                    && (floor.z - aim.z).abs() <= 0.05
                    && floor.distance_squared(point) < 16.
            })
        };
        let eye = DVec3::new(12., 0., 1.7);
        assert_eq!(hit(0.1, false, eye, 0.), Some(0));
        assert_eq!(hit(2.2, false, eye, 0.), Some(2));
        assert_eq!(hit(3., true, DVec3::Z, 0.), Some(3));
        assert_eq!(hit(0., false, eye, 0.), None);
        assert_eq!(hit(4., true, eye, 0.), None);
        assert_eq!(hit(0.3, false, DVec3::new(30., 0., 0.1), 0.01), None);
    }

    #[test]
    fn e5_receivers_do_not_reapply_screen_space_crown_shadows() {
        use naga::{Block, Expression as Expr, Function, Handle, Module, Statement as Stmt};
        // Inspect the validated program. The four E4 estimators must still be called,
        // but only under a branch that tests the receiver's E5 flag explicitly.
        fn enabled(module: &Module, f: &Function, id: Handle<Expr>) -> bool {
            let Expr::Load { pointer } = f.expressions[id] else {
                return false;
            };
            let Expr::AccessIndex { base, index } = f.expressions[pointer] else {
                return false;
            };
            let Expr::GlobalVariable(h) = f.expressions[base] else {
                return false;
            };
            let var = &module.global_variables[h];
            let naga::TypeInner::Struct { members, .. } = &module.types[var.ty].inner else {
                return false;
            };
            var.name.as_deref() == Some("receiver")
                && members[index as usize].name.as_deref() == Some("enabled")
        }
        fn inspect(
            module: &Module,
            f: &Function,
            body: &Block,
            legacy: bool,
            found: &mut [usize; 4],
        ) {
            for statement in body.iter() {
                match *statement {
                    Stmt::If {
                        condition,
                        ref accept,
                        ref reject,
                    } => {
                        let negated = matches!(f.expressions[condition], Expr::Unary {
                            op: naga::UnaryOperator::LogicalNot, expr
                        } if enabled(module, f, expr));
                        inspect(module, f, accept, legacy || negated, found);
                        inspect(
                            module,
                            f,
                            reject,
                            legacy || enabled(module, f, condition),
                            found,
                        );
                    }
                    Stmt::Block(ref block) => inspect(module, f, block, legacy, found),
                    Stmt::Call { function, .. } => {
                        let name = module.functions[function]
                            .name
                            .as_deref()
                            .unwrap_or_default();
                        let old = [
                            "behind_leaves",
                            "sun_visibility",
                            "sun_fleck",
                            "crown_openness",
                        ];
                        if let Some(i) = old.iter().position(|v| *v == name) {
                            assert!(legacy, "{name} still reachable from E5");
                            found[i] += 1;
                        }
                    }
                    _ => {}
                }
            }
        }
        let shader = ShaderLibrary::builtin()
            .validate("voxel/lighting_e5.wgsl", &ShaderTarget::baseline())
            .unwrap();
        let module = &shader.module;
        let (_, f) = module
            .functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some("shade_voxel"))
            .unwrap();
        let mut found = [0; 4];
        inspect(module, f, &f.body, false, &mut found);
        assert_eq!(found, [1; 4]);
    }

    #[test]
    fn e5_uniform_matches_wgsl_in_size_offsets_and_scalar_types() {
        let files = [
            *ShaderLibrary::builtin()
                .file("voxel/light_frame.wgsl")
                .unwrap(),
            ShaderFile::new(
                "probe.wgsl",
                "#include \"voxel/light_frame.wgsl\"\n@group(0) @binding(0) var<uniform> light_frame: LightFrame;\n",
            ),
        ];
        let shader = ShaderLibrary::new(Vec::leak(files.to_vec()))
            .validate("probe.wgsl", &ShaderTarget::baseline())
            .unwrap();
        let module = &shader.module;
        let (_, ty) = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("LightFrame"))
            .unwrap();
        let naga::TypeInner::Struct { members, span } = &ty.inner else {
            panic!("expected LightFrame struct")
        };
        assert_eq!(
            (
                *span as usize,
                size_of::<LightFrame>(),
                align_of::<LightFrame>()
            ),
            (128, 128, 16)
        );
        let fields = [
            ("sizes", offset_of!(LightFrame, sizes)),
            ("frame", offset_of!(LightFrame, frame)),
            ("shadows", offset_of!(LightFrame, shadows)),
            ("ambient", offset_of!(LightFrame, ambient)),
            ("volume", offset_of!(LightFrame, volume)),
            ("limb", offset_of!(LightFrame, limb)),
            ("features", offset_of!(LightFrame, features)),
            ("ranges", offset_of!(LightFrame, ranges)),
        ];
        assert_eq!(members.len(), fields.len());
        for (member, (name, offset)) in members.iter().zip(fields) {
            assert_eq!(member.name.as_deref(), Some(name));
            assert_eq!(member.offset as usize, offset);
            let scalar = if name == "ranges" {
                naga::Scalar::F32
            } else {
                naga::Scalar::U32
            };
            assert_eq!(
                module.types[member.ty].inner,
                naga::TypeInner::Vector {
                    size: naga::VectorSize::Quad,
                    scalar
                }
            );
        }
    }

    #[test]
    fn e5_uniform_encodes_effective_scale_shader_options_and_explicit_perception() {
        let s = RenderSettings {
            tier: Some(Tier::High),
            render_scale: 0.85,
            cascades: 3,
            shadow_size: 2048,
            shadow_range_m: 384.,
            far_cascade_period: 2,
            penumbra: Penumbra::Blocker,
            contact_steps: 16,
            contact_range_m: 50.,
            gtao_directions: 4,
            gtao_half: true,
            clipmap_size: 128,
            clipmap_levels: 4,
            froxels: [160, 90, 64],
            limb_steps: 48,
            limb_divisor: 2,
            bloom: true,
            clouds: true,
            haze_blur: true,
            ..Default::default()
        };
        let frame =
            LightFrame::new(s, (1921, 1081), (2 << 32) + 77, Some(E5DebugView::Aerial)).unwrap();
        assert_eq!(frame.sizes, [1633, 919, 1921, 1081]);
        assert_eq!(frame.frame, [77, 2, 21, 0]);
        assert_eq!(frame.shadows, [3, 2048, 2, 1]);
        assert_eq!(frame.ambient, [16, 4, 2, 4]);
        assert_eq!(frame.volume, [160, 90, 64, 128]);
        assert_eq!(frame.limb, [48, 2, 0, 0]);
        assert_eq!(frame.features, [1, 1, 1, 1]);
        assert_eq!(frame.ranges, [384., 50., 0.85, 1. / 0.85]);
        assert_eq!(frame.with_live(true).frame, [77, 2, 21, 1]);
        assert_eq!(frame.with_live(true).with_live(false), frame);
        assert_eq!(bytemuck::bytes_of(&frame).len(), 128);
    }

    #[test]
    fn e5_uniform_rejects_bad_extents_and_keeps_e4_inert() {
        let e4 = RenderSettings::default();
        assert!(LightFrame::new(e4, (0, 1), 0, None).is_err());
        assert!(LightFrame::new(e4, (1, 1), 0, Some(E5DebugView::Shadow)).is_err());
        let frame = LightFrame::new(e4, (1, 1), 0, None)
            .unwrap()
            .with_live(true);
        assert_eq!(frame.features, [0; 4]);
        assert_eq!(frame.frame, [0; 4]);
        let s = RenderSettings {
            tier: Some(Tier::High),
            froxels: [1, 0, 1],
            ..e4
        };
        assert!(LightFrame::new(s, (1, 1), 0, None).is_err());
    }
}
