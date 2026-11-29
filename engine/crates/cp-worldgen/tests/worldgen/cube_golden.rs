//! Golden hashes of the cube sources (STREAMING.md §4.9, contract §2.5 rule 6): the chunk at
//! the surface of 14 places of Heimat (6 face centres, 3 edge midpoints, 2 corners, the start
//! point S, the top of the 256 m tower, a sea chunk) on every level 0–10 (the root level), seed
//! 14159, and the identities. A failing comparison means the output changed: if the change is
//! intended, bump `CubeHillsSource::VERSION` (or `CubeFlatSource::VERSION`) and re-pin, stating
//! why.
//!
//! The hashes are FNV-1a over the canonical encoding (`ChunkData::write_canonical`) with the
//! keys of the cube test registry, so they do not depend on session-local ids. The plane rule
//! that demands non-uniform chunks on every level 0–20 (`golden.rs`) does not apply to a bounded
//! body; every golden chunk of levels 0–8 is asserted non-uniform.

use cp_core::coords::LodKey;
use cp_core::face::Face;
use cp_core::math::{DVec3, IVec3};
use cp_voxel::BaseSource;
use cp_worldgen::{CubeFlatSource, CubeHillsSource, LandmarkKind};

use crate::common::{HEIMAT, HEIMAT_SEED, chunk, cube_canonical_hash, cube_flat, cube_hills};

fn r() -> f64 {
    f64::from(HEIMAT.edge / 2)
}

fn o() -> f64 {
    f64::from(HEIMAT.grid_offset)
}

/// The voxel just below the surface of `level` at the body point `q` on the cube's surface
/// (`|q_i| = R` on the surface coordinates): those coordinates pushed out by `H' − ½`.
fn surface_voxel(source: &CubeHillsSource, level: u8, q: [f64; 3]) -> IVec3 {
    let face = Face::from_dominant_axis(DVec3::from_array(q));
    let height = source.surface_height_at(level, face, q[face.u_axis()], q[face.v_axis()]);
    let lift = |c: f64| {
        if c.abs() >= r() {
            c.signum() * (r() + height - 0.5)
        } else {
            c
        }
    };
    (DVec3::new(lift(q[0]), lift(q[1]), lift(q[2])) + DVec3::splat(o()))
        .floor()
        .as_ivec3()
}

/// A golden place: its name and the voxel, per level, whose chunk is pinned.
type Place<'a> = (&'static str, Box<dyn Fn(u8) -> IVec3 + 'a>);

/// The places of the goldens.
fn places(source: &CubeHillsSource) -> Vec<Place<'_>> {
    let r = r();
    let mut places: Vec<Place<'_>> = Vec::new();
    let names = [
        "+X centre",
        "-X centre",
        "+Y centre",
        "-Y centre",
        "+Z centre",
        "-Z centre",
    ];
    for (face, name) in Face::ALL.into_iter().zip(names) {
        let mut q = [0.0; 3];
        q[face.axis()] = if face.is_negative() { -r } else { r };
        places.push((name, Box::new(move |level| surface_voxel(source, level, q))));
    }
    for (name, q) in [
        ("+X/+Y edge", [r, r, 0.0]),
        ("+Y/+Z edge", [0.0, r, r]),
        ("-X/-Z edge", [-r, 0.0, -r]),
        ("+++ corner", [r, r, r]),
        ("--- corner", [-r, -r, -r]),
    ] {
        places.push((name, Box::new(move |level| surface_voxel(source, level, q))));
    }
    let (face, a, b) = source.start_point();
    let mut s = [0.0; 3];
    s[face.axis()] = r;
    s[face.u_axis()] = a;
    s[face.v_axis()] = b;
    places.push(("S", Box::new(move |level| surface_voxel(source, level, s))));
    let tower = source
        .landmarks()
        .iter()
        .filter(|l| matches!(l.kind, LandmarkKind::Tower { height_m: 256 }))
        .max_by_key(|l| l.bounds.min.x)
        .expect("Heimat has the 256 m towers");
    let top = tower.bounds.max - IVec3::ONE;
    places.push(("256 m tower top", Box::new(move |_| top)));
    // The sea: the first column on +Z (scanning from the face centre along +u) with deep water,
    // at its water surface (the voxel just below the sea level).
    let sea = (0..4000)
        .map(|i| f64::from(i) * 4.0 + 0.5)
        .find(|&a| source.surface_height(Face::PosZ, a, 0.5) < -12.0)
        .expect("Heimat has a sea near the +Z centre");
    let water = (DVec3::new(sea, 0.5, r - 0.5) + DVec3::splat(o()))
        .floor()
        .as_ivec3();
    places.push(("sea", Box::new(move |_| water)));
    places
}

