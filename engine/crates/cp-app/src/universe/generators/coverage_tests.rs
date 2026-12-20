//! Level-0 terrain reached by L19 rays in the 7 and 17 December check reports.
//! Static coordinates, independent of later GPU measurements. This is a regression
//! test for missing cells, not an alternative to the full swept GPU check.
use super::*;
use cp_core::math::IVec3;

/// The cell of `level` that is drawn over the level-0 voxel `v` (L29: the far levels draw the
/// planes above the negative faces further in).
fn drawn_cell(source: &CubeSource, level: u8, v: IVec3) -> IVec3 {
    let CubeSource::Hills(hills) = source else {
        unreachable!("the home bodies are hills");
    };
    let mirror = hills.far_mirror();
    v.map(|v| {
        let k = v >> level;
        let moved = mirror.is_some_and(|m| v < m.place(level, k << level));
        k - i32::from(moved)
    })
}

fn occupied(source: &dyn BaseSource, level: u8, cell: IVec3) -> bool {
    filled(source, level, cell >> u32::from(level))
}

fn filled(source: &dyn BaseSource, level: u8, p: IVec3) -> bool {
    let mut out = [BlockStateId::AIR];
    source
        .fill(
            level,
            IAabb::from_min_size(p, IVec3::ONE),
            &mut out,
            &|| false,
        )
        .unwrap();
    out[0] != BlockStateId::AIR
}

#[test]
fn distant_columns_cover_recorded_level_zero_hits() {
    let engine = Engine::new().unwrap();
    let (sys, _) = crate::universe::tests::home();
    let mut misses = Vec::new();
    for (body, cases) in CASES {
        let id = sys.find(body).unwrap();
        let (_, original) = build(&sys, id, &engine).unwrap();
        let (cube_source, proxy) = render(&sys, id, &engine).unwrap();
        let root = sys.body(id).cube().unwrap().root_level();
        for &(level, x, y, z) in *cases {
            let v = IVec3::new(x, y, z);
            assert!(occupied(&*original, 0, v));
            assert!(occupied(&*proxy, 0, v));
            assert_eq!(occupied(&*original, root, v), occupied(&*proxy, root, v));
            let cell = drawn_cell(&cube_source, level, v);
            if !filled(&*proxy, level, cell) {
                misses.push((body, level, v));
            } else {
                let key = LodKey::containing(level, cell << u32::from(level));
                assert_ne!(proxy.classify(key), NodeClass::Empty);
                assert!(!proxy.subtree_empty(key));
            }
        }
    }
    assert!(
        misses.is_empty(),
        "{} missed columns: {misses:?}",
        misses.len()
    );
}

