//! U23 canonical query results, reduced in sample order regardless of worker scheduling.
use cp_core::{
    hash::{Rng, hash_bytes},
    math::DVec3,
    time::Tick,
};
use cp_universe::{
    Conic, SOI_MARGIN, Scene, SimTime, SoiEventKind, SoiSearch, SoiTable, SystemDef, load_systems,
};
use std::thread;

fn floats(bytes: &mut Vec<u8>, values: impl IntoIterator<Item = f64>) {
    for x in values {
        bytes.extend(x.to_le_bytes());
    }
}
fn state_bytes(i: u32) -> Vec<u8> {
    let mut rng = Rng::new(0xe4c0, u64::from(i));
    let p = DVec3::new(rng.range_f64(1000.0, 8000.0), 100.0, 300.0);
    let speed = (1e7 / p.length()).sqrt();
    let v = match i % 5 {
        0 => DVec3::ZERO,
        1 => p.normalize() * speed * 2.0,
        2 => DVec3::Y * speed,
        3 => DVec3::Z * speed * 1.41,
        _ => DVec3::X * speed * 2.2,
    };
    let c = Conic::from_state(1e7, Tick(10000), p, v).expect("valid conic fixture");
    let s = c.state_at(Tick(u64::from(rng.range_u32(0, 20000))));
    let mut bytes = Vec::new();
    floats(&mut bytes, s.position.to_array());
    floats(&mut bytes, s.velocity.to_array());
    bytes
}
fn query(s: &SystemDef, soi: &SoiTable, i: u32, streams: &mut [Vec<u8>; 4]) {
    streams[0].extend(state_bytes(i));
    let ids = s.bodies();
    let b = soi.entries()[1 + i as usize % (ids.len() - 1)].body;
    let r = s.body(b).reference_radius();
    let p = DVec3::new(r * (1.0 + f64::from(i % 100) / 300.0), r * 0.9, 0.0);
    floats(&mut streams[1], [s.air_density(b, p)]);
    if i >= 1000 {
        return;
    }
    let tick = Tick(u64::from(i) * 107);
    for f in s.frames_at(SimTime::at(tick)) {
        floats(&mut streams[2], f.position.to_array());
        floats(&mut streams[2], f.orientation.to_array());
        floats(&mut streams[2], f.velocity.to_array());
        floats(&mut streams[2], f.angular_velocity.to_array());
    }
    let body = s
        .find("cubeplanet:heimat")
        .expect("home system contains heimat");
    let entry = soi.entry(body);
    let moon = entry.children[0];
    let (p, v) = match i % 4 {
        0 => (
            DVec3::X * ((1.0 + SOI_MARGIN) * entry.radius - f64::from(i)),
            DVec3::X * 500.0,
        ),
        1 => (
            DVec3::Y * (entry.kepler_radius + f64::from(i)),
            DVec3::NEG_Y * 20.0,
        ),
        2 => {
            let m = s
                .orbit(moon)
                .expect("child has an orbit")
                .state(tick.seconds());
            (
                m.position
                    + DVec3::Z * ((1.0 - SOI_MARGIN) * soi.entry(moon).radius + f64::from(i)),
                m.velocity - DVec3::Z * 150.0,
            )
        }
        _ => (DVec3::X * 3e5, DVec3::Y * (entry.mu / 3e5).sqrt()),
    };
    let conic = Conic::from_state(entry.mu, tick, p, v).expect("valid conic fixture");
    let bytes = &mut streams[3];
    match soi.next_event(s, Scene::Body(body), &conic, tick, tick + 3000) {
        SoiSearch::NoEvent => bytes.push(0),
        SoiSearch::Undecided { reached } => {
            bytes.push(1);
            bytes.extend(reached.0.to_le_bytes());
        }
        SoiSearch::Event { tick, kind } => {
            bytes.extend(tick.0.to_le_bytes());
            match kind {
                SoiEventKind::BelowKepler => bytes.push(2),
                SoiEventKind::ExitSoi { into } => {
                    bytes.push(3);
                    bytes.extend(s.body(soi.centre(into)).key.as_bytes());
                }
                SoiEventKind::EnterSoi { child } => {
                    bytes.push(4);
                    bytes.extend(s.body(child).key.as_bytes());
                }
            }
        }
    }
}
#[test]
fn pinned_sixteen_states() {
    let hashes: Vec<_> = (0..16).map(|i| hash_bytes(&state_bytes(i))).collect();
    assert_eq!(
        hashes,
        [
            5937497142675317206,
            14076949017393648247,
            10345501293998162121,
            10358217330810252068,
            3912868711682148145,
            12296523281359985545,
            13269921852247264468,
            11154029534364380666,
            13890917127335234122,
            15862690668546234478,
            17479460810534677023,
            4801256448090614750,
            16944939095253237131,
            14807393080396841360,
            1065727440017401295,
            2230242093242856917
        ]
    );
}
const KIESEL_PALETTE_BEFORE: &str = r#"palette = { grass = "cubeplanet:gravel", dirt = "cubeplanet:gravel", sand = "cubeplanet:gravel", snow = "cubeplanet:gravel", stone = "cubeplanet:basalt", water = "cubeplanet:basalt" }"#;