/// Hashes of the chunks of every place on levels 0–10, place by place.
fn hashes(source: &dyn BaseSource, keys: &[LodKey]) -> Vec<u64> {
    keys.iter()
        .map(|&key| {
            let cells = chunk(source, key);
            if key.level <= 8 {
                assert!(
                    cells.iter().any(|&state| state != cells[0]),
                    "golden chunk {key:?} is uniform"
                );
            }
            cube_canonical_hash(&cells)
        })
        .collect()
}

fn golden_keys(source: &CubeHillsSource) -> Vec<LodKey> {
    let places = places(source);
    assert_eq!(places.len(), 14);
    let mut keys = Vec::new();
    for (_, voxel) in &places {
        for level in 0..=10_u8 {
            let key = LodKey::containing(level, voxel(level));
            assert!(key.is_valid());
            keys.push(key);
        }
    }
    keys
}

/// Version 1 (STREAMING.md §4): the first pin. Version 2: S's chunks of levels 3–5 re-pinned,
/// they hold the plaza 200 m from S, which now lies dry and open above the sea with the
/// structure set on the 8 m grid (it lay 3 m under water and sand before); every other hash is
/// unchanged. Version 3: 108 of the 154 hashes re-pinned. A column under the sea keeps its last cell
/// below the sea level as water on every level (shallow seas drained on the coarse levels), and
/// the land bridge lifts the ground within 128 m of an edge to 5 m above the sea instead of the
/// sea level itself, so that the edges are meadow instead of a strip of sand (beauty review E3,
/// round 1). Version 4: 154 of the 154 hashes re-pinned. Every face has its own climate
/// (`cube::field::Climate`: dryness, snow line and wood density shift with the face, blended
/// across edges and corners), so that the six faces are no longer one temperate meadow
/// (beauty review E3, round 2). Version 5: 39 of the 154 hashes re-pinned. The boreal face +X
/// and the cold face +Y grow spruce from the coast on (`Climate::conifer_floor`), and bare rock
/// on steep slopes lies in strata of stone and slate (`CubeField::in_slate_stratum`), so that
/// a rock face is no longer one flat grey (beauty review E3, round 3). Version 6: 59 of the
/// 154 hashes re-pinned (beauty review E3, round 4). The ground near the cube's edges is shaped
/// anew (`CubeField::edge_shaped`: a land bridge whose rim wanders and whose width varies along
/// the edge, a dike that keeps every crest above the sea, and a height cap of 25 to 85 m plus
/// 0.8 m per metre of edge distance, so that mountains run out towards an edge instead of
/// being extruded beyond it as a stepped pyramid); bushes and boulders stand between the
/// trees (`FaceTrees::small_at`, boulders on level 0 only); the strata of bare rock dip, vary
/// in thickness and show on rock steeper than 1.4 only. (59 hashes changed with these; 21
/// more, or again, when the dike got a plateau one cell wide from level 2 on, so that the
/// columns next to an edge are land on every level.)
/// Version 7: about 100 of the 154 hashes re-pinned (102 after the round's first change; beauty
/// review E3, round 5). Beaches reach 0.4 to 4.2 m above the sea by the place and its climate
/// (`CubeField::beach_height`) instead of 2.5 m everywhere, with shingle on steep shores and
/// gravel and stone near an edge (the dike was a beige line along every edge from orbit); the
/// far canopy frays below a wood density of 0.45, rises from 0.35 on and breaks its top into
/// clumps (`trees::far_canopy`); bushes are humps and tufts instead of leaf boxes
/// (`FaceTrees::small_at`).
/// Version 8: 8 of the 154 hashes re-pinned (repair after acceptance round 2 of E3), all on
/// the canopy levels 2 and 3. A crown keeps its own shapes there, grown sideways by half a
/// cell, with the trunk's column filled up to the crown's own top, instead of the compact
/// stand-in (`TreeStyle::closed_canopy`: the tops of two canopy levels differ by half a coarse
/// cell at most, gate A10), and it is closed down to the ground (`close_canopy_columns`: the
/// sky no longer shows under the floating far crowns, gate A1).
const PINNED_CUBE_HILLS: &[u64] = &[
    // +X centre, levels 0-10.
    0x27d2150f97b59410,
    0x0b6e9a3f8296df79,
    0x05dead099fa43499,
    0x33809abbf1e3101a,
    0x8d2933cbf6b998ab,
    0xfda404ae694d3952,
    0x179c5b5dce566d5c,
    0x3cab82441002d846,
    0x86651ddd73c4fa21,
    0x22f68962fd20da8d,
    0x33be37ec5d47496b,
    // -X centre, levels 0-10.
    0x681ae3b371b90fbb,
    0xceaae707db46f162,
    0x0655da9ba832a865,
    0x488502e9d2816ea4,
    0x1a9f5cf98edb4f8a,
    0xb9f0b5ae3d46e6ad,
    0x6b35f241e880d7d9,
    0xc4827254feffcf36,
    0xd0840c75d628d94d,
    0x163526a40d180660,
    0x10f9058bf3321b93,
    // +Y centre, levels 0-10.
    0x031799286a769ce3,
    0x7884ead6cd76885f,
    0xb0b795a3fe33f057,
    0xa12df8f9f9db3511,
    0x2ec97b586511a384,
    0x915c3191adee34e9,
    0x86813e8a4be373ea,
    0xe93799b35ac0c652,
    0x3de953512c34212c,
    0x37204c40d66c72b0,
    0x33be37ec5d47496b,
    // -Y centre, levels 0-10.
    0x2b5399d96b0d4ddd,
    0x3b6354c7232a5dd6,
    0x18a8983298d5a97a,
    0x50bd53bfcf4bc9cf,
    0xb6aac349468bdd90,
    0xc1c147badf21aaec,
    0xd6e7969d8982f374,
    0xabfe33ab75a0bf8d,
    0xc68dd63cc027c55e,
    0x420ec8104b3833e1,
    0xcb99ced2e796b9fe,
    // +Z centre, levels 0-10.
    0x445cec6b4f425907,
    0x02423d5afd230feb,
    0x7ed575f7a7ad5369,
    0x6811577d93c7b3a5,
    0x9e973d365d95520f,
    0x28a45a1a78ad8a93,
    0xbefce987e1e1b4bf,
    0xbcee430e322d6cba,
    0x3b0e20d1d8715ec2,
    0x2fb002fdf5b2a134,
    0x33be37ec5d47496b,
    // -Z centre, levels 0-10.
    0xd00159dc47eb415b,
    0x4c85586b54dd2053,
    0xb959edd4606e3a51,
    0x29c4acb528c8f12b,
    0x0511264976c1f7e7,
    0x9296dfce94f13a8f,
    0xecb139f26fe917ef,
    0x18a602f051bb6950,
    0x0161fb11a9e10085,
    0x8aa940210a7237e3,
    0x5899a03ff994598c,
    // +X/+Y edge, levels 0-10.
    0x40af192e6ccafbdf,
    0x966fb65433620497,
    0xaf55e81aba26e6aa,
    0x89ef3ce65f3b53eb,
    0x00a8c0b600507766,
    0x90f6dd4703d65619,
    0x1b773335006d6203,
    0x258ebce26ca4227a,
    0xe07cfd796e14ffe0,
    0xb12e3d63e5b9e3fc,
    0x33be37ec5d47496b,
    // +Y/+Z edge, levels 0-10.
    0x3b21a102170b664d,
    0x3b6285650df60f7d,
    0xbd9b302744490a31,
    0x1298b7c15f2a1ba4,
    0x02494bf724560198,
    0xbd2b61f71547180d,
    0x8f7bb90a51e997e7,
    0x0ab8ba8d032f8b7e,
    0xba2080c57a404f0f,
    0x95ccb5c7e11ec614,
    0x33be37ec5d47496b,
    // -X/-Z edge, levels 0-10.
    0xdf34b1a7dd2913af,
    0x44d589e72ea7767b,
    0xfbefd74cb58bbd0f,
    0x86bf671da7d27d9e,
    0x266672e9cfdf6ce9,
    0xced381d15cefc18d,
    0x48bbe829b87cc67c,
    0xd060fdab45884b05,
    0x3824ba2add625827,
    0xa9f862bc64abadb7,
    0xdb8a4b2dace20c7e,
    // +++ corner, levels 0-10.
    0x3b11b7581727e5ef,
    0x329f37fb69cff660,
    0xb227b78543f78dce,
    0xd64f2e5561eba700,
    0x945c83438d447d60,
    0x104001da59ff0cdc,
    0x27a47a93d938adfe,
    0x79c6641a27fb5fe4,
    0x191bcddb81a5634d,
    0xfa612b69287a70d1,
    0x33be37ec5d47496b,
    // --- corner, levels 0-10.
    0x623fb662623a482a,
    0xabd520c7decad99d,
    0xb36f5161483274b2,
    0x20244f4407980a29,
    0x8cf6e4ccb7428e5b,
    0x1c2dd61370879863,
    0x714ca39e99787456,
    0x3774cbb0a024d7a3,
    0xf7d9f6f730afaae3,
    0x7fb587d63c0b551f,
    0x477e1570b3d6327d,
    // S, levels 0-10.
    0x127c8c81efeed66d,
    0x5c5209a8af214b03,
    0x8adb6b41ce1faadd,
    0x4945fc1d7041cb52,
    0xd844f117f3cfdf98,
    0x60980640c2b8acaa,
    0xcbf2ba2f176bc304,
    0xbcee430e322d6cba,
    0x3b0e20d1d8715ec2,
    0x2fb002fdf5b2a134,
    0x33be37ec5d47496b,
    // 256 m tower top, levels 0-10.
    0x05f3278c04893b1b,
    0x7e3dc03fa4bf727b,
    0xf1023c09ee9ea27b,
    0x5d6e5b1fbbc6d79b,
    0x361d674dbe54863e,
    0x9d44bae81f9f03db,
    0x32b37be45fd7dde3,
    0xaceb4055f36c1a34,
    0x672febfef2280d44,
    0x2fb002fdf5b2a134,
    0x33be37ec5d47496b,
    // sea, levels 0-10.
    0x1e6be8ec101d272c,
    0xb76033f68fe7d5ad,
    0x7ed575f7a7ad5369,
    0x6811577d93c7b3a5,
    0x9e973d365d95520f,
    0x28a45a1a78ad8a93,
    0xbefce987e1e1b4bf,
    0xbcee430e322d6cba,
    0x3b0e20d1d8715ec2,
    0x2fb002fdf5b2a134,
    0x33be37ec5d47496b,
];

