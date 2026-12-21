//! Tests of the system file schema: the fixture file reads as the fixture built in code, and
//! every schema or rule violation names the file, the line, the definition and the key.

use super::*;
use crate::fixtures;

const FILE: &str = "systems/test.toml";

#[test]
fn u7_new_parameters_are_typed_and_located() {
    for (after, key, value, item) in [
        ("[system]", "distance_scale", "0", "system"),
        ("[system]", "galactic_tilt_deg", "nan", "system"),
        ("[system]", "galactic_node_deg", "inf", "system"),
        ("kind = \"star\"", "temperature_k", "499", "body `test:sun`"),
        (
            "kind = \"star\"",
            "luminosity_solar",
            "nan",
            "body `test:sun`",
        ),
        ("kind = \"planet\"", "albedo", "1.01", "body `test:home`"),
        (
            "kind = \"planet\"",
            "tint",
            "\"#12é456\"",
            "body `test:home`",
        ),
        ("kind = \"moon\"", "atmosphere", "{}", "body `test:moon`"),
        (
            "kind = \"star\"",
            "generator_params",
            "{}",
            "body `test:sun`",
        ),
    ] {
        let marker = format!("{key} = {value}");
        let text = edited(after, &format!("{after}\n{marker}"));
        assert_failure(&text, &marker, item, key, "");
    }
    for (key, value) in [
        ("surface_density_kg_m3", "0"),
        ("scale_height_m", "-1"),
        ("taper_m", "9000"),
        ("extinction", "[1,2]"),
        ("rayleigh_per_m", "[1,0,1]"),
        ("mie_per_m", "-1"),
        ("mie_g", "nan"),
        ("absorption_per_m", "[1,2,inf]"),
        ("tint", "true"),
        ("unknown", "1"),
    ] {
        let marker = format!("{key} = {value}");
        let text = edited(
            "[body.orbit]",
            &format!("[body.atmosphere]\n{marker}\n[body.orbit]"),
        );
        assert_failure(
            &text,
            &marker,
            "body `test:home`",
            &format!("atmosphere.{key}"),
            "",
        );
    }
    let text = edited(
        "atmosphere_height_m = 8000.0",
        "atmosphere_height_m = 30000.0",
    );
    assert_failure(
        &text,
        "atmosphere_height_m",
        "body `test:home`",
        "atmosphere_height_m",
        "Kepler",
    );
    // Periapsis 52 km fits the former (sqrt(3)R + top) bounds, but intersects
    // the conservative sqrt(3)(R + top) parent + moon bounds.
    let text = edited("120_000.0", "53061.22448979592");
    assert_failure(
        &text,
        "53061.22448979592",
        "body `test:moon`",
        "orbit.semi_major_axis_m",
        "too close",
    );
}

#[test]
fn u7_opaque_nested_generator_parameters_and_hash() {
    let input = |params: &str| {
        edited(
            "[body.orbit]",
            &format!("[body.generator_params]\n{params}\n[body.orbit]"),
        )
    };
    let a = parse(&input("tree = false\nconfig = [{ b = 2, a = 'x' }, -0.0]")).unwrap();
    let b = parse(&input("config = [{ a = 'x', b = 2 }, -0.0]\ntree = false")).unwrap();
    let c = parse(&input("config = [{ a = 'x', b = 2 }, 0.0]\ntree = false")).unwrap();
    let params = |s: &SystemDef| s.details(BodyId(1)).generator_params.clone();
    assert_eq!(params(&a).hash(), params(&b).hash());
    assert_ne!(params(&a).hash(), params(&c).hash());
    assert_eq!(params(&a).get("tree"), Some(&ParamValue::Boolean(false)));
    assert_eq!(
        params(&a).iter().map(|(k, _)| k).collect::<Vec<_>>(),
        ["config", "tree"]
    );
}

