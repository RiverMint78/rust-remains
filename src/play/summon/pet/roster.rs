//! UnitPlayer owns each companion even when it has no body in a room.
//! Store HP as a fraction so leveling and changing equipment preserve it.
use super::*;

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub(crate) enum Kind {
    Phoenix,
    Owl,
    Moon,
}

impl Kind {
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Phoenix => "phoenix",
            Self::Owl => "owl",
            Self::Moon => "moon",
        }
    }
    pub(super) fn name(self) -> String {
        format!("unit/{}", self.id())
    }
    pub(super) fn range(self) -> f32 {
        match self {
            Self::Phoenix => 200. / TILE,
            Self::Owl | Self::Moon => 400. / TILE,
        }
    }

    fn resistance(self, damage: u8) -> f32 {
        match (self, damage) {
            // Unit.getXmlParam starts with EMP immunity and disables
            // bleeding on bloodless actors, including the phoenix.
            (_, 8 | 13) | (Self::Moon | Self::Owl, 7 | 12) => 0.,
            (Self::Moon, 11 | 16 | 19) | (Self::Phoenix, 3 | 6) | (Self::Owl, 3) => 0.5,
            (Self::Phoenix | Self::Owl, 5) | (Self::Owl, 0) => 0.75,
            (Self::Phoenix | Self::Owl, 4) => 0.25,
            (Self::Owl, 16) => 0.2,
            _ => 1.,
        }
    }
}

pub(crate) struct Stats {
    pub hp: f32,
    pub max_hp: f32,
    pub damage: f32,
    pub skin: f32,
    pub vulnerability: f32,
}

#[derive(Clone)]
pub(crate) struct Roster {
    pub(crate) selected: Option<Kind>,
    suspended: Option<Kind>,
    pub(crate) phoenix: f32,
    owl: f32,
    moon: f32,
    pub(crate) recovery: f32,
    cooldown: f32,
    pub(super) healing: f32,
    pub(super) just_repaired: bool,
    pub(in crate::play::summon) tame_at: Option<Vec2>,
}

impl Default for Roster {
    fn default() -> Self {
        Self {
            selected: None,
            suspended: None,
            phoenix: 1.,
            owl: 1.,
            moon: 1.,
            cooldown: 0.,
            recovery: 0.,
            healing: 0.,
            just_repaired: false,
            tame_at: None,
        }
    }
}

impl Roster {
    pub(crate) fn fraction(&self, kind: Kind) -> f32 {
        match kind {
            Kind::Phoenix => self.phoenix,
            Kind::Owl => self.owl,
            Kind::Moon => self.moon,
        }
    }

    pub(in crate::play::summon) fn active(&self, kind: Kind) -> bool {
        self.selected == Some(kind)
            && self.fraction(kind) > 0.
            && (kind != Kind::Phoenix || self.recovery <= 0.)
    }

    fn fraction_mut(&mut self, kind: Kind) -> &mut f32 {
        match kind {
            Kind::Phoenix => &mut self.phoenix,
            Kind::Owl => &mut self.owl,
            Kind::Moon => &mut self.moon,
        }
    }

    pub(crate) fn dismiss(&mut self) {
        self.selected = None;
        self.suspended = None;
        self.healing = 0.;
        self.just_repaired = false;
        self.tame_at = None;
    }

    pub(in crate::play) fn suspend(&mut self, focus: &mut Focus) {
        // UnitPlayer.uncallPet(true) only updates retPet when a pet is
        // out. A second transformation must not erase the first recall.
        let Some(kind) = self.selected else { return };
        focus.notify("info/petRecall").name = Some(kind.name());
        self.dismiss();
        self.suspended = (kind != Kind::Moon).then_some(kind);
    }

    pub(crate) fn revive_owner(&mut self) {
        if self.selected == Some(Kind::Phoenix) && self.recovery > 0. {
            self.phoenix = 0.;
            self.recovery = 0.;
        }
    }
}

impl Vitals {
    #[cfg(feature = "client")]
    pub(crate) fn restore_pets(&mut self, selected: Option<Kind>, owl: f32) {
        self.pets = Roster {
            selected,
            owl,
            ..default()
        };
        if selected == Some(Kind::Phoenix) {
            self.pets.phoenix = (100. / self.pet_stats(Kind::Phoenix).max_hp).min(0.5);
        }
    }

