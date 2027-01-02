//! Shared lock rules for direct use, the timed attempt and the hover label.
use super::*;

#[derive(Clone, Copy)]
pub(crate) enum LockAccess {
    Key,
    Requires(&'static str),
    Attempt(Option<i32>),
}

#[derive(Clone, Copy)]
pub(crate) enum Bypass {
    Alarm,
    Item {
        id: crate::catalog::Id,
        notice: &'static str,
        #[cfg(feature = "client")]
        hint: &'static str,
    },
}

#[cfg(feature = "client")]
impl Bypass {
    pub(crate) fn hint(self) -> &'static str {
        match self {
            Self::Alarm => "gui/actalarm",
            Self::Item { hint, .. } => hint,
        }
    }
}

impl Object {
    /// A trial key gates entry for ordinary characters. Debug access belongs
    /// to the character, even when the room came from a locked snapshot.
    pub(crate) fn needs_unlock(&self, stats: &Vitals) -> bool {
        self.lock.level > 0
            && !(self.kind == Kind::Trial
                && !self.lock_key.is_empty()
                && stats.progress.rules.debug)
    }

    pub(in crate::play) fn unlock_with_key(
        &mut self,
        bag: &Inventory,
        catalog: &Catalog,
        journey: &Journey,
    ) -> bool {
        if self.lock.level <= 0 || !self.has_key(bag, catalog, journey) {
            return false;
        }
        self.lock.level = 0;
        true
    }

    fn has_key(&self, bag: &Inventory, catalog: &Catalog, _journey: &Journey) -> bool {
        !self.lock_key.is_empty()
            && catalog
                .find(GoodKind::Item, &self.lock_key, 0)
                .is_some_and(|id| {
                    #[cfg(feature = "coop")]
                    if _journey.campaign.read().party.host_keys.contains(&id) {
                        return true;
                    }
                    bag.quantity(id) > 0
                })
    }

    // Consulted after traps and before a hold. A key even works on a
    // jammed lock. Missing mastery stops immediately, but missing tools
    // still take the full attempt and give noPoss at the end.
    pub(crate) fn lock_access(
        &self,
        stats: &Vitals,
        bag: &Inventory,
        catalog: &Catalog,
        journey: &Journey,
    ) -> Option<LockAccess> {
        if self.has_key(bag, catalog, journey) {
            Some(LockAccess::Key)
        } else if self.lock.kind == 0 || self.lock.level >= 100 {
            None
        } else if let Some(name) = self.lock.missing_mastery(stats) {
            Some(LockAccess::Requires(name))
        } else {
            Some(LockAccess::Attempt(self.lock.skill(stats)))
        }
    }

    // Interact.needRuna also permits jammed locks and a player without
    // lockpicking tools. Easy locks do not consume a rare bypass item.
    pub(crate) fn bypass(
        &self,
        distance: f32,
        journey: &Journey,
        stats: &Vitals,
        bag: &Inventory,
        catalog: &Catalog,
    ) -> Option<Bypass> {
        let lock = &self.lock;
        if distance > REACH || !self.offers_action(journey) {
            return None;
        }
        // Interact.needRuna handles alarms before lock or inventory checks.
        // Any other active security layer blocks a lock bypass entirely.
        if let Some(trap) = self.active_trap() {
            return trap.alarm.then_some(Bypass::Alarm);
        }
        if lock.no_bypass || !self.needs_unlock(stats) {
            return None;
        }
        let (key, notice) = match lock.kind {
            1 => ("runa", "info/useRuna"),
            2 => ("reboot", "info/useReboot"),
            _ => return None,
        };
        let id = catalog.find(GoodKind::Item, key, 0)?;
        if bag.quantity(id) == 0
            || lock.missing_mastery(stats).is_none()
                && lock
                    .skill(stats)
                    .is_some_and(|skill| lock.level - skill <= 1)
        {
            return None;
        }
        Some(Bypass::Item {
            id,
            notice,
            #[cfg(feature = "client")]
            hint: if lock.kind == 1 {
                "gui/runa"
            } else {
                "gui/reboot"
            },
        })
    }
}