#[test]
fn u7_stores_e5_optics_and_rejects_the_kepler_boundary_itself() {
    let atmosphere = "[body.atmosphere]\nrayleigh_per_m = [1e-6, 2e-6, 3e-6]\nmie_per_m = 4e-6\nmie_g = 0.8\nabsorption_per_m = [2e-5, 1e-5, 3e-5]\ntint = [0.6, 0.8, 1.0]\n[body.orbit]";
    let sys = parse(&edited("[body.orbit]", atmosphere)).unwrap();
    let id = BodyId(1);
    let air = sys.atmosphere(id).unwrap().def();
    assert_eq!(air.rayleigh, Some([1e-6, 2e-6, 3e-6]));
    assert_eq!(air.mie, Some(4e-6));
    assert_eq!(air.mie_g, Some(0.8));
    assert_eq!(air.absorption, Some([2e-5, 1e-5, 3e-5]));
    assert_eq!(air.tint, Some([0.6, 0.8, 1.0]));
    let boundary = sys.kepler_radius(id) - sys.body(id).reference_radius();
    let text = edited(
        "atmosphere_height_m = 8000.0",
        &format!("atmosphere_height_m = {boundary}"),
    );
    assert_failure(
        &text,
        "atmosphere_height_m",
        "body `test:home`",
        "atmosphere_height_m",
        "Kepler",
    );
}

fn parse(text: &str) -> Result<SystemDef, UniverseError> {
    SystemDef::from_toml(text, Path::new(FILE))
}

/// The fixture file with the first occurrence of `old` replaced by `new`.
fn edited(old: &str, new: &str) -> String {
    assert!(fixtures::TOML.contains(old), "the fixture contains {old:?}");
    fixtures::TOML.replacen(old, new, 1)
}

/// 1-based line of the first occurrence of `needle` in `text`.
fn line_of(text: &str, needle: &str) -> u32 {
    let at = text.find(needle).expect("the needle occurs in the text");
    u32::try_from(text[..at].matches('\n').count() + 1).unwrap()
}

struct Failure {
    line: u32,
    item: String,
    key: Option<String>,
    message: String,
    text: String,
}

fn failure(text: &str) -> Failure {
    match parse(text).expect_err("the file must be rejected") {
        error @ UniverseError::Definition { .. } => {
            let rendered = error.to_string();
            let UniverseError::Definition {
                file,
                line,
                item,
                key,
                message,
            } = error
            else {
                unreachable!()
            };
            assert_eq!(file, Path::new(FILE));
            Failure {
                line,
                item,
                key,
                message,
                text: rendered,
            }
        }
        other => panic!("expected a definition error, got {other}"),
    }
}

/// Checks a rejected edit: the error is at the line of `at` in the edited text.
fn assert_failure(text: &str, at: &str, item: &str, key: &str, message: &str) {
    let failure = failure(text);
    assert_eq!(failure.line, line_of(text, at), "{}", failure.text);
    assert_eq!(failure.item, item, "{}", failure.text);
    assert_eq!(failure.key.as_deref(), Some(key), "{}", failure.text);
    assert!(
        failure.message.contains(message),
        "expected {message:?} in {}",
        failure.text
    );
    assert!(
        failure
            .text
            .starts_with(&format!("{FILE}:{}: ", failure.line))
    );
}

#[test]
fn the_fixture_file_reads_as_the_fixture_built_in_code() {
    let parsed = parse(fixtures::TOML).unwrap();
    assert_eq!(parsed, fixtures::system());
}

#[test]
fn defaults_of_optional_keys() {
    let text = edited("generator_seed = 7\ntidally_locked", "tidally_locked");
    let system = parse(&text).unwrap();
    let moon = system.body(BodyId(2)).cube().unwrap();
    assert_eq!(moon.generator_seed, hash_str("test:moon"));
    let outer = system.body(BodyId(3));
    assert_eq!(
        outer.rotation,
        Rotation::Uniform {
            period: 10_800.0,
            phase: 0.0
        }
    );
    // Integers are numbers too, and `tidally_locked = false` is a uniform rotation.
    let text = edited(
        "rotation_period_s = 10800.0",
        "rotation_period_s = 10800\ntidally_locked = false",
    );
    assert_eq!(parse(&text).unwrap(), fixtures::system());
}

#[test]
fn unknown_keys_are_errors() {
    let text = edited(
        "axial_tilt_deg = 23.5",
        "axial_tilt_deg = 23.5\ncolour = \"blue\"",
    );
    assert_failure(
        &text,
        "colour",
        "body `test:home`",
        "colour",
        "unknown key; expected one of `key`, `display_name`",
    );
    let text = edited(
        "mean_anomaly_deg = 270.0",
        "mean_anomaly_deg = 270.0\nlongitude_deg = 3",
    );
    assert_failure(
        &text,
        "longitude_deg",
        "body `test:home`",
        "orbit.longitude_deg",
        "unknown key; expected one of `semi_major_axis_m`",
    );
    let text = edited(
        "display_name = \"Test system\"",
        "display_name = \"Test system\"\nauthor = \"me\"",
    );
    assert_failure(&text, "author", "system", "author", "unknown key");
    let text = format!("{}\n[planets]\nx = 1\n", fixtures::TOML);
    assert_failure(&text, "[planets]", "top level", "planets", "unknown key");
    // The inline orbit table of the moon is checked the same way.
    let text = edited(
        "mean_anomaly_deg = 270.0 }",
        "mean_anomaly_deg = 270.0, extra = 1 }",
    );
    assert_failure(
        &text,
        "orbit = {",
        "body `test:moon`",
        "orbit.extra",
        "unknown key",
    );
}

