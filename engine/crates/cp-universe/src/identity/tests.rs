use super::*;
use crate::{ParamValue, fixtures};

#[test]
fn key_order_remap_and_malformed_dictionaries() {
    let old = SystemDef::new(
        "test:system",
        "Test",
        vec![fixtures::sun(), fixtures::outer()],
    )
    .unwrap();
    let new = fixtures::system();
    let t = BodyTable::new(&old);
    let mut bytes = Vec::new();
    t.write(&mut bytes);
    let loaded = BodyTable::read(&bytes, &new).unwrap();
    assert_eq!(loaded.persistent(BodyId(1)), None);
    for id in old.ids() {
        assert_eq!(
            loaded.body(t.persistent(id).unwrap()),
            new.find(&old.body(id).key)
        );
    }
    let mut again = Vec::new();
    loaded.write(&mut again);
    assert_eq!(again, bytes);
    for i in 0..bytes.len() {
        assert!(BodyTable::read(&bytes[..i], &new).is_err());
    }
    bytes.push(0);
    assert!(BodyTable::read(&bytes, &new).is_err());
    for pair in [
        ["test:sun", "test:sun"],
        ["test:sun", "test:outer"],
        ["test:missing", "test:sun"],
    ] {
        let mut b = 2u32.to_le_bytes().to_vec();
        for key in pair {
            string(&mut b, key);
        }
        assert!(BodyTable::read(&b, &new).is_err());
    }
    assert!(BodyTable::read(&[1, 0, 0, 0, 1, 0, 0, 0, 255], &new).is_err());
    assert!(BodyTable::read(&u32::MAX.to_le_bytes(), &new).is_err());
}
#[test]
fn resolved_content_is_independent_of_ids_and_sensitive_to_settings() {
    let original = fixtures::system();
    let mut bodies = fixtures::bodies();
    bodies.swap(2, 3);
    let reordered =
        SystemDef::new(original.key(), original.display_name(), bodies.clone()).unwrap();
    assert_eq!(original.canonical_hash(), reordered.canonical_hash());
    let mut details: Vec<_> = bodies.iter().map(BodyDetails::for_body).collect();
    details[1]
        .generator_params
        .0
        .insert("seed".into(), ParamValue::Integer(3));
    let mut changed =
        SystemDef::new_detailed(original.key(), original.display_name(), bodies, details).unwrap();
    assert_ne!(original.canonical_hash(), changed.canonical_hash());
    let before = changed.canonical_hash();
    changed.configure_sky(None, 0.1, 0.2);
    assert_ne!(before, changed.canonical_hash());
}
#[test]
fn each_authored_field_changes_the_fingerprint() {
    let system = fixtures::system();
    let fingerprint = |b: &BodyDef, d: &BodyDetails| {
        let mut bytes = Vec::new();
        body_bytes(&mut bytes, &system, b, d);
        hash_bytes(&bytes)
    };
    let body = fixtures::home();
    let details = BodyDetails::for_body(&body);
    let original = fingerprint(&body, &details);
    // Mutate one field at a time; validation of these fields has its own schema tests.
    macro_rules! mutate {
        ($target:ident, $change:expr) => {{
            let mut $target = body.clone();
            $change;
            assert_ne!(
                original,
                fingerprint(&$target, &details),
                stringify!($change)
            );
        }};
    }
    mutate!(b, b.key.push('x'));
    mutate!(b, b.display_name.push('!'));
    mutate!(b, b.kind = crate::BodyKind::Moon);
    mutate!(b, b.parent = Some(BodyId(2)));
    mutate!(b, b.surface_gravity += 0.1);
    mutate!(b, b.axial_tilt += 0.1);
    mutate!(b, b.rotation = Rotation::Synchronous);
    // Every form of the lock has its own identity, and so has every direction.
    let forms = [
        Rotation::Synchronous,
        Rotation::SynchronousToward([-1.0, 0.0, 0.0]),
        Rotation::SynchronousToward([-1.0, 1.0, 1.0]),
        Rotation::SynchronousToward([-1.0, 1.0, -1.0]),
    ]
    .map(|rotation| {
        fingerprint(
            &BodyDef {
                rotation,
                ..body.clone()
            },
            &details,
        )
    });
    for (i, a) in forms.iter().enumerate() {
        assert!(!forms[i + 1..].contains(a), "{i}");
    }
    for field in 0..2 {
        let mut b = body.clone();
        let Rotation::Uniform { period, phase } = &mut b.rotation else {
            unreachable!()
        };
        *[period, phase][field] += 0.1;
        assert_ne!(original, fingerprint(&b, &details));
    }
    for field in 0..6 {
        let mut b = body.clone();
        let o = b.orbit.as_mut().unwrap();
        *[
            &mut o.semi_major_axis,
            &mut o.eccentricity,
            &mut o.inclination,
            &mut o.ascending_node,
            &mut o.periapsis_argument,
            &mut o.mean_anomaly_at_epoch,
        ][field] += 0.1;
        assert_ne!(original, fingerprint(&b, &details));
    }
    for field in 0..6 {
        let mut b = body.clone();
        let BodyShape::Cube(c) = &mut b.shape else {
            unreachable!()
        };
        match field {
            0 => c.edge += 2,
            1 => c.sea_level += 0.1,
            2 => c.grid_offset += 1,
            3 => c.atmosphere_height += 1.0,
            4 => c.generator.push('a'),
            _ => c.generator_seed += 1,
        }
        assert_ne!(original, fingerprint(&b, &details));
    }
    for field in 0..12 {
        let mut d = details.clone();
        let a = d.atmosphere.as_mut().unwrap();
        match field {
            0 => d.photometry.albedo += 0.1,
            1 => d.photometry.tint[1] = 0.5,
            2 => a.top += 1.0,
            3 => a.surface_density += 0.1,
            4 => a.scale_height += 1.0,
            5 => a.taper += 1.0,
            6 => a.extinction[2] += 0.1,
            7 => a.rayleigh = Some([0.1; 3]),
            8 => a.mie = Some(0.1),
            9 => a.mie_g = Some(0.1),
            10 => a.absorption = Some([0.1; 3]),
            _ => a.tint = Some([0.1; 3]),
        }
        assert_ne!(original, fingerprint(&body, &d), "details field {field}");
    }
    let sun = fixtures::sun();
    let star = BodyDetails::for_body(&sun);
    for field in 0..3 {
        let mut b = sun.clone();
        let mut d = star.clone();
        let light = d.star_light.as_mut().unwrap();
        match field {
            0 => b.shape = BodyShape::Sphere { radius: 89000.0 },
            1 => light.temperature += 1.0,
            _ => light.luminosity_solar += 0.1,
        }
        assert_ne!(fingerprint(&sun, &star), fingerprint(&b, &d));
    }
    for (key, name, scale, tilt, node) in [
        (
            "test:renamed",
            "Test system",
            system.distance_scale(),
            0.0,
            0.0,
        ),
        (system.key(), "Renamed", system.distance_scale(), 0.0, 0.0),
        (system.key(), system.display_name(), 3.0, 0.0, 0.0),
        (
            system.key(),
            system.display_name(),
            system.distance_scale(),
            0.1,
            0.0,
        ),
        (
            system.key(),
            system.display_name(),
            system.distance_scale(),
            0.0,
            0.1,
        ),
    ] {
        let mut changed = SystemDef::new(key, name, fixtures::bodies()).unwrap();
        changed.configure_sky(Some(scale), tilt, node);
        assert_ne!(system.canonical_hash(), changed.canonical_hash());
    }
}