#[test]
fn cube_hills_output_is_pinned() {
    let source = cube_hills(HEIMAT_SEED);
    assert_eq!(
        (source.identity().key.as_str(), source.identity().version),
        (CubeHillsSource::KEY, 8),
        "re-pin the hashes together with the version"
    );
    let actual = hashes(&source, &golden_keys(&source));
    assert!(
        actual == PINNED_CUBE_HILLS,
        "cube hills output changed; bump CubeHillsSource::VERSION and re-pin: {actual:#018x?}"
    );
}

/// The flat cube at the same places (face centres, edges, corners, S), levels 0–10.
const PINNED_CUBE_FLAT: &[u64] = &[
    // +X centre, levels 0-10.
    0x54ea_f1e9_a135_4970,
    0x196e_42cb_4b6d_7170,
    0xe840_85df_2f83_e1f3,
    0xe47e_36c6_8dd7_61f3,
    0xe840_85df_2f83_e1f3,
    0xe47e_36c6_8dd7_61f3,
    0xa490_35d1_caaa_49f3,
    0xe47e_36c6_8dd7_61f3,
    0xa490_35d1_caaa_49f3,
    0xe47e_36c6_8dd7_61f3,
    0x1809_7f70_756e_273e,
    // -X centre, levels 0-10.
    0xa385_6936_db09_4d06,
    0x4143_8567_da49_0d06,
    0x4d85_bb03_97b2_54a7,
    0xa911_98f8_2a61_aca7,
    0x6668_c4bd_54c1_eca7,
    0x2df1_e509_fd2f_6ca7,
    0x6668_c4bd_54c1_eca7,
    0x2df1_e509_fd2f_6ca7,
    0x6668_c4bd_54c1_eca7,
    0x2692_f39e_6105_aca7,
    0x89da_bcae_7307_91b5,
    // +Y centre, levels 0-10.
    0xfcb2_1e7e_1995_897a,
    0x6892_85ea_4e4c_fe7a,
    0x90b3_f1a9_86dd_a15b,
    0xa17d_5ced_0aa1_955b,
    0x90b3_f1a9_86dd_a15b,
    0xa17d_5ced_0aa1_955b,
    0x9cf8_957f_b6ed_fd5b,
    0xa17d_5ced_0aa1_955b,
    0x9cf8_957f_b6ed_fd5b,
    0xa17d_5ced_0aa1_955b,
    0x1809_7f70_756e_273e,
    // -Y centre, levels 0-10.
    0xfffa_a8c6_ed0e_accd,
    0xf1dd_aced_2b85_d2cd,
    0x8577_78d7_a12a_05e6,
    0xe875_a84a_65e7_59e6,
    0x97a3_060a_e5cf_e3e6,
    0xdfc0_644a_413d_37e6,
    0x97a3_060a_e5cf_e3e6,
    0xdfc0_644a_413d_37e6,
    0x97a3_060a_e5cf_e3e6,
    0x57c5_0a19_0edb_17e6,
    0xe230_2e28_4584_44ef,
    // +Z centre, levels 0-10.
    0x53e6_8fbf_b12e_8d9a,
    0xa7ea_63bf_3acd_7a9a,
    0xe604_acfa_bd8c_0ba9,
    0xd74b_ca2d_5e58_8fa9,
    0xe604_acfa_bd8c_0ba9,
    0xd74b_ca2d_5e58_8fa9,
    0x282c_c38a_3d70_97a9,
    0xd74b_ca2d_5e58_8fa9,
    0x282c_c38a_3d70_97a9,
    0xd74b_ca2d_5e58_8fa9,
    0x1809_7f70_756e_273e,
    // -Z centre, levels 0-10.
    0xb89f_de6a_87f5_617c,
    0x2c2a_67ed_ca3e_817c,
    0x4fa5_1a53_234a_08b1,
    0x28bf_04e9_2c72_00b1,
    0x0aef_9b52_1365_7cb1,
    0x069c_37f0_9cbe_74b1,
    0x0aef_9b52_1365_7cb1,
    0x069c_37f0_9cbe_74b1,
    0x0aef_9b52_1365_7cb1,
    0xbd89_7f49_e091_b4b1,
    0x76e1_3fb0_15f9_0f42,
    // +X/+Y edge, levels 0-10.
    0xc9da_4710_cc13_3817,
    0x2c0d_56a8_47da_8bd7,
    0x54ad_5408_74ef_98aa,
    0xbed1_85c8_cb50_e2ea,
    0x54ad_5408_74ef_98aa,
    0xbed1_85c8_cb50_e2ea,
    0x6bd2_a23a_aa98_e66a,
    0xbed1_85c8_cb50_e2ea,
    0x6bd2_a23a_aa98_e66a,
    0xbed1_85c8_cb50_e2ea,
    0x1809_7f70_756e_273e,
    // -X/-Z edge, levels 0-10.
    0xff05_6519_3494_fb6f,
    0xaa98_c7d6_f62c_82af,
    0x181f_438b_a37b_d292,
    0x180a_d1ff_5376_9d52,
    0x92fe_496d_cd3d_a7d2,
    0x7459_b852_2397_d0d2,
    0x92fe_496d_cd3d_a7d2,
    0x7459_b852_2397_d0d2,
    0x92fe_496d_cd3d_a7d2,
    0xdca3_597a_b1e3_f8d2,
    0x4992_0d3b_24d1_18d3,
    // +++ corner, levels 0-10.
    0x79d4_3c2c_0c51_1057,
    0x7338_4503_dc2b_c5ce,
    0x15f8_207a_0f81_bd2c,
    0xeb84_b55a_0907_4c9a,
    0x15f8_207a_0f81_bd2c,
    0xeb84_b55a_0907_4c9a,
    0x1809_7f70_756e_273e,
    0xeb84_b55a_0907_4c9a,
    0x1809_7f70_756e_273e,
    0xeb84_b55a_0907_4c9a,
    0x1809_7f70_756e_273e,
    // --- corner, levels 0-10.
    0xcf52_9da0_1ab7_569c,
    0x5709_7882_9e84_f101,
    0xe571_7934_a6c3_5ca3,
    0xe800_c869_3d4f_cdd8,
    0xc368_813f_2c8c_9b78,
    0x6773_fbd9_dadc_5f52,
    0xc368_813f_2c8c_9b78,
    0x6773_fbd9_dadc_5f52,
    0xc368_813f_2c8c_9b78,
    0xe7f2_96aa_7734_6a82,
    0x27b9_ecfc_2bed_4970,
];