impl Lock {
    // Interact.discharge adds 50 to the previous voltage. Field locks
    // store the remaining increments in the existing attempt counter.
    pub(super) fn discharge_power(&mut self, difficulty: f32) -> f32 {
        let mech_level = difficulty / 4.;
        let previous = 10 - self.attempts.clamp(0, 10);
        self.attempts = (self.attempts - 1).max(0);
        (30. + mech_level * 20. + 50. * previous as f32).min(500.)
    }

    // Pers.getLockTip. Physical locks require a tool even at high skill.
    fn skill(&self, stats: &Vitals) -> Option<i32> {
        let key = match self.kind {
            1 if stats.bonuses.value("possLockPick", 0.) > 0. => "lockPick",
            2 => "hacker",
            4 | 5 => "repair",
            _ => return None,
        };
        Some(stats.bonuses.value(key, 0.) as i32)
    }

    // Pers.getLockMaster is independent of tools and effective skill points.
    fn missing_mastery(&self, stats: &Vitals) -> Option<&'static str> {
        let (key, skill) = match self.kind {
            1 => ("unlockMaster", "eff/lockpick"),
            2 => ("hackerMaster", "eff/science"),
            _ => return None,
        };
        (self.mastery > 0 && stats.bonuses.value(key, 0.) < f32::from(self.mastery))
            .then_some(skill)
    }

    pub(in crate::play) fn success_chance(&self, stats: &Vitals, skill: i32) -> f32 {
        self.failures.chance(self.base_chance(stats, skill))
    }

    pub(crate) fn base_chance(&self, stats: &Vitals, skill: i32) -> f32 {
        const NORMAL: [f32; 7] = [0.9, 0.75, 0.5, 0.3, 0.15, 0.05, 0.01];
        const IMPROVED: [f32; 7] = [0.95, 0.8, 0.55, 0.35, 0.2, 0.08, 0.03];
        if self.missing_mastery(stats).is_some() {
            return 0.;
        }
        if self.kind == 4 {
            match self.level - skill {
                ..=-1 => 0.9,
                0 => 0.75,
                1 => 0.4,
                2 => 0.15,
                _ => 0.,
            }
        } else {
            match self.level - skill {
                ..=-3 => 1.,
                5.. => 0.,
                diff if stats.bonuses.value("upChance", 0.) > 0. => IMPROVED[(diff + 2) as usize],
                diff => NORMAL[(diff + 2) as usize],
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Key,
    Opened,
    NoTool,
    Retry,
    PinBroken,
    Reinforced,
    TerminalRetry(u32),
    Jammed,
    Discharged,
}

impl Outcome {
    pub(super) fn report(self, kind: u8, foot: Vec2, focus: &mut Focus) {
        let mut remaining = None;
        let (key, _line) = match (self, kind) {
            (Self::Key, 1) => ("info/unLockKey", None),
            (Self::Opened | Self::Key, 2) => ("info/unTermLock", Some("hack")),
            (Self::Opened | Self::Key, 4) => ("info/unRepLock", Some("success")),
            // Both language packs call the repair result unFixLock.
            (Self::Opened | Self::Key, 5) => ("info/unFixLock", Some("success")),
            (Self::Key, _) => return,
            (Self::Opened, _) => ("info/unLock", Some("unlock")),
            (Self::NoTool, _) => ("info/noPoss", None),
            (Self::Retry, 4) => ("info/unRepFail", Some("fail")),
            (Self::Retry, 5) => ("info/unFixFail", Some("fail")),
            (Self::Retry, _) => ("info/unLockFail", Some("fail")),
            (Self::PinBroken, _) => ("info/unLockFailP", Some("fail")),
            (Self::Reinforced, _) => ("info/unLockFailA", None),
            (Self::TerminalRetry(11..), _) => ("info/unTermLockFail2", None),
            (Self::TerminalRetry(1), _) => ("info/unTermLockFail1", Some("fail")),
            (Self::TerminalRetry(n), _) => {
                remaining = Some(n);
                ("info/unTermLockFail", Some("fail"))
            }
            (Self::Jammed, 2) => ("info/unLockBlock", Some("zhopa")),
            (Self::Jammed, 5) => ("info/unFixZhopa", Some("zhopa")),
            (Self::Jammed, _) => ("info/unLockZhopa", Some("zhopa")),
            (Self::Discharged, _) => ("info/unRepZhopa", Some("zhopa")),
        };
        let notice = focus.notify(key);
        notice.at = Some(foot);
        notice.value = remaining;

        // Interact.replic uses separate cosmetic rolls. Keys never speak.
        #[cfg(feature = "client")]
        if self != Self::Key
            && fastrand::f32() < 0.25
            && let Some(mut line) = _line
        {
            if self == Self::Opened && matches!(kind, 1 | 2) && fastrand::f32() < 0.8 {
                line = "success";
            }
            focus.remark.get_or_insert(line);
        }
    }
}

// The unlock and following activation are distinct presses without @once.
pub(super) fn unlock(
    lock: &mut Lock,
    skill: Option<i32>,
    stats: &Vitals,
    bag: &mut Inventory,
    catalog: &Catalog,
    rng: &mut fastrand::Rng,
) -> Outcome {
    let Some(skill) = skill else {
        return Outcome::NoTool;
    };
    let chance = lock.success_chance(stats, skill);
    if rng.f32() >= 1. - chance {
        lock.level = 0;
        return Outcome::Opened;
    }
    if chance > 0. {
        lock.failures.record();
    }
    if lock.kind == 2 {
        if lock.attempts == -100 {
            lock.attempts = stats.bonuses.value("hackAtt", 3.) as i32;
        }
        lock.attempts -= 1;
        if lock.attempts > 0 {
            return Outcome::TerminalRetry(lock.attempts as u32);
        }
        lock.level = 100;
        return Outcome::Jammed;
    }
    if lock.kind == 4 {
        lock.health -= 2. + rng.f32() * 4.;
        return if lock.health <= 0. {
            Outcome::Discharged
        } else {
            Outcome::Retry
        };
    }
    let mut base = (lock.level - skill).clamp(0, 2) as f32;
    let extra = base + 2.;
    // Interact.act repairs share the chance table, but failure damages
    // the mechanism directly. Neither pins nor lock-pick perks apply.
    if lock.kind == 5 {
        lock.health -= base + rng.f32() * extra;
        if lock.health <= 0. {
            lock.level = 100;
            return Outcome::Jammed;
        }
        return Outcome::Retry;
    }
    let pin = catalog
        .find(GoodKind::Item, "pin", 0)
        .filter(|&id| bag.quantity(id) > 0);
    let broken_pin = if let Some(id) = pin {
        let chance = stats.bonuses.value("pinBreak", 1.);
        (chance >= 1. || rng.f32() < chance) && bag.consume_one(id)
    } else {
        base += 2.;
        false
    };
    lock.health -= (base + rng.f32() * extra) * stats.bonuses.value("lockAtt", 1.);
    if lock.health <= 0. {
        lock.level = 100;
        Outcome::Jammed
    } else if broken_pin {
        Outcome::PinBroken
    } else if lock.health > 100. {
        Outcome::Reinforced
    } else {
        Outcome::Retry
    }
}

#[cfg(test)]
fn test_lock(kind: u8, level: u8) -> Lock {
    Lock {
        kind,
        level: i32::from(level),
        initial: level,
        mastery: 0,
        base: 1.,
        chance: 1.,
        low: 0.,
        difficulty: 0.,
        boost: false,
        health: 10.,
        attempts: -100,
        failures: default(),
        no_block: false,
        no_bypass: false,
    }
}

#[cfg(test)]
fn pin_catalog() -> Catalog {
    use crate::catalog::Role;
    Catalog::fixture(&[("pin", Role::Stack)])
}

#[test]
fn unknown_terminal_requires_science_without_lockpicking_tools() {
    let stats = Vitals::new(default());
    let mut lock = test_lock(2, 1);
    lock.mastery = 1;
    assert_eq!(lock.missing_mastery(&stats), Some("eff/science"));
    let skill = lock.skill(&stats).unwrap();
    assert_eq!(lock.success_chance(&stats, skill), 0.);
    lock.mastery = 0;
    assert!(lock.missing_mastery(&stats).is_none());
    assert!(lock.success_chance(&stats, skill) > 0.);
    lock.kind = 1;
    for _ in 0..21 {
        lock.failures.record();
    }
    // A fully learned lock still requires a screwdriver.
    assert!(lock.skill(&stats).is_none());
    lock.mastery = 1;
    assert_eq!(lock.missing_mastery(&stats), Some("eff/lockpick"));
}

#[test]
fn terminal_failures_count_down_once_and_warn_before_blocking() {
    let stats = Vitals::new(default());
    let catalog = pin_catalog();
    let mut bag = Inventory::default();
    let mut rng = fastrand::Rng::with_seed(1);
    let mut focus = Focus::default();
    let mut lock = test_lock(2, 5);
    for (before, after, key, count) in [
        (12, 11, "info/unTermLockFail2", None),
        (11, 10, "info/unTermLockFail", Some(10)),
        (-100, 2, "info/unTermLockFail", Some(2)),
        (2, 1, "info/unTermLockFail1", None),
        (1, 0, "info/unLockBlock", None),
    ] {
        lock.attempts = before;
        let outcome = unlock(&mut lock, Some(0), &stats, &mut bag, &catalog, &mut rng);
        outcome.report(lock.kind, Vec2::ZERO, &mut focus);
        assert_eq!(lock.attempts, after, "{key}");
        assert_eq!(lock.level == 100, after == 0);
        let notice = focus.notices.pop_front().unwrap();
        #[cfg(feature = "client")]
        assert_eq!(notice.key, key);
        assert_eq!(notice.value, count);
    }
}

#[test]
fn only_failed_picks_spend_pins_even_when_the_lock_jams() {
    let stats = Vitals::new(default());
    let catalog = pin_catalog();
    let pin = catalog.find(GoodKind::Item, "pin", 0).unwrap();
    let mut bag = Inventory::default();
    bag.add_stack(pin, 3);
    let mut rng = fastrand::Rng::with_seed(1);
    let mut attempt = |lock: &mut Lock, skill, bag: &mut Inventory| {
        unlock(lock, skill, &stats, bag, &catalog, &mut rng)
    };
    let mut lock = test_lock(1, 5);
    assert_eq!(attempt(&mut lock, None, &mut bag), Outcome::NoTool);
    assert_eq!(lock.health, 10.);
    assert_eq!(attempt(&mut lock, Some(8), &mut bag), Outcome::Opened);
    assert_eq!(lock.level, 0);
    for (kind, outcome, level) in [(4, Outcome::Discharged, 5), (5, Outcome::Jammed, 100)] {
        let mut device = test_lock(kind, 5);
        device.health = 1.;
        assert_eq!(attempt(&mut device, Some(0), &mut bag), outcome);
        assert_eq!(device.level, level);
    }
    assert_eq!(bag.quantity(pin), 3);
    let mut lock = test_lock(1, 5);
    assert_eq!(attempt(&mut lock, Some(0), &mut bag), Outcome::PinBroken);
    assert_eq!(bag.quantity(pin), 2);
    lock.health = 1.;
    assert_eq!(attempt(&mut lock, Some(0), &mut bag), Outcome::Jammed);
    assert_eq!(bag.quantity(pin), 1);
}