    pub(crate) fn pet_stats(&self, kind: Kind) -> Stats {
        let level = self.progress.level.saturating_sub(1) as f32;
        let growth = 1. + level * 0.1;
        let stat = |key, base| self.bonuses.value(key, base);
        let (max_hp, damage, skin, vulnerability) = match kind {
            Kind::Phoenix => (
                stat("petHP", 50.) * (1. + level * 0.12),
                stat("petDam", 2.) * growth,
                stat("petSkin", 0.),
                stat("petVulner", 1.),
            ),
            Kind::Owl => (
                stat("owlHP", 200.) * growth,
                stat("owlDam", 3.) * growth,
                stat("owlSkin", 5.),
                stat("owlVulner", 1.),
            ),
            Kind::Moon => {
                // UnitPet.setLevel uses current spell power, including temporary effects.
                let scale = growth * stat("spellPower", 1.);
                (
                    stat("moonHP", 70.) * scale,
                    stat("moonDam", 15.) * scale,
                    0.,
                    1.,
                )
            }
        };
        Stats {
            max_hp,
            hp: self.pets.fraction(kind) * max_hp,
            damage,
            skin,
            vulnerability,
        }
    }

    pub(crate) fn heal_pet(&mut self, kind: Kind, amount: f32) -> bool {
        let stats = self.pet_stats(kind);
        if amount <= 0. || stats.hp >= stats.max_hp {
            return false;
        }
        *self.pets.fraction_mut(kind) = ((stats.hp + amount) / stats.max_hp).min(1.);
        if self.pets.selected == Some(kind) {
            if kind != Kind::Owl {
                self.pets.healing += amount.min(stats.max_hp - stats.hp);
            }
            self.pets.just_repaired |= stats.hp <= 0. && kind == Kind::Owl;
        }
        true
    }

    pub(crate) fn feed_radiation(&mut self, rate: f32) {
        if self.pets.active(Kind::Phoenix) && rate > 0. {
            let stats = self.pet_stats(Kind::Phoenix);
            let amount = rate / 15.;
            self.pets.phoenix = (self.pets.phoenix + amount / stats.max_hp).min(1.);
            if amount >= 10. {
                self.pets.healing += amount.min(stats.max_hp - stats.hp);
            }
        }
    }

    pub(super) fn hurt_pet(&mut self, kind: Kind, hit: DirectHit) -> f32 {
        if self.pets.selected != Some(kind) || hit.raw <= 0. {
            return 0.;
        }
        let stats = self.pet_stats(kind);
        let armor = match hit.kind {
            0..=6 | 9..=11 | 14 | 18 => {
                (stats.skin * hit.armor_multiplier - hit.penetration).max(0.)
            }
            _ => 0.,
        };
        let multiplier = if matches!(hit.kind, 12 | 13 | 100) {
            1.
        } else {
            stats.vulnerability
        };
        let loss = (hit.raw * kind.resistance(hit.kind) - armor).max(0.)
            * hit.critical.unwrap_or(1.)
            * multiplier;
        *self.pets.fraction_mut(kind) = ((stats.hp - loss) / stats.max_hp).max(0.);
        loss
    }

    pub(crate) fn call_pet(&mut self, kind: Kind, room: &Room, focus: &mut Focus) {
        self.select_pet(kind, room, focus, false);
    }

    pub(super) fn select_pet(&mut self, kind: Kind, room: &Room, focus: &mut Focus, forced: bool) {
        let old = self.pets.selected;
        let recalling = old == Some(kind);
        // Resurrection only gates bringing the phoenix back out. The
        // player can still recall it or choose another pet.
        let refusal = if !forced && !recalling && kind == Kind::Phoenix && self.pets.recovery > 0. {
            Some("info/petNot")
        // The short cooldown prevents a fresh summon, not recalling or
        // replacing the companion the player already has selected.
        } else if (!forced && old.is_none() && self.pets.cooldown > 0.)
            || !self.can_attack()
            || self.alicorn
        {
            Some("info/petNot2")
        } else if !forced && kind == Kind::Owl && old.is_some() && self.pets.owl <= 0. {
            Some("info/petNot3")
        } else if !recalling && room.pet_off {
            Some("info/noPetCall")
        } else {
            None
        };
        if let Some(key) = refusal {
            focus.notify(key);
            return;
        }
        self.pets.cooldown = 5. * REFERENCE_HZ;
        if let Some(prior) = old {
            focus.notify("info/petRecall").name = Some(prior.name());
        }
        self.pets.dismiss();
        if recalling {
            return;
        }
        self.pets.selected = Some(kind);
        // UnitPet.recall leaves the phoenix in sost 4. The next call
        // uses the normal resurrection amount even if it survived.
        match kind {
            Kind::Phoenix => self.resurrect_phoenix(focus),
            Kind::Moon => self.pets.moon = 1.,
            Kind::Owl => {}
        }
        focus.notify("info/petCall").name = Some(kind.name());
    }

