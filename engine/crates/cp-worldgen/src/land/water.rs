//! Surface water in the integer site plan (GELAENDE §§4.2, 9).
//!
//! The CPU trial resolves conflicts on the metre lattice. This is a rule for
//! local geometry after LOD selection. A neighbour's LOD must never enter
//! `BaseSource::fill` or change the height of a planned water surface.

/// Inland fluids keep their level. Only the separate sea surface follows sea level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FluidKind {
    /// River or lake water.
    Water,
    /// Molten rock.
    Lava,
    /// Acid from a separate catchment.
    Acid,
}

/// The role of one level area in the solved network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Small reach retained through L3.
    Brook,
    /// Main reach, including the lip and pool of a fall.
    Main,
    /// One column deep in the flow direction, from the lip down to the pool.
    Fall,
    /// One lake and its level outlet. The plan selects a last LOD in 0..=5.
    Lake {
        /// Coarsest level with a water surface.
        last_level: u8,
    },
}

impl Role {
    fn last_level(self) -> u8 {
        match self {
            Self::Brook => 3,
            Self::Main | Self::Fall => 5,
            Self::Lake { last_level } => last_level,
        }
    }
}

/// One downstream share, in the same integer catchment units as the total.
#[derive(Clone, Copy, Debug)]
pub struct Branch {
    /// Earlier index in the face's downstream-first reach table.
    pub reach: u32,
    /// Positive share of the incoming flow.
    pub flow: u64,
}

/// Solved level and routing shared by the columns of one reach.
#[derive(Clone, Copy, Debug)]
pub struct Reach<'a> {
    /// Surface elevation in whole metres above the reference face.
    pub level_m: i32,
    /// Material of this fluid.
    pub kind: FluidKind,
    /// Reach class and distance rule.
    pub role: Role,
    /// Total flow in integer catchment units.
    pub flow: u64,
    /// True only at a terminal outlet or sink.
    pub outlet: bool,
    /// Up to nine successors, ordered by reach index.
    pub next: &'a [Branch],
    /// Reserved site-plan port at a cube edge.
    pub edge_port: Option<u32>,
}

/// Check one face ordered from outlets upstream. Strictly earlier targets rule
/// out cycles even with delta arms. Only a fall can change the level, and the
/// reaches both above and below it must remain visible as long as it does.
#[must_use]
pub fn valid_flow(face: &[Reach<'_>]) -> bool {
    let mut incoming = vec![0_u64; face.len()];
    for (i, r) in face.iter().enumerate().rev() {
        if r.role.last_level() > 5
            || r.outlet != r.next.is_empty()
            || r.flow < incoming[i]
            || r.next.len() > 9
            || (r.role == Role::Fall && (r.next.len() != 1 || incoming[i] == 0))
            || r.next.windows(2).any(|pair| pair[0].reach >= pair[1].reach)
        {
            return false;
        }
        let total = r.next.iter().try_fold(0_u64, |sum, arm| {
            let target = arm.reach as usize;
            let to = face[..i].get(target)?;
            let allowed = match (r.role, to.role) {
                (Role::Fall, Role::Fall) => false,
                (Role::Fall, _) => r.level_m > to.level_m && to.role.last_level() == 5,
                (_, Role::Fall) => r.level_m == to.level_m && r.role.last_level() == 5,
                _ => r.level_m == to.level_m,
            };
            if !allowed || to.kind != r.kind || arm.flow == 0 {
                return None;
            }
            incoming[target] = incoming[target].checked_add(arm.flow)?;
            sum.checked_add(arm.flow)
        });
        if !r.outlet && total != Some(r.flow) {
            return false;
        }
    }
    true
}

/// One wet column of a reach. Bed and flow direction can change along it.
#[derive(Clone, Copy, Debug)]
pub struct WaterSite<'a> {
    /// Level and all downstream shares.
    pub reach: &'a Reach<'a>,
    /// Bed elevation in 1/256 m, strictly below the surface.
    pub bed_256: i32,
    /// Flow vector along the two face axes in node coordinates.
    pub direction: [i32; 2],
}

