use super::*;
use crate::{BodyDetails, SystemDef, fixtures};
use cp_core::ids::BodyId;

#[test]
fn column_agrees_with_independent_midpoint_integration() {
    let sys = fixtures::system();
    let air = sys.atmosphere(BodyId(1)).unwrap();
    let top = air.def().top;
    let integral = |a: f64| {
        let step = (top - a) / 65536.0;
        (0..65536)
            .map(|i| air.density_at_altitude(a + (f64::from(i) + 0.5) * step) * step)
            .sum::<f64>()
    };
    for a in [-8000., -1000., 0., 1300., 6000., 7900., 8000.] {
        assert!((air.column_fraction(a) - integral(a) / integral(0.)).abs() < 2e-9);
    }
    let bodies = fixtures::bodies();
    let mut details: Vec<_> = bodies.iter().map(BodyDetails::for_body).collect();
    details[1].atmosphere.as_mut().unwrap().scale_height = 1e-20;
    let thin = SystemDef::new_detailed("test:thin", "Thin air", bodies, details).unwrap();
    let air = thin.atmosphere(BodyId(1)).unwrap();
    assert!((air.column_fraction(1e-20) - det::exp(-1.0)).abs() < 1e-14);
}