/// The live home system, beside the frozen one below. It changes whenever `home.toml` changes a
/// value: renew the number in the same commit and add a line that says why.
#[test]
fn the_live_home_system_is_pinned() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../content/base/systems/home.toml");
    let live = SystemDef::load(&path).expect("valid live home system");
    // E6 land: Heimat now selects cube_land and names heimat.toml in its generator parameters.
    const LIVE: u64 = 17274951848982615604;
    let hash = live.canonical_hash();
    assert_eq!(
        hash, LIVE,
        "content/base/systems/home.toml: LIVE becomes {hash}"
    );
}

#[test]
fn pinned_home_on_one_four_and_nine_workers() {
    let system = load_systems(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/frozen/e4/systems"),
    )
    .expect("valid home system")
    .remove(0);
    let s = &system;
    // C-E5 adds optical data only. Retain the exact pre-C-E5 pin as an
    // independent check of every body, generator and atmospheric profile.
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../content/frozen/e4/systems/home.toml");
    let source = std::fs::read_to_string(&path).unwrap();
    // The dry crater terrain lowers only Kiesel's water plane. Preserve both older pins.
    let source = source.replacen("sea_level_m = -256.0", "sea_level_m = 0.0", 1);
    let first_craters = SystemDef::from_toml(&source, &path).expect("first crater terrain");
    assert_eq!(first_craters.canonical_hash(), 17517277161788066034);
    let mut in_air = false;
    let mut omitted = 0;
    let mut omitted_craters = 0;
    let mut pre_optics = String::new();
    for line in source.lines() {
        if line.starts_with('[') {
            in_air = line == "[body.atmosphere]";
        }
        let key = line.split_once('=').map(|(key, _)| key.trim());
        if in_air
            && matches!(
                key,
                Some("rayleigh_per_m" | "mie_per_m" | "mie_g" | "absorption_per_m" | "tint")
            )
        {
            omitted += 1;
            continue;
        }
        // 2026-12-20: Kiesel got craters and a ground of its own. With its former generator
        // parameters the old pin still has to hold, so nothing else has moved.
        if line.starts_with("craters = ") {
            omitted_craters += 1;
            continue;
        }
        if line.starts_with("palette = ") && line.contains("cubeplanet:moon_dust") {
            pre_optics.push_str(KIESEL_PALETTE_BEFORE);
            pre_optics.push('\n');
            continue;
        }
        pre_optics.push_str(line);
        pre_optics.push('\n');
    }
    assert_eq!(omitted, 6 * 5);
    assert_eq!(omitted_craters, 1);
    let original = SystemDef::from_toml(&pre_optics, &path).expect("valid home system before C-E5");
    assert_eq!(original.canonical_hash(), 13254411290689743043);
    let table = SoiTable::new(s);
    let soi = &table;
    for n in [1, 4, 9] {
        let mut streams: [Vec<u8>; 4] = Default::default();
        thread::scope(|scope| {
            let workers: Vec<_> = (0..n)
                .map(|worker| {
                    scope.spawn(move || {
                        let mut part = Default::default();
                        for i in worker * 10000 / n..(worker + 1) * 10000 / n {
                            query(s, soi, i, &mut part);
                        }
                        part
                    })
                })
                .collect();
            for w in workers {
                for (dest, part) in streams.iter_mut().zip(w.join().unwrap()) {
                    dest.extend(part);
                }
            }
        });
        let [states, density, frames, events] = streams.map(|bytes| hash_bytes(&bytes));
        assert_eq!(
            [states, density, frames, events, s.canonical_hash()],
            [
                6837358076015174474,
                // Air density and the system hash changed with C1's home.toml values (2026-11-30).
                18060070027870220213,
                13793690577155781222,
                1510625610354996507,
                // C-E5, LICHT §6.1: explicit optical coefficients on the six atmospheres.
                // 2026-12-20: Kiesel's craters, ground and dry water plane.
                11331498094758896290
            ],
            "workers {n}"
        );
    }
}