#[test]
fn cube_flat_output_is_pinned() {
    let flat = cube_flat();
    assert_eq!(
        (flat.identity().key.as_str(), flat.identity().version),
        (CubeFlatSource::KEY, 1)
    );
    // The places of the hills, but at the flat surface: 3.5 m above every face.
    let mut keys = Vec::new();
    let r = r();
    for q in [
        [r, 0.0, 0.0],
        [-r, 0.0, 0.0],
        [0.0, r, 0.0],
        [0.0, -r, 0.0],
        [0.0, 0.0, r],
        [0.0, 0.0, -r],
        [r, r, 0.0],
        [-r, 0.0, -r],
        [r, r, r],
        [-r, -r, -r],
    ] {
        let lift = |c: f64| {
            if c.abs() >= r {
                c.signum() * (r + 3.0)
            } else {
                c
            }
        };
        let voxel = (DVec3::new(lift(q[0]), lift(q[1]), lift(q[2])) + DVec3::splat(o()))
            .floor()
            .as_ivec3();
        for level in 0..=10_u8 {
            keys.push(LodKey::containing(level, voxel));
        }
    }

    let actual = hashes(&flat, &keys);
    assert!(
        actual == PINNED_CUBE_FLAT,
        "cube flat output changed; bump CubeFlatSource::VERSION and re-pin: {actual:#018x?}"
    );
}

#[test]
fn cube_identities_are_pinned() {
    let hills = cube_hills(HEIMAT_SEED);
    let flat = cube_flat();
    let actual = [
        hills.identity().macro_hash,
        hills.identity().stable_hash(),
        flat.identity().macro_hash,
        flat.identity().stable_hash(),
    ];
    // Versions 2 to 6 of the cube hills: their stable hash changed with the version, the
    // parameter hash did not; nor with versions 7 and 8.
    let pinned: [u64; 4] = [
        0xb2e9a6deca6cb10d,
        0x0ea0d33fb16035e8,
        0xe698514b337742fe,
        0x2da6ee6914ce486e,
    ];
    assert!(actual == pinned, "identities changed: {actual:#018x?}");
    assert_eq!(hills.identity().seed, HEIMAT_SEED);
}
