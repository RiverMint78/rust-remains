//! Optional security on an object precedes its lock and ordinary action.
use super::*;
use crate::room::Trap;

impl Object {
    pub(crate) fn active_trap(&self) -> Option<Trap> {
        self.trap.filter(Trap::active)
    }

    // Electronic access and an alarm are alternative challenges on a
    // terminal. Keep the sampled lock metadata for the save validator.
    // A quest key or sealed story lock always takes precedence.
    pub(in crate::play) fn select_terminal_security(&mut self) {
        if !matches!(self.kind, Kind::Terminal | Kind::Checkpoint)
            || !self.trap.is_some_and(|trap| trap.initial > 0)
        {
            return;
        }
        if self.lock.initial >= 100 || !self.lock_key.is_empty() {
            self.trap = None;
        } else {
            self.lock.level = 0;
        }
    }

    pub(in crate::play) fn challenge(&self) -> u32 {
        let trap = self.trap.map_or(0, |trap| 2 * u32::from(trap.initial));
        if matches!(self.kind, Kind::Terminal | Kind::Checkpoint) && trap != 0 {
            trap
        } else {
            self.lock.challenge() + trap
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Outcome {
    Triggered,
    Retry,
    Cleared,
}

impl Trap {
    pub(in crate::play) fn mine(rank: u8) -> Self {
        Self {
            initial: rank,
            level: rank,
            base: rank,
            fixed: true,
            ..Self::default()
        }
    }

    pub(crate) fn skill(self, stats: &Vitals) -> i32 {
        let key = if self.alarm { "signal" } else { "remine" };
        stats.bonuses.value(key, 1.) as i32
    }

    // Interact.act rolls a trigger first, then a harmless retry. Improve the
    // total success rate once, keeping the original split between failures.
    fn failure_rates(self, skill: i32) -> (f32, f32) {
        let gap = i32::from(self.level) - skill;
        let trigger = if gap > 0 {
            ((gap + 1) as f32 * 0.15).min(1.)
        } else {
            0.
        };
        let retry = ((gap + 2) as f32 * 0.2).clamp(0., 1.);
        let base = (1. - trigger) * (1. - retry);
        let success = self.failures.chance(base);
        if success == base {
            return (trigger, retry);
        }
        let failed = 1. - success;
        if failed == 0. {
            return (0., 0.);
        }
        let trigger = trigger * failed / (1. - base);
        (trigger, (failed - trigger) / (1. - trigger))
    }

    fn outcome(&mut self, skill: i32, rng: &mut fastrand::Rng) -> Outcome {
        let (trigger, retry) = self.failure_rates(skill);
        if rng.f32() < trigger {
            Outcome::Triggered
        } else if rng.f32() < retry {
            self.failures.record();
            Outcome::Retry
        } else {
            Outcome::Cleared
        }
    }

    pub(super) fn disarm(
        &mut self,
        skill: i32,
        foot: Vec2,
        (tick, focus): (&mut loot::LootContext, &mut Focus),
    ) -> Outcome {
        let outcome = self.outcome(skill, &mut tick.rolls.rng());
        let notice = match (self.alarm, outcome) {
            (true, Outcome::Triggered) => "info/signalZhopa",
            (true, Outcome::Retry) => "info/signalFail",
            (true, Outcome::Cleared) => "info/signalOff",
            (false, Outcome::Triggered) => "info/remineZhopa",
            (false, Outcome::Retry) => "info/remineFail",
            (false, Outcome::Cleared) => "info/remine",
        };
        focus.notify(notice).at = Some(foot);
        #[cfg(feature = "client")]
        if fastrand::f32() < 0.25 {
            let text = match outcome {
                Outcome::Triggered => "zhopa",
                Outcome::Retry => "fail",
                Outcome::Cleared => "success",
            };
            focus.remark.get_or_insert(text);
        }
        // On failure, tripping the security or arming the mine spends it.
        if outcome == Outcome::Cleared {
            self.level = 0;
        }
        outcome
    }
}

#[test]
fn disarm_retries_raise_total_success_once_and_cap_it() {
    let mut trap = Trap::mine(2);
    let mut rng = fastrand::Rng::with_seed(3);
    let success = |trap: Trap| {
        let (trigger, retry) = trap.failure_rates(1);
        (1. - trigger) * (1. - retry)
    };
    // One rank below the trap, 30% trigger then 60% retry gives 28%
    // raw success. Each retry adds 2.8 percentage points.
    assert!((success(trap) - 0.28).abs() < 1e-6);
    let mut retry = (0..100)
        .find_map(|_| {
            let mut attempt = trap;
            (attempt.outcome(1, &mut rng) == Outcome::Retry).then_some(attempt)
        })
        .unwrap();
    assert!((success(retry) - 0.308).abs() < 1e-6);
    for _ in 0..25 {
        retry.failures.record();
    }
    assert_eq!(retry.outcome(1, &mut rng), Outcome::Cleared);
    trap.alarm = true;
    assert!((success(trap) - 0.28).abs() < 1e-6);
    let mut difficult = Trap::mine(4);
    difficult.failures.record();
    assert_eq!(success(difficult), 0.);
}