#[test]
fn missing_keys_and_wrong_types_are_errors() {
    let text = edited("surface_gravity_m_s2 = 9.81\n", "");
    let header = "[[body]]\nkey = \"test:home\"";
    assert_failure(
        &text,
        header,
        "body `test:home`",
        "surface_gravity_m_s2",
        "missing",
    );
    let text = edited("edge_m = 40_960", "edge_m = \"big\"");
    assert_failure(
        &text,
        "edge_m",
        "body `test:home`",
        "edge_m",
        "must be an integer, found a string",
    );
    let text = edited("edge_m = 40_960", "edge_m = 40960.0");
    assert_failure(
        &text,
        "edge_m = 4",
        "body `test:home`",
        "edge_m",
        "found a float",
    );
    let text = edited("edge_m = 40_960", "edge_m = -2");
    assert_failure(
        &text,
        "edge_m = -2",
        "body `test:home`",
        "edge_m",
        "must be a positive number of metres, found -2",
    );
    let text = edited("grid_offset = 1365", "grid_offset = 3000000000");
    assert_failure(
        &text,
        "grid_offset",
        "body `test:home`",
        "grid_offset",
        "32-bit",
    );
    let text = edited("kind = \"planet\"", "kind = \"comet\"");
    assert_failure(
        &text,
        "\"comet\"",
        "body `test:home`",
        "kind",
        "not a body kind",
    );
    let text = edited("surface_gravity_m_s2 = 9.81", "surface_gravity_m_s2 = true");
    assert_failure(
        &text,
        "= true",
        "body `test:home`",
        "surface_gravity_m_s2",
        "must be a number, found a boolean",
    );
    let text = edited(
        "rotation_period_s = 43_200",
        "rotation_period_s = 9007199254740993",
    );
    assert_failure(
        &text,
        "9007199254740993",
        "body `test:sun`",
        "rotation_period_s",
        "too large to be represented exactly",
    );
    let text = edited("generator_seed = 7", "generator_seed = -7");
    assert_failure(
        &text,
        "-7",
        "body `test:home`",
        "generator_seed",
        "at least 0",
    );
    let text = edited("tidally_locked = true", "tidally_locked = 1");
    assert_failure(
        &text,
        "= 1\n",
        "body `test:moon`",
        "tidally_locked",
        "a boolean",
    );
    let text = edited("axial_tilt_deg = 0", "axial_tilt_deg = 0\norbit = 5");
    assert_failure(
        &text,
        "orbit = 5",
        "body `test:sun`",
        "orbit",
        "must be a table",
    );
    // (Keys after a header belong to its table, so a top-level key comes first.)
    let text = "body = 5\n[system]\nkey = \"a:b\"\ndisplay_name = \"A\"\n";
    assert_failure(text, "body", "top level", "body", "an array of tables");
    let text = "[[body]]\nkey = \"a:b\"\n";
    assert_failure(text, "[[body]]", "top level", "system", "missing");
    // A body whose key is not even a string is named by its index.
    let text = edited("key = \"test:moon\"", "key = 5");
    assert_failure(&text, "key = 5", "body #2", "key", "must be a string");
}