    fn resurrect_phoenix(&mut self, focus: &mut Focus) {
        let max = self.pet_stats(Kind::Phoenix).max_hp;
        self.pets.phoenix = (100. / max).min(0.5);
        self.pets.recovery = 0.;
        focus.notify("info/petRes").name = Some(Kind::Phoenix.name());
    }

    pub(super) fn advance_pets(&mut self, room: &Room, focus: &mut Focus, frames: f32) {
        self.pets.cooldown = (self.pets.cooldown - frames).max(0.);
        let recovering = self.pets.recovery > 0.;
        self.pets.recovery = (self.pets.recovery - frames).max(0.);
        if !self.can_attack() || self.rat_form() {
            self.pets.suspend(focus);
            return;
        }
        if let Some(kind) = self.pets.suspended.take() {
            self.select_pet(kind, room, focus, true);
        }
        if self.pets.just_repaired {
            self.pets.just_repaired = false;
            focus.notify("info/petRes").name = Some(Kind::Owl.name());
        }
        if self.pets.selected == Some(Kind::Phoenix)
            && (recovering || self.pets.phoenix <= 0.)
            && self.pets.recovery == 0.
        {
            self.resurrect_phoenix(focus);
        }
    }

    pub(super) fn downed(&mut self, kind: Kind, focus: &mut Focus) {
        if kind == Kind::Phoenix {
            let seconds = [20, 20, 30, 60, 90][usize::from(self.difficulty.min(4))];
            self.pets.recovery = seconds as f32 * REFERENCE_HZ;
            let line = focus.notify("info/petDie");
            line.name = Some(kind.name());
            line.value = Some(seconds);
        } else {
            focus.notify("info/petDie2").name = Some(kind.name());
            if kind == Kind::Moon {
                self.pets.dismiss();
            }
        }
    }
}

#[test]
fn moon_tracks_spell_power_without_healing_existing_wounds() {
    use crate::progression::{Contribution, Operation, Step};

    let mut stats = Vitals::new(default());
    stats.pets.moon = 0.5;
    let base = stats.pet_stats(Kind::Moon);
    stats.bonuses.add_effect(Contribution {
        #[cfg(feature = "client")]
        source: "f_borsch",
        target: "spellPower",
        step: Step(Operation::Add, 1.),
    });
    let buffed = stats.pet_stats(Kind::Moon);
    assert_eq!(buffed.damage, base.damage * 2.);
    assert_eq!(buffed.hp, buffed.max_hp * 0.5);
    assert_eq!(buffed.max_hp, base.max_hp * 2.);
}

#[test]
fn companion_can_switch_or_recall_during_cooldown_but_cannot_summon_from_empty() {
    let room = Room::test_grid(6, 5);
    let mut stats = Vitals::new(default());
    let mut focus = Focus::default();
    stats.call_pet(Kind::Owl, &room, &mut focus);
    assert!(stats.pets.active(Kind::Owl));
    assert!(stats.pets.cooldown > 0.);
    stats.call_pet(Kind::Phoenix, &room, &mut focus);
    assert!(stats.pets.active(Kind::Phoenix));
    assert!(!stats.pets.active(Kind::Owl));
    stats.call_pet(Kind::Phoenix, &room, &mut focus);
    assert_eq!(stats.pets.selected, None);
    stats.call_pet(Kind::Owl, &room, &mut focus);
    assert_eq!(stats.pets.selected, None);
    stats.advance_pets(&room, &mut focus, 5. * REFERENCE_HZ);
    stats.call_pet(Kind::Owl, &room, &mut focus);
    assert!(stats.pets.active(Kind::Owl));
}