impl WaterSite<'_> {
    /// Test a candidate bed after choosing its level, before making banks.
    #[must_use]
    pub fn needs_lake(&self, ground_256: i32) -> bool {
        i64::from(ground_256) - i64::from(self.bed_256) > 60 * 256
    }
}

/// One 1 × 1 m part of a mixed cell. Equal neighbours can be joined.
#[derive(Clone, Copy, Debug)]
pub struct Part<'a> {
    /// Top of dry rock or bottom of the fluid, in 1/256 m.
    pub rock_256: i64,
    /// From the bed up to the exact level in metres.
    pub fluid: Option<&'a Reach<'a>>,
}

/// Partition the drawn footprint into metre columns at wet sites and banks.
/// `ground_256` is the rock after cutting the valley. Supply the wet sites
/// within 2 m and their drawn LODs, including those across the chunk boundary.
/// The wet union takes precedence over all banks. At a cutoff the dry end cap
/// meets the last water surface, without lifting the whole coarse cell.
#[must_use]
pub fn refine<'a>(
    lod: u8,
    ground_256: i32,
    site: Option<WaterSite<'a>>,
    nearby: impl IntoIterator<Item = (u8, WaterSite<'a>)>,
) -> Part<'a> {
    if let Some(wet) = site
        && lod <= wet.reach.role.last_level()
    {
        return Part {
            rock_256: i64::from(wet.bed_256),
            fluid: Some(wet.reach),
        };
    }
    let mut rock_256 = i64::from(ground_256);
    for (other_lod, neighbour) in nearby {
        if other_lod <= neighbour.reach.role.last_level() {
            let bank = i64::from(neighbour.reach.level_m) + i64::from(site.is_none());
            rock_256 = rock_256.max(bank * 256);
        }
    }
    Part {
        rock_256,
        fluid: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CubeShape, cube::shape::CubeFrame};
    use cp_core::face::Face;

    fn outlet(role: Role, level_m: i32) -> Reach<'static> {
        Reach {
            kind: FluidKind::Water,
            role,
            level_m,
            flow: 1,
            outlet: true,
            next: &[],
            edge_port: None,
        }
    }

    fn site<'a>(reach: &'a Reach<'a>) -> WaterSite<'a> {
        WaterSite {
            reach,
            bed_256: (reach.level_m - 1) * 256,
            direction: [0, 1],
        }
    }

    fn plane_below(lod: u8, height: i64) -> i64 {
        let frame = CubeFrame::new(&CubeShape {
            edge: 40_960,
            grid_offset: 1365,
            sea_level: 0.0,
        })
        .unwrap();
        let z = frame.reference(Face::PosZ);
        ((height + z) >> lod << lod) - z
    }

    #[test]
    fn a_delta_splits_flow_and_never_drains_back_to_itself() {
        let arms = std::array::from_fn::<_, 9, _>(|i| Branch {
            reach: i as u32,
            flow: 1,
        });
        let mut face: [Reach<'_>; 10] = [outlet(Role::Main, 0); 10];
        face[9] = Reach {
            next: &arms,
            flow: 9,
            outlet: false,
            ..face[9]
        };
        assert!(valid_flow(&face));
        face[9].flow = 10;
        assert!(!valid_flow(&face));
        face[9].flow = 9;
        face[0].outlet = false;
        face[0].next = &[Branch { reach: 9, flow: 1 }];
        assert!(!valid_flow(&face));
    }

    #[test]
    fn lake_threshold_follows_level_and_the_outflow_stays_level() {
        let pool = outlet(Role::Main, 2);
        let mut lake = Reach {
            role: Role::Lake { last_level: 4 },
            next: &[Branch { reach: 0, flow: 1 }],
            outlet: false,
            ..pool
        };
        assert!(!site(&lake).needs_lake(61 * 256));
        assert!(site(&lake).needs_lake(61 * 256 + 1));
        assert!(valid_flow(&[pool, lake]));
        lake.level_m = 1;
        assert!(site(&lake).needs_lake(61 * 256));
        assert!(!valid_flow(&[pool, lake]));
        lake.level_m = 3;
        assert!(!valid_flow(&[pool, lake]));
    }

    #[test]
    fn rock_and_water_share_a_face_cell_without_losing_the_wall() {
        // A 34 m channel centred 1 m into a 32 m cell. Giving the whole cell
        // to the river would draw its top at +11 m and lose 49 m of dry rock.
        let river = outlet(Role::Main, 1);
        assert_eq!(60 - (plane_below(5, 1) + 32), 49);
        let wet = site(&river);
        let mut widths = [0; 2];
        for x in 0..32 {
            let here = (-16..18).contains(&x).then_some(wet);
            let part = refine(5, 60 * 256, here, (x <= 19).then_some((5, wet)));
            if let Some(reach) = part.fluid {
                assert_eq!((part.rock_256, reach.level_m), (0, 1));
                widths[0] += 1;
            } else {
                assert_eq!(part.rock_256, 60 * 256);
                widths[1] += 1;
            }
        }
        assert_eq!(widths, [18, 14]);
    }

    #[test]
    fn fall_keeps_both_levels_its_back_wall_and_its_foot() {
        assert_eq!(plane_below(3, 1), -5);
        assert_eq!(plane_below(3, 1) + 8, 3);
        let foot = outlet(Role::Main, 1);
        let fall = Reach {
            role: Role::Fall,
            level_m: 2,
            outlet: false,
            next: &[Branch { reach: 0, flow: 1 }],
            ..foot
        };
        let lip = Reach {
            role: Role::Main,
            next: &[Branch { reach: 1, flow: 1 }],
            ..fall
        };
        assert!(valid_flow(&[foot, fall, lip]));
        assert!(!valid_flow(&[
            foot,
            Reach {
                role: Role::Main,
                ..fall
            },
            lip
        ]));
        let sheet = WaterSite {
            bed_256: 0,
            ..site(&fall)
        };
        for lod in 0..=5 {
            for width in 3..=34 {
                let section = |x: i32| {
                    let wet = (0..width).contains(&x);
                    let neighbours = [(lod, sheet), (lod, site(&lip))];
                    let upper = refine(lod, 0, wet.then_some(site(&lip)), neighbours);
                    let drop = refine(lod, 0, wet.then_some(sheet), neighbours);
                    let lower = refine((lod + 1).min(5), 0, wet.then_some(site(&foot)), neighbours);
                    [upper, drop, lower]
                };
                for x in -2..width + 2 {
                    // The lip, the one-column sheet and the pool meet across LODs.
                    let [upper, drop, lower] = section(x);
                    if !(0..width).contains(&x) {
                        assert!(drop.fluid.is_none());
                        assert_eq!(drop.rock_256, 3 * 256);
                        continue;
                    }
                    assert_eq!(upper.rock_256, 256);
                    assert_eq!(upper.fluid.unwrap().level_m, drop.fluid.unwrap().level_m);
                    assert_eq!(drop.rock_256, lower.rock_256);
                    assert_eq!(lower.fluid.unwrap().level_m, 1);
                }
            }
        }
    }

    #[test]
    fn banks_only_on_the_dry_side_and_no_exposed_cutoff() {
        for (role, last) in [
            (Role::Brook, 3),
            (Role::Lake { last_level: 4 }, 4),
            (Role::Main, 5),
        ] {
            let reach = outlet(role, 3);
            let water = site(&reach);
            let near = [(last, water)];
            assert_eq!(refine(last, 0, None, near).rock_256, 4 * 256);
            let mouth = refine(last, 0, Some(water), near);
            assert_eq!(mouth.fluid.unwrap().level_m, 3);
            let cap = refine(last + 1, 0, Some(water), near);
            assert!(cap.fluid.is_none());
            assert_eq!(cap.rock_256, 3 * 256);
            assert_eq!(refine(last + 1, 0, Some(water), []).rock_256, 0);
        }
    }
}
