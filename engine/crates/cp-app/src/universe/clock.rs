use cp_core::time::{FixedClock, TICK_DT, Tick};
use cp_universe::SimTime;
#[derive(Default)]
pub(super) struct Clock {
    real: FixedClock,
    pub time: SimTime,
}
impl Clock {
    pub fn set(&mut self, t: SimTime) {
        self.real.reset();
        self.real.advance(t.frac * TICK_DT);
        self.time = t
    }
    pub fn advance(&mut self, dt: f64, warp: u32) {
        if warp == 0 {
            return;
        }
        let plan = self.real.advance(dt);
        self.time = SimTime::new(
            self.time.tick + u64::from(plan.steps) * u64::from(warp),
            if warp == 1 { plan.alpha } else { 0.0 },
        );
    }
}
pub(super) fn instant(epoch: Tick, s: f64) -> SimTime {
    let ticks = s.max(0.0) * 60.0;
    SimTime::new(epoch + ticks as u64, ticks.fract())
}