type Case = (u8, i32, i32, i32);
const CASES: &[(&str, &[Case])] = &[
    (
        "cubeplanet:heimat",
        &[
            // 17 Dec, Kiesel check, frame 420 (7 s), pixel (1741, 944): LOD only.
            (4, -6797, 2817, 22278),
            (5, -6877, 2650, 22249),
            (6, -15778, -11364, 22402),
            (6, -14374, -2871, 21844),
            (6, -12961, -18530, 21851),
            (6, -12442, -18877, 21854),
            (6, -12429, -18897, 21854),
            (6, -12043, -18247, 21849),
            (6, -10336, -10044, 22329),
            (6, -10333, -10041, 22323),
            (6, -6298, -18970, 21850),
            (6, -5855, -17563, 21860),
            (6, -5649, -16933, 21865),
            (6, -5646, -16935, 21863),
            (6, -5646, -16933, 21866),
            (6, -5627, -16876, 21858),
            (6, -5598, -16785, 21855),
            (6, -5574, -16694, 21858),
            (6, -5571, -16696, 21857),
            (6, -5566, -16670, 21852),
            (6, -5563, -16676, 21857),
            (6, -5559, -16664, 21852),
            (6, -5535, -16586, 21850),
            (6, -5459, -16336, 21847),
            (6, -5240, -15647, 21844),
            (6, -5106, -15227, 21844),
            (6, -4451, -13170, 21844),
            (8, 18960, 22373, -665),
            (8, 18960, 22388, -659),
            (8, 18965, 22402, -654),
            (8, 19136, 22325, -1058),
            (8, 19319, 22284, -1287),
            (8, 21727, 21849, 8920),
            (8, 21729, 21849, 8939),
            (8, 21729, 21854, -971),
            (8, 21796, 21849, -833),
            (8, 21797, 21849, -818),
            (8, 21802, -10767, -19120),
            (8, 21819, -10802, -19120),
            (8, 22084, 21620, -12547),
            (8, 22175, 21091, -11226),
            (8, 22260, 21039, -11102),
            (8, 22345, 20980, -10960),
            (8, 22436, 20668, -10185),
            (9, -12349, 22356, 12341),
            (9, 22096, -13427, -15972),
            (9, 22119, -13410, -15946),
            (9, 22135, -13453, -15917),
            (9, 22150, -13458, -15902),
            (9, 22156, -13457, -15897),
            (9, 22217, -13542, -15808),
            (9, 22231, -13534, -15783),
            (9, 22269, 21083, -11085),
            (9, 22313, -14969, -10219),
            (9, 22355, 21048, -11005),
            (9, 22434, -14906, -10140),
            (9, 22440, 20826, -10450),
        ],
    ),
    (
        "cubeplanet:kiesel",
        &[
            // 20 Dec: the craters moved the ground. Where a recorded voxel is gone, the same column's
            // highest ground took its place.
            (4, 17, 2756, 2758),
            (4, 42, 2747, 2754),
            (4, 316, 2748, 2759),
            (4, 327, 2747, 2759),
            (4, 340, 2745, 2759),
            (4, 350, 2747, 2759),
            (4, 350, 2750, 2759),
            (4, 354, 2747, 2759),
            (4, 356, 2746, 2759),
            (4, 360, 2749, 2759),
            (4, 362, 2745, 2759),
            (4, 363, 2747, 2759),
            (4, 364, 2745, 2759),
            (4, 364, 2746, 2759),
            (4, 364, 2747, 2759),
            (4, 366, 2754, 2759),
            (4, 367, 2756, 2759),
            (4, 368, 2748, 2759),
            (4, 369, 2753, 2759),
            (4, 381, 2755, 2758),
            (4, 381, 2757, 2758),
            (4, 384, 2747, 2758),
            (4, 384, 2749, 2758),
            (4, 1592, -2675, -2814),
            (4, 2790, 641, -2783),
            (4, 2791, 648, -2780),
            (5, -2749, -1708, 2754),
            (5, -2747, -1229, 2754),
            (5, -2746, -1606, -2755),
            (5, -2745, -1595, -2755),
            (5, -2744, -1717, 2754),
            (5, -2744, -1585, -2755),
            (5, -2743, -1575, -2755),
        ],
    ),
];

#[test]
#[allow(clippy::print_stdout)]
fn survey_distant_footprints() {
    let engine = Engine::new().unwrap();
    let (sys, _) = crate::universe::tests::home();
    for body in [
        "cubeplanet:heimat",
        "cubeplanet:kiesel",
        "cubeplanet:thalassa",
    ] {
        let id = sys.find(body).unwrap();
        let (_, original) = build(&sys, id, &engine).unwrap();
        let (source, proxy) = render(&sys, id, &engine).unwrap();
        let cube = sys.body(id).cube().unwrap();
        let radius = cube.half_edge() as i32;
        let mut state = 117u64;
        let mut sample = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            f64::from(((state >> 32) % (2 * radius) as u64) as i32 - radius) + 0.5
        };
        for level in 4..cube.root_level() {
            let (mut count, mut before, mut after, mut gaps) = (0, 0, 0, 0);
            for face in Face::ALL {
                for _ in 0..192 {
                    let p = crate::universe::worlds::surface_point(
                        cube,
                        &source,
                        face,
                        sample(),
                        sample(),
                        -0.5,
                    );
                    let v = p.floor().as_ivec3() + IVec3::splat(cube.grid_offset);
                    if !occupied(&*original, 0, v) {
                        continue;
                    }
                    count += 1;
                    let old = occupied(&*original, level, v);
                    let cell = drawn_cell(&source, level, v);
                    let new = filled(&*proxy, level, cell);
                    before += i32::from(!old);
                    after += i32::from(!new);
                    gaps += i32::from(old && !new);
                    if new {
                        let key = LodKey::containing(level, cell << u32::from(level));
                        assert_ne!(proxy.classify(key), NodeClass::Empty);
                        assert!(!proxy.subtree_empty(key));
                    }
                }
            }
            println!("{body} level={level} tested={count} old={before} new={after} lost={gaps}");
            assert_eq!(count, 6 * 192, "{body} L{level} incomplete sample");
            assert_eq!(gaps, 0, "{body} L{level} lost coverage");
            assert_eq!(after, 0, "{body} L{level} failed to cover fine cells");
        }
    }
}