#[test]
fn refused_switch_keeps_the_selected_companion() {
    let mut room = Room::test_grid(6, 5);
    let mut stats = Vitals::new(default());
    let mut focus = Focus::default();
    stats.call_pet(Kind::Owl, &room, &mut focus);
    room.pet_off = true;
    stats.call_pet(Kind::Phoenix, &room, &mut focus);
    assert!(stats.pets.active(Kind::Owl));
    // Recall still works in a room the companion cannot follow into.
    stats.call_pet(Kind::Owl, &room, &mut focus);
    assert_eq!(stats.pets.selected, None);

    room.pet_off = false;
    stats.advance_pets(&room, &mut focus, 5. * REFERENCE_HZ);
    stats.call_pet(Kind::Phoenix, &room, &mut focus);
    stats.pets.owl = 0.;
    stats.call_pet(Kind::Owl, &room, &mut focus);
    assert!(stats.pets.active(Kind::Phoenix));
}

#[test]
fn phoenix_recovery_does_not_lock_the_other_companions() {
    let room = Room::test_grid(6, 5);
    let mut stats = Vitals::new(default());
    let mut focus = Focus::default();
    stats.call_pet(Kind::Phoenix, &room, &mut focus);
    stats.downed(Kind::Phoenix, &mut focus);
    stats.call_pet(Kind::Owl, &room, &mut focus);
    assert!(stats.pets.active(Kind::Owl));
    stats.call_pet(Kind::Phoenix, &room, &mut focus);
    assert!(stats.pets.active(Kind::Owl));
    stats.call_pet(Kind::Owl, &room, &mut focus);
    assert!(stats.pets.selected.is_none());
    assert!(stats.pets.recovery > 0.);
}

#[test]
fn companion_recovery_distinguishes_phoenix_resurrection_and_owl_repair() {
    let room = Room::test_grid(6, 5);
    let mut stats = Vitals::new(default());
    let mut focus = Focus::default();
    stats.call_pet(Kind::Phoenix, &room, &mut focus);
    assert_eq!(stats.pets.phoenix, 0.5);
    let before = stats.pet_stats(Kind::Phoenix).hp;
    stats.feed_radiation(15.);
    stats.pets.revive_owner();
    assert!((stats.pet_stats(Kind::Phoenix).hp - before - 1.).abs() < 0.001);
    stats.pets.phoenix = 0.99;
    let near_full = stats.pet_stats(Kind::Phoenix);
    stats.feed_radiation(300.);
    stats.feed_radiation(300.);
    assert_eq!(stats.pets.healing, near_full.max_hp - near_full.hp);
    stats.hurt_pet(Kind::Phoenix, DirectHit::new(500., 0));
    stats.downed(Kind::Phoenix, &mut focus);
    assert_eq!(stats.pets.selected, Some(Kind::Phoenix));
    assert!(stats.heal_pet(Kind::Phoenix, 200.));
    stats.advance_pets(&room, &mut focus, 30. * REFERENCE_HZ - 1.);
    assert!(!stats.pets.active(Kind::Phoenix));
    stats.advance_pets(&room, &mut focus, 1.);
    assert!(stats.pets.active(Kind::Phoenix));
    assert_eq!(stats.pets.phoenix, 0.5);
    stats.call_pet(Kind::Owl, &room, &mut focus);
    stats.hurt_pet(Kind::Owl, DirectHit::new(500., 0));
    stats.downed(Kind::Owl, &mut focus);
    stats.advance_pets(&room, &mut focus, 90. * REFERENCE_HZ);
    assert!(!stats.pets.active(Kind::Owl));
    assert!(stats.heal_pet(Kind::Owl, 0.5));
    assert!(stats.pets.active(Kind::Owl));
    // EMP is opt-in and a mechanical body cannot bleed.
    for damage in [8, 13] {
        stats.hurt_pet(Kind::Owl, DirectHit::new(100., damage));
    }
    focus.notices.clear();
    stats.pets.suspend(&mut focus);
    stats.pets.suspend(&mut focus);
    assert_eq!(focus.notices.len(), 1);
    stats.advance_pets(&room, &mut focus, 1.);
    assert!(stats.pets.active(Kind::Owl));
    assert_eq!(stats.pet_stats(Kind::Owl).hp, 0.5);
}