#[test]
fn keys_that_do_not_belong_to_the_kind_are_errors() {
    let text = edited("axial_tilt_deg = 0", "axial_tilt_deg = 0\nedge_m = 10");
    assert_failure(
        &text,
        "edge_m = 10",
        "body `test:sun`",
        "edge_m",
        "only planets and moons",
    );
    let text = edited(
        "axial_tilt_deg = 23.5",
        "axial_tilt_deg = 23.5\nradius_m = 5.0",
    );
    assert_failure(
        &text,
        "radius_m = 5.0",
        "body `test:home`",
        "radius_m",
        "only stars have a radius",
    );
    let text = edited("parent = \"test:sun\"", "parent = \"test:nowhere\"");
    assert_failure(
        &text,
        "test:nowhere",
        "body `test:home`",
        "parent",
        "no body of this file has the key `test:nowhere`",
    );
    let text = edited(
        "tidally_locked = true",
        "tidally_locked = true\nrotation_period_s = 100.0",
    );
    assert_failure(
        &text,
        "tidally_locked",
        "body `test:moon`",
        "tidally_locked",
        "remove `rotation_period_s`",
    );
    let text = edited(
        "tidally_locked = true",
        "tidally_locked = true\nrotation_phase_deg = 3.0",
    );
    assert_failure(
        &text,
        "rotation_phase_deg = 3.0",
        "body `test:moon`",
        "rotation_phase_deg",
        "no free phase",
    );
    for (line, message) in [
        ("locked_direction = [-1, 1]", "three components"),
        ("locked_direction = [-1, 1, \"z\"]", "numeric components"),
        ("locked_direction = \"corner\"", "an array of three numbers"),
        ("locked_direction = [0, 0, 0]", "not all zero"),
    ] {
        assert_failure(
            &edited(
                "tidally_locked = true",
                &format!("tidally_locked = true\n{line}"),
            ),
            "locked_direction",
            "body `test:moon`",
            "locked_direction",
            message,
        );
    }
    let text = edited(
        "tidally_locked = true",
        "rotation_period_s = 100.0\nlocked_direction = [-1, 1, 1]",
    );
    assert_failure(
        &text,
        "locked_direction",
        "body `test:moon`",
        "locked_direction",
        "only a body with `tidally_locked = true`",
    );
    let text = edited("rotation_period_s = 10800.0\n", "");
    assert_failure(
        &text,
        "[[body]]\nkey = \"test:outer\"",
        "body `test:outer`",
        "rotation_period_s",
        "tidally_locked = true",
    );
}

#[test]
fn rule_violations_point_at_the_offending_key() {
    let text = edited("edge_m = 40_960", "edge_m = 40_961");
    assert_failure(&text, "edge_m", "body `test:home`", "edge_m", "even");
    let text = edited("eccentricity = 0.03", "eccentricity = 1.5");
    assert_failure(
        &text,
        "eccentricity = 1.5",
        "body `test:outer`",
        "orbit.eccentricity",
        "below 1",
    );
    // A rule about the whole orbit points at its table.
    let text = edited(
        "semi_major_axis_m = 11_000_000.0",
        "semi_major_axis_m = 8_500_000.0",
    );
    let orbit_header = text.rfind("[body.orbit]").unwrap();
    let overlap = failure(&text);
    assert_eq!(overlap.key.as_deref(), Some("orbit"));
    assert_eq!(
        overlap.line,
        u32::try_from(text[..orbit_header].matches('\n').count() + 1).unwrap()
    );
    assert!(overlap.message.contains("overlaps"), "{}", overlap.text);
    let text = edited("key = \"test:system\"", "key = \"System\"");
    assert_failure(
        &text,
        "key = \"System\"",
        "system",
        "key",
        "not a valid key",
    );
    let text = edited("key = \"test:outer\"", "key = \"test:home\"");
    let duplicate = failure(&text);
    assert_eq!(
        duplicate.line,
        line_of(&text, "key = \"test:home\"\ndisplay_name = \"Outer\"")
    );
    assert!(
        duplicate.message.contains("defined twice"),
        "{}",
        duplicate.text
    );
    // A lock that cannot keep its face towards the parent points at `tidally_locked`.
    let text = edited("axial_tilt_deg = 7.5", "axial_tilt_deg = 89.0");
    assert_failure(
        &text,
        "tidally_locked",
        "body `test:moon`",
        "tidally_locked",
        "stays below 90 degrees",
    );
    // A parent defined after its child.
    let text = edited("parent = \"test:home\"", "parent = \"test:outer\"");
    assert_failure(
        &text,
        "parent = \"test:outer\"",
        "body `test:moon`",
        "parent",
        "must be defined before",
    );
}

#[test]
fn syntax_errors_name_line_and_column() {
    let text = edited("edge_m = 40_960", "edge_m = 40__960");
    match parse(&text).unwrap_err() {
        UniverseError::Syntax {
            file,
            line,
            column,
            message,
        } => {
            assert_eq!(file, Path::new(FILE));
            assert_eq!((line, column), (line_of(&text, "edge_m"), 10));
            assert!(message.contains("not a valid value"), "{message}");
        }
        other => panic!("expected a syntax error, got {other}"),
    }
}
