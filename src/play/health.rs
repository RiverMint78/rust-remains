//! UnitPlayer.damage and Pers. Damage to HP, organs, blood volume and
//! magic health are separate. Their severity modifiers come from AllData.
use super::*;
use crate::pip_data::{ArmorSpec, Physiology, PipData};
use crate::progression::{Bonuses, Contribution, Operation, Progress, Step};

mod effects;
#[cfg(feature = "client")]
pub(crate) use effects::addiction_rank;
mod equipment;
mod load;
mod radiation;

pub(super) use radiation::Field as ExposureField;
pub(crate) use radiation::Susceptible;

#[derive(Message, Clone)]
pub struct CriticalHealth(pub PlayerId);

#[derive(Message, Clone)]
pub struct Bubble(pub Vec2);

/// Unit.checkWater counts source frames at swimming depth. Briefly
/// surfacing drains the counter at the same rate as immersion fills it.
#[derive(Clone, Copy, Default)]
pub(crate) struct Soaking(u8);

impl Soaking {
    pub(crate) fn tick(&mut self, swimming: bool) -> bool {
        if !swimming {
            self.0 = self.0.saturating_sub(1);
            return false;
        }
        self.0 += 1;
        if self.0 < 100 {
            return false;
        }
        self.0 = 0;
        true
    }
}

pub(super) const ORGAN_HP: f32 = 200.;
pub(crate) const MAGIC_HP: f32 = 400.;
const MAGIC_RECOVERY_PER_SECOND: f32 = 9.;
const BASE_LIFT: f32 = 0.6;
pub(crate) const NO_ARMOR_DODGE: f32 = 0.25;

impl Room {
    /// UnitPlayer.damage exits before armor wear and wound rolls in either
    /// room type. Radiation changes the HP cap independently of hit damage.
    pub(crate) fn protects_player(&self) -> bool {
        self.practice() || self.base
    }
}

#[derive(Clone)]
pub struct ActiveEffect {
    pub id: String,
    pub seconds: f32,
    pub rank: u8,
    pulse: Option<crate::pip_data::EffectPulse>,
    silent: bool,
}

impl Focus {
    // Travel replaces Focus. Queue the notice after the destination is installed.
    pub(super) fn queue_effect_end(
        commands: &mut Commands,
        entity: Entity,
        id: &str,
        meal: bool,
        center: Vec2,
    ) {
        let id = id.to_owned();
        commands.queue(move |world: &mut World| {
            let fx = world
                .get_mut::<Focus>(entity)
                .unwrap()
                .effect_ended(&id, meal, center);
            if let Some(fx) = fx {
                world.write_message(fx);
            }
        });
    }

    pub(crate) fn effect_ended(
        &mut self,
        id: &str,
        meal: bool,
        center: Vec2,
    ) -> Option<PlayerEmission> {
        if meal {
            self.notify("info/endFoodEffect");
        } else {
            self.notify("info/endEffect").name = Some(format!("eff/{id}"));
        }
        (id == "potion_fly").then_some(PlayerEmission::Transform(center))
    }
}

// UnitPlayer.damage emits these per wound, before Pers changes capacity.
// Several hits can share a fixed step. The HUD restarts one clip and the
// player's speech cooldown accepts at most one remark in that interval.
#[derive(Default, Clone)]
struct HurtFeedback {
    exposed: bool,
    critical: bool,
    status: Option<&'static str>,
    #[cfg(feature = "client")]
    remark: bool,
}

#[derive(Component, Clone)]
pub struct Vitals {
    pub name: String,
    pub appearance: crate::room::Appearance,
    pub difficulty: u8,
    pub(crate) previous_armor: Option<String>,
    pub effects: Vec<ActiveEffect>,
    /// Permanent while the story armor is on. It has no consumable timer.
    pub(crate) alicorn: bool,
    /// Indices into PipData, derived from inventory and never serialized.
    carried: Vec<usize>,
    equipped: [Option<(Box<str>, u8)>; 2],
    load: load::Load,
    pub radiation: f32,
    /// Unshielded rate for the HUD and Geiger sound, independent of accumulated loss.
    pub exposure: f32,
    pub(crate) addictions: std::collections::BTreeMap<String, u16>,
    sources: radiation::Exposure,
    pub health: f32,
    pub max_health: f32,
    pub mana: f32,
    pub magic_health: f32,
    pub max_magic_health: f32,
    pub(crate) spells: spell::Defense,
    pub(crate) pets: summon::pet::Roster,
    pub organs: [f32; 3],
    pub blood: f32,
    pub bleeding: f32,
    pub poison: f32,
    wound_cooldown: f32,
    soaking: Soaking,
    /// UnitPlayer.pipOff, in reference frames. Independent of timed potions.
    pip_off: f32,
    /// Pers.setParameters sets the trigger again even when an existing
    /// psychic effect is refreshed. The involuntary aim survives that reset.
    auto_attack: bool,
    pub healing: f32,
    pub heal_mult: f32,
    pub medical: bool,
    // A depleted organ can incapacitate a living player. Hold the remaining
    // HP fraction through the death animation, including changes of max HP.
    emergency: Option<f32>,
    pub(crate) downed: Option<Downed>,
    rescue: equipment::Rescue,
    hurt: HurtFeedback,
    powered: Option<equipment::ArmorPower>,
    pub progress: Progress,
    pub bonuses: Bonuses,
    pub organ_hp: f32,
    pub breath: f32,
    pub lift_limit: f32,
    pub free_lift: f32,
    pub lift_cost: f32,
    pub lift_duration: f32,
    pub(super) mana_recovery: f32,
    rules: Physiology,
    severity: [usize; 5],
    reported_severity: [usize; 5],
}

pub(super) fn weigh(
    pip: Res<PipData>,
    catalog: Res<Catalog>,
    room: Res<Room>,
    mut players: Query<(&Inventory, &mut Vitals, &mut Focus), Changed<Inventory>>,
) {
    for (bag, mut stats, mut focus) in &mut players {
        if stats.progress.rules.limited_weight {
            let was = stats.load.burden;
            stats.update_load(bag, &catalog, &pip);
            if was < 3 && stats.load.burden >= 3 && !room.base && !room.practice() {
                focus.notify("info/overMass");
            }
        }
    }
}

// Ammo use and slot changes can mark the inventory changed without altering
// any passive modifier. Only rebuild when the equipped or carried set changes.
pub(crate) fn carried(
    pip: Res<PipData>,
    catalog: Res<Catalog>,
    mut keys: Local<Vec<crate::catalog::Id>>,
    mut players: Query<(&Inventory, &mut Vitals), Changed<Inventory>>,
) {
    if players.is_empty() {
        return;
    }
    if keys.is_empty() {
        keys.extend(pip.carried.iter().map(|(key, _)| {
            catalog
                .find(GoodKind::Item, key, 0)
                .expect("validated item modifier")
        }));
    }
    for (bag, mut stats) in &mut players {
        let owned = || {
            keys.iter()
                .enumerate()
                .filter_map(|(i, &id)| (bag.quantity(id) > 0).then_some(i))
        };
        let changed = stats
            .bypass_change_detection()
            .sync_equipment(bag, &catalog);
        if changed || stats.carried.iter().copied().ne(owned()) {
            stats.carried.clear();
            stats.carried.extend(owned());
            stats.recalculate(&pip);
        }
    }
}

impl Vitals {
    pub(crate) const MAX_MANA: f32 = 1000.;

    // A cliff rescue keeps HP, and resurrection restores it before the player stands up.
    pub(crate) fn active(&self) -> bool {
        self.health > 0. && self.downed.is_none()
    }

    pub(crate) fn can_attack(&self) -> bool {
        self.bonuses.value("atkPoss", 1.) > 0.
    }

    // Pers.traumaParameters leaves levitation available on the two
    // difficulties where guiding a body never strains magic health.
    pub(super) fn telekinetic_strain(&self) -> f32 {
        match self.difficulty {
            0 | 1 => 0.,
            2 => 0.5,
            _ => 1.,
        }
    }

    pub(super) fn can_air_jump(&self) -> bool {
        (self.alicorn || self.magic_health > 0.) && self.bonuses.value("isDJ", 0.) > 0.
    }

    pub(super) fn can_levitate(&self, lifted: bool) -> bool {
        // UnitPlayer.control weakens a hostile grip (levit > 1) before
        // checking mana for the player's own sustained hover (levit == 1).
        (lifted || self.mana > 0.)
            && (self.alicorn || self.magic_health > 0. || self.telekinetic_strain() == 0.)
            && self.bonuses.value("levitOn", 0.) > 0.
    }

    pub(crate) fn forced_attack(&self) -> bool {
        self.bonuses.value("attackForever", 0.) > 0.
    }

    pub(crate) fn pip_off(&self) -> bool {
        self.pip_off > 0.
    }

    pub(crate) fn shadow_form(&self) -> bool {
        self.bonuses.value("potShad", 0.) > 0.
    }

    // Unit.activateTrap is a tier. Floor plates and jaw traps require
    // the full value, while spikes and hostile mines also detect tier one.
    pub(super) fn trap_tier(&self) -> u8 {
        self.bonuses.value("activateTrap", 2.) as u8
    }

    pub(crate) fn new(rules: Physiology) -> Self {
        // Pers.setGlobalDif, standard difficulty. Game.prepare sets nomed
        // until the first visit to the Resistance, independently of loc.train.
        Self {
            name: String::new(),
            appearance: default(),
            difficulty: 2,
            previous_armor: None,
            effects: Vec::new(),
            pets: default(),
            alicorn: false,
            carried: Vec::new(),
            equipped: default(),
            load: default(),
            radiation: 0.,
            exposure: 0.,
            addictions: default(),
            sources: default(),
            health: 100.,
            max_health: 100.,
            mana: Self::MAX_MANA,
            magic_health: MAGIC_HP,
            max_magic_health: MAGIC_HP,
            spells: default(),
            organs: [ORGAN_HP; 3],
            blood: ORGAN_HP,
            bleeding: 0.,
            poison: 0.,
            wound_cooldown: 0.,
            soaking: Soaking::default(),
            pip_off: 0.,
            auto_attack: false,
            healing: 0.,
            heal_mult: rules.heal_mult,
            medical: false,
            emergency: None,
            downed: None,
            rescue: default(),
            hurt: default(),
            powered: None,
            progress: Progress::default(),
            bonuses: Bonuses::default(),
            organ_hp: ORGAN_HP,
            breath: 1000.,
            lift_limit: BASE_LIFT,
            free_lift: 0.1,
            lift_cost: 2.2,
            lift_duration: 0.5,
            mana_recovery: 1.,
            rules,
            severity: [0; 5],
            reported_severity: [0; 5],
        }
    }

    // Pers.setParameters applies these skill-dependent factors after
    // the ordinary effect curves, in place of armor and accessories.
    pub(crate) fn alicorn_changes(bonuses: &Bonuses) -> [Contribution<'static>; 3] {
        [
            ("alicornSkin", "skin", Operation::Add, 5.),
            ("alicornDexter", "dexter", Operation::Add, 0.),
            ("alicornVulner", "allVulnerMult", Operation::Multiply, 0.7),
        ]
        .map(|(source, target, op, base)| Contribution {
            #[cfg(feature = "client")]
            source: "alicorn",
            target,
            step: Step(op, bonuses.value(source, base)),
        })
    }

    pub fn recalculate(&mut self, pip: &PipData) {
        let mut bonuses = self.progress.bonuses(&pip.progression);
        for effect in self.effect_changes(pip).chain(self.equipment_changes(pip)) {
            bonuses.add_effect(effect);
        }
        for item in self.carried_changes(pip) {
            bonuses.add_carried(item);
        }
        if self.alicorn {
            for change in Self::alicorn_changes(&bonuses) {
                bonuses.add_effect(change);
            }
        }
        // Pers.setParameters preserves the filled fraction of the magic
        // health bar. The short-term casting reserve is a separate pool.
        let cap = bonuses.value("inMaxMana", MAGIC_HP);
        if self.max_magic_health != cap {
            self.magic_health = (self.magic_health / self.max_magic_health).clamp(0., 1.) * cap;
            self.max_magic_health = cap;
        }
        self.auto_attack = bonuses.value("autoAttack", 0.) > 0.;
        self.bonuses = bonuses;
        self.update_burden();
        let organ = ORGAN_HP + 40. * (self.progress.level - 1) as f32;
        self.organs = self
            .organs
            .map(|hp| (hp / self.organ_hp).clamp(0., 1.) * organ);
        self.blood = (self.blood / self.organ_hp).clamp(0., 1.) * organ;
        self.organ_hp = organ;
        self.severity = self.current_severity();
        self.rebase_health();
        self.heal_mult = self.parameter("healMult");
        self.lift_limit = self.parameter("maxTeleMassa");
        self.free_lift = self.bonuses.value("telePorog", 0.1);
        self.lift_cost = self.bonuses.value("teleMult", 2.2);
        self.lift_duration = self.bonuses.value("unitLevitMult", 0.5);
    }

    // Physical injury curves stop one level before the final status frame.
    pub(crate) fn damage_stage(fraction: f32) -> usize {
        4 - (4. * fraction.clamp(0., 1.)).ceil() as usize
    }

    pub(crate) fn injury_stages(&self) -> [usize; 5] {
        let [head, torso, legs] = self.organs.map(|hp| Self::damage_stage(hp / self.organ_hp));
        let blood = Self::damage_stage(self.blood / self.organ_hp);
        // The keeper restores exactly half. At that boundary casting is unimpaired.
        let fraction = self.magic_health / self.max_magic_health;
        let magic = match fraction {
            f if f > 0.75 => 0,
            f if f >= 0.5 => 1,
            f if f > 0.25 => 2,
            f if f > 0. => 3,
            _ => 4,
        };
        [head, torso, legs, blood, magic]
    }

    fn current_severity(&self) -> [usize; 5] {
        if self.alicorn {
            return [0; 5];
        }
        let [head, torso, legs, blood, magic] = self.injury_stages();
        [head.min(3), torso.min(3), legs.min(3), blood.min(3), magic]
    }

    fn rebase_health(&mut self) {
        // Pers.setParameters preserves the filled fraction. Applying the
        // injury to the previous cap would also scale flat inventory bonuses.
        let ratio = (self.health / self.max_health).clamp(0., 1.);
        self.max_health = self.parameter("maxhp");
        self.health = ratio * self.max_health;
        self.limit_radiation();
    }

    pub fn update_trauma(&mut self) {
        let old = self.severity;
        self.severity = self.current_severity();
        if self.severity != old {
            self.auto_attack = self.bonuses.value("autoAttack", 0.) > 0.;
        }
        if self.severity[1] != old[1] {
            self.rebase_health();
        }
        if self.severity[4] != old[4] {
            self.lift_limit = self.parameter("maxTeleMassa");
        }
    }

    pub(crate) fn carried_changes<'a>(
        &'a self,
        pip: &'a PipData,
    ) -> impl Iterator<Item = Contribution<'a>> {
        self.carried
            .iter()
            .filter(|_| !self.alicorn && !self.rat_form())
            .map(|&index| {
                let (name, curve) = &pip.carried[index];
                curve.sample(name, 1, 1)
            })
    }

    pub(crate) fn effect_changes<'a>(
        &'a self,
        pip: &'a PipData,
    ) -> impl Iterator<Item = Contribution<'a>> {
        self.effects
            .iter()
            .flat_map(|active| {
                let effect = &pip.timed_effects[&active.id];
                let name = if effect.meal { "food" } else { &active.id };
                effect
                    .curves
                    .iter()
                    .map(move |curve| curve.sample(name, active.rank.into(), active.rank.into()))
            })
            .chain(
                self.alicorn
                    .then(|| &pip.timed_effects["alicorn"])
                    .into_iter()
                    .flat_map(|effect| {
                        effect
                            .curves
                            .iter()
                            .map(|curve| curve.sample("alicorn", 1, 1))
                    }),
            )
            .filter(|change| change.step.changes_value())
    }

    // Pers.setParameters applies injury after permanent abilities and
    // before timed effects. Keep that boundary even for temporary additive bonuses.
    #[inline]
    pub(crate) fn injury<'a>(&self, target: &'a str) -> Option<Contribution<'a>> {
        let head = self.rules.head[self.severity[0]];
        let torso = self.rules.torso[self.severity[1]];
        let legs = self.rules.legs[self.severity[2]];
        let blood = self.rules.blood[self.severity[3]];
        let magic = self.rules.mana[self.severity[4]];
        let mult = |value| Step(Operation::Multiply, value);
        let (_source, step) = match target {
            "allPrecMult" => ("trauma_head", mult(head.precision)),
            "meleeSpdMult" => ("trauma_head", mult(head.melee_speed)),
            "allDManaMult" => ("trauma_head", mult(head.mana_cost)),
            "maxhp" => ("trauma_tors", mult(torso.max_hp)),
            "stamRun" => ("trauma_tors", mult(torso.stamina_run)),
            "allSpeedMult" => ("trauma_legs", mult(legs.speed)),
            "runSpeedMult" => ("trauma_legs", mult(legs.run_speed)),
            "jumpdy" => ("trauma_legs", Step(Operation::Add, legs.jump_add)),
            "allVulnerMult" => ("trauma_blood", mult(blood.vulnerability)),
            "allDamMult" => ("trauma_blood", mult(blood.damage)),
            "maxTeleMassa" => ("trauma_mana", mult(magic.lift_limit)),
            "spellsDamMult" => ("trauma_mana", mult(magic.spell_damage)),
            _ => return None,
        };
        step.changes_value().then_some(Contribution {
            #[cfg(feature = "client")]
            source: _source,
            target,
            step,
        })
    }

    pub(crate) fn base(&self, target: &str) -> f32 {
        match target {
            "maxhp" => {
                // Pers.setGlobalDif sets the initial pool and the level increment.
                let (start, growth) = match self.difficulty {
                    0 => (200., 25.),
                    1 => (150., 25.),
                    3 => (70., 15.),
                    4 => (40., 10.),
                    _ => (100., 20.),
                };
                start + growth * (self.progress.level - 1) as f32
            }
            "maxOd" => crate::pip_data::SATS_MAX_OD,
            "maxTeleMassa" => BASE_LIFT,
            "healMult" => self.rules.heal_mult,
            "runSpeedMult" => 2.,
            "jumpdy" => crate::motor::BASE_JUMP,
            "skin" | "lockPick" | "hacker" | "armor" | "marmor" => 0.,
            _ => 1.,
        }
    }

    #[inline]
    pub(crate) fn parameter(&self, target: &str) -> f32 {
        let base = self.base(target);
        if let Some(injury) = self.injury(target) {
            self.bonuses.with_injury(target, base, injury.step)
        } else {
            self.bonuses.value(target, base)
        }
    }

    pub(super) fn mana_cost(&self) -> f32 {
        self.parameter("allDManaMult")
    }

    pub(super) fn dispersion(&self) -> f32 {
        self.rules.head[self.severity[0]].mazil_add + self.bonuses.value("mazilAdd", 0.)
    }

    pub(super) fn disoriented(&self) -> bool {
        self.bonuses.value("zaput", 0.) > 0.
    }

    pub(super) fn fetter_radius(&self) -> f32 {
        self.bonuses.value("isFetter", 0.) / TILE
    }

    pub(super) fn ear_mult(&self) -> f32 {
        if self.difficulty < 2 { 0.5 } else { 1. }
    }

    pub(super) fn exertion(&self, battle: bool) -> crate::motor::Exertion {
        let mut torso = self.rules.torso[self.severity[1]];
        torso.stamina_run = self.parameter("stamRun");
        torso.stamina_recovery = self.bonuses.value("stamRes", torso.stamina_recovery);
        crate::motor::Exertion {
            ground_drag: self.bonuses.value("tormoz", 1.),
            knocked: self.bonuses.value("knocked", 1.),
            weapon_speed: 1.,
            fetter_radius: self.fetter_radius(),
            run_noise: self.bonuses.value("noiseRun", 200.),
            burden: self.load.burden,
            ear_mult: self.ear_mult(),
            swim_speed: self.parameter("speedPlavMult"),
            swim_gravity: self.parameter("ddyPlav"),
            can_fly: self.bonuses.value("ableFly", 0.) > 0.,
            lift_ratio: if self.alicorn { 0.5 } else { 0.25 },
            fast_flight: if self.mana > 20. {
                self.bonuses.value("alicornFlyMult", 1.)
            } else {
                0.
            },
            disoriented: self.disoriented(),
            panic: self.bonuses.value("runForever", 0.) > 0.,
            lifted: false,
            thrown: false,
            forced_attack: self.forced_attack(),
            breathless: self.breath <= 0.,
            battle,
            torso,
            walk_mult: self.parameter("allSpeedMult"),
            run_mult: self.parameter("runSpeedMult"),
            jump: self.parameter("jumpdy"),
        }
    }

    pub(super) fn emergency(&self) -> bool {
        self.emergency.is_some()
    }

    // Pers.die calls die(10), which skips the regular HP-death penalty.
    // One hit can exhaust an organ and blood. Remember the first collapse.
    fn collapse(&mut self) {
        // Pers.die clears both before Last Chance or the reanimator can fire.
        self.bleeding = 0.;
        self.poison = 0.;
        if self.health > 0. && self.intercept_death() {
            return;
        }
        self.emergency.get_or_insert(self.health / self.max_health);
        self.health = 0.;
        self.healing = 0.;
    }

    #[cfg(feature = "client")]
    pub(crate) fn recover(&mut self, pip: &PipData) {
        self.effects.clear();
        self.addictions.clear();
        self.radiation = 0.;
        self.exposure = 0.;
        self.sources = default();
        self.bleeding = 0.;
        self.poison = 0.;
        self.healing = 0.;
        self.wound_cooldown = 0.;
        self.soaking = default();
        self.pip_off = 0.;
        self.emergency = None;
        self.hurt = default();
        self.spells = default();
        self.organs = [self.organ_hp; 3];
        self.blood = self.organ_hp;
        self.breath = 1000.;
        self.magic_health = self.max_magic_health;
        self.recalculate(pip);
        self.health = self.max_health;
        self.mana = Self::MAX_MANA;
    }

    pub(super) fn begin_defeat(&mut self, pip: &PipData) {
        self.healing = 0.;
        self.spells.shield = 0.;
        // UnitPlayer.endAllEffect also switches off powered armor. Only the
        // curse and withdrawals return when setAddictions runs.
        self.effects.retain(|effect| effect.id == "curse");
        self.restore_addictions(pip);
    }

    /// UnitPlayer.resurect credits an ERS use only when HP had run out.
    pub(super) fn resurrect(&mut self) -> bool {
        self.sources.revive();
        self.pets.revive_owner();
        self.exposure = 0.;
        self.radiation = self.radiation.min((self.max_health - 40.).max(0.));
        let remaining = self.emergency.take().unwrap_or(0.);
        self.health = if remaining > 0. {
            self.max_health * remaining
        } else {
            (self.max_health * 0.5).min(100.)
        }
        .min(self.max_health - self.radiation);
        if self.magic_health < 50. {
            self.recover_magic(50. - self.magic_health);
        }
        self.bleeding = 0.;
        self.poison = 0.;
        self.wound_cooldown = 0.;
        self.soaking = Soaking::default();
        self.pip_off = 0.;
        self.mana = Self::MAX_MANA;
        self.spells = default();
        self.breath = 1000.;
        remaining == 0.
    }

    fn organ_damage(&mut self, amount: f32, death: bool, roll: f32) {
        if amount <= 0. {
            return;
        }
        let part = if roll < 0.2 {
            0
        } else if roll < 0.6 {
            1
        } else {
            2
        };
        let damage = if part == 0 && !death {
            amount * 2.
        } else {
            amount
        };
        self.organs[part] -= damage;
        if !self.medical {
            self.organs[part] = self.organs[part].max([156., 86., 167.][part]);
        } else if self.organs[part] <= 0. {
            self.organs[part] = 1.;
            self.collapse();
        }
    }

    fn blood_damage(&mut self, amount: f32) {
        if amount <= 0. {
            return;
        }
        self.blood -= amount;
        if !self.medical {
            self.blood = self.blood.max(113.);
        } else if self.blood <= 0. {
            self.blood = 1.;
            self.collapse();
        }
    }

    pub const CRITICAL_FRACTION: f32 = 0.2;

    fn take_damage(&mut self, amount: f32) {
        let line = self.max_health * Self::CRITICAL_FRACTION;
        let above = self.health >= line;
        self.lose_hp(amount);
        // Last Chance and the reanimator resolve before GUI.critHP.
        self.hurt.critical |= above && self.health < line;
        #[cfg(feature = "client")]
        if self.health > 0.
            && amount > self.max_health * 0.1
            && fastrand::f32() < amount / self.max_health
        {
            self.hurt.remark = true;
        }
    }

    fn lose_hp(&mut self, amount: f32) {
        if self.health <= 0. {
            return;
        }
        self.health = (self.health - amount).max(0.);
        if self.health == 0. {
            if self.intercept_death() {
                return;
            }
            let cost = match self.difficulty {
                0 | 1 => 0.,
                3 => 0.25,
                4 => 0.35,
                _ => 0.15,
            };
            let penalty = self.organ_hp * cost * self.organ_multiplier();
            self.organ_damage(penalty, true, fastrand::f32());
            self.healing = 0.;
            self.update_trauma();
        }
    }

    fn organ_multiplier(&self) -> f32 {
        let base = match self.difficulty {
            0 if self.medical => 0.2,
            1 => 0.5,
            _ if self.medical => 1.,
            _ => 0.5,
        };
        let scale = if self.bonuses.value("radChild", 0.) > 0. {
            (1. - self.radiation / self.max_health).max(0.)
        } else {
            1.
        };
        base * self.bonuses.value("organMultPot", 1.) * scale
    }

    // Unit.damage spends the incoming damage before penetration. The
    // last charge still contributes full flat armor to this hit.
    fn shield_armor(&mut self, incoming: f32) -> f32 {
        if self.spells.shield <= 0. {
            return 0.;
        }
        self.spells.shield = (self.spells.shield - incoming).max(0.);
        self.bonuses.value("shitArmor", 100.)
    }

    /// Sacrifice and reflected damage call damage(D_INSIDE) directly.
    /// The crystal does not intercept them. Suffocation and an electrical
    /// discharge in shadow form pass the separate periodic flag instead.
    pub(super) fn internal_hit(&mut self, raw: f32) -> InternalHit {
        let armor = self.shield_armor(raw);
        let amount = self.direct_wound(raw, 100, armor, 1.).amount();
        InternalHit {
            amount,
            shock: shock(amount / self.max_health),
        }
    }

    // Unit.damage raises demask on direct penetration, even if a blood
    // shield cancels HP loss afterwards. A periodic tick never reveals.
    fn direct_wound(&mut self, damage: f32, kind: u8, armor: f32, critical: f32) -> Wound {
        let wound = self.resolve_wound(damage, kind, armor, critical);
        self.hurt.exposed |= matches!(wound, Wound::Penetrated(_));
        wound
    }

    pub(crate) fn take_hit_exposure(&mut self) -> bool {
        std::mem::take(&mut self.hurt.exposed)
    }

    // Unit.damage applies type-specific vulnerability before flat
    // protection. Poison, bleeding and internal damage skip general scaling.
    pub(super) fn wound(&mut self, damage: f32, kind: u8, protection: f32) -> f32 {
        let damage = damage * self.bonuses.vulnerability(kind);
        self.resolve_wound(damage, kind, protection, 1.).amount()
    }

    // The shield and the wound share the same damage after type resistance.
    fn resolve_wound(&mut self, damage: f32, kind: u8, protection: f32, critical: f32) -> Wound {
        let mut amount = (damage - protection) * critical;
        if amount <= 0. || self.health <= 0. {
            return Wound::Blocked;
        }
        // Unit.damage admits weapon effects before allVulnerMult. Blood
        // shield and Last Chance can then cancel the HP loss alone.
        if !matches!(kind, 12 | 13 | 100) {
            // post_chance already protects the next hit in this step.
            if self.rescue.last_chance {
                return Wound::Penetrated(0.);
            }
            amount *= self.parameter("allVulnerMult");
        }
        if amount <= 0. {
            return Wound::Penetrated(0.);
        }
        self.take_damage(amount);
        // UnitPlayer.damage skips Pers.damage and bloodDamage in this
        // form. A hit still consumes HP, shield charge and recoil.
        if !self.alicorn {
            self.apply_injury(amount, kind);
        }
        Wound::Penetrated(amount)
    }

    // Pers.damage and bloodDamage operate on the injury pools only. The
    // blood shield pays the same D_BLEED cost without taking an HP hit.
    pub(super) fn apply_injury(&mut self, amount: f32, kind: u8) {
        let injury = amount * self.organ_multiplier();
        match kind {
            13 | 100 => (),
            7 | 12 => self.organ_damage(injury, false, fastrand::f32().min(0.5)),
            16 => self.organ_damage(injury * 0.1, false, fastrand::f32()),
            _ => self.organ_damage(injury, false, fastrand::f32()),
        }
        if matches!(kind, 0 | 1 | 13 | 14) {
            let factor = if matches!(kind, 0 | 14) { 0.5 } else { 1. };
            self.blood_damage(fastrand::f32() * injury * 3. * factor);
        }
        self.update_trauma();
    }

    // Pers.setParameters leaves at least one HP of capacity when maximum HP
    // shrinks. Continued exposure, unlike a change of stats, can be fatal.
    pub(crate) fn limit_radiation(&mut self) {
        self.radiation = self.radiation.min((self.max_health - 1.).max(0.));
        self.set_health(self.health);
    }

    fn irradiate(&mut self, seconds: f32, transmission: f32) {
        let rate = self.exposure * transmission * self.bonuses.value("radX", 1.);
        if rate <= 0. {
            return;
        }
        let protected = self.bonuses.value("radChild", 0.).clamp(0., 1.);
        let limit = self.max_health * (1. - protected);
        self.radiation = (self.radiation + rate * seconds).min(limit);
        let capacity = self.max_health - self.radiation;
        if self.health > capacity {
            self.lose_hp(self.health - capacity);
        }
        self.limit_healing();
    }

    /// Returns the suffocation damage dealt during this step.
    pub(super) fn sustain(&mut self, frames: f32, swimming: bool, protected: bool) -> f32 {
        if self.health <= 0. {
            return 0.;
        }
        self.pip_off = (self.pip_off - frames).max(0.);
        if self.alicorn {
            self.recover_health(self.bonuses.value("alicornHeal", 2.) * frames);
            self.magic_health = (self.magic_health
                + self.bonuses.value("alicornManaHeal", 0.1) * frames)
                .min(self.max_magic_health);
        }
        if self.healing > 0. {
            let amount = self
                .healing
                .min(self.heal_mult * self.bonuses.value("metaMult", 1.) * frames / 5.);
            self.healing -= amount;
            self.recover_health(amount);
        }
        let use_air = if swimming {
            self.parameter("h2oPlav")
        } else {
            0.
        };
        if !breathe(&mut self.breath, swimming, frames, use_air) || protected {
            return 0.;
        }
        // D_INSIDE bypasses wear, shock, vulnerabilities and wound rolls.
        let damage = self.max_health / 500. * frames;
        self.take_damage(damage);
        damage
    }

    // UnitPlayer regenerates passively once per actor frame outside combat.
    // Unlike the hydra effect this neither heals organs nor emits numbers.
    fn passive_regeneration(&mut self, battle: bool) {
        if battle || self.health <= 0. {
            return;
        }
        let amount = self.bonuses.value("regenFew", 0.);
        if amount <= 0. {
            return;
        }
        let cap = self.max_health * self.bonuses.value("regenMax", 0.);
        self.recover_health(amount.min(cap - self.health));
    }

    fn has_magic_keeper(&self) -> bool {
        self.bonuses.value("manaMin", 0.) > 0.
    }

    pub(crate) fn magic_recovery_target(&self, battle: bool) -> f32 {
        if self.health <= 0. {
            return 0.;
        }
        if self.alicorn {
            return self.max_magic_health;
        }
        if battle {
            return 0.;
        }
        let fraction = if self.has_magic_keeper() { 0.5 } else { 0.2 };
        self.max_magic_health * fraction
    }

    pub(super) fn strain(&mut self, drain: f32, seconds: f32, battle: bool) {
        // The finale suit supplies long-term magic. Keep the short spell
        // energy pool and its cooldown independent of the blue HUD bar.
        if self.alicorn {
            return;
        }
        // The prologue and the implant each protect the last point during use.
        let before = self.magic_health;
        let threshold = self.magic_recovery_target(battle);
        let floor = if !self.medical || self.has_magic_keeper() {
            1.
        } else {
            0.
        };
        self.magic_health = (before - drain).max(floor);
        if self.magic_health < threshold {
            self.magic_health =
                (self.magic_health + MAGIC_RECOVERY_PER_SECOND * seconds).min(threshold);
        }
        if self.magic_health != before {
            self.update_trauma();
        }
    }

    // Pending recovery belongs to the current wound. An instant heal can
    // displace it, but a subsequent hit cannot bring the surplus back.
    fn limit_healing(&mut self) {
        self.healing = self
            .healing
            .min((self.max_health - self.radiation - self.health).max(0.));
    }

    pub(crate) fn set_health(&mut self, health: f32) {
        self.health = health.min(self.max_health - self.radiation);
        self.limit_healing();
    }

    pub(crate) fn recover_health(&mut self, amount: f32) -> f32 {
        let before = self.health;
        self.set_health(before + amount.max(0.));
        self.health - before
    }

    pub(super) fn plan_healing(&mut self, amount: f32) -> f32 {
        let before = self.healing;
        self.healing += amount;
        self.limit_healing();
        self.healing - before
    }

    pub(crate) fn recover_magic(&mut self, amount: f32) -> f32 {
        let before = self.magic_health;
        self.magic_health += amount.clamp(0., (self.max_magic_health - before).max(0.));
        if self.magic_health != before {
            self.update_trauma();
        }
        self.magic_health - before
    }
}

/// UnitPlayer.actions rolls for a new aim and for the next frame's trigger
/// independently. The first control pass uses the authored autoAttack value.
pub(super) fn compulsion(
    time: Res<Time<Fixed>>,
    (room, story): (Res<Room>, Res<StoryState>),
    mut players: Query<(
        &PlayerId,
        &Player,
        &mut Vitals,
        &mut Inventory,
        &Pointer,
        &mut Controls,
        &mut sats::Sats,
    )>,
) {
    for (&id, player, mut stats, mut bag, pointer, mut controls, mut sats) in &mut players {
        if !stats.can_attack() {
            controls.suppress_attacks(stats.rat_form() || stats.alicorn);
            if bag.selected().is_some() {
                bag.stow();
            }
            if sats.planning() || sats.queued() > 0 {
                sats.clear();
            }
            continue;
        }
        if room.base
            || story.for_actor(id).is_some_and(StoryState::input_blocked)
            || !stats.active()
            || !stats.forced_attack()
        {
            controls.compulsion = None;
            continue;
        }
        let previous = controls.compulsion;
        let mut attack = crate::input::Compulsion {
            aim: previous
                .map(|last| last.aim)
                .or(pointer.0)
                .unwrap_or(player.feet + Vec2::X * f32::from(player.facing)),
            active: stats.auto_attack,
        };
        let frames = f64::from(REFERENCE_HZ);
        if previous.is_some()
            && (time.elapsed_secs_f64() * frames).fract() < time.delta_secs_f64() * frames
        {
            if sats.queued() == 0 && fastrand::f32() < 0.05 {
                attack.aim = vec2(
                    fastrand::f32() * room.columns as f32,
                    fastrand::f32() * room.rows as f32,
                );
            }
            if fastrand::f32() < 0.1 {
                // UnitPlayer.actions toggles the next trigger after control.
                stats.auto_attack = !attack.active;
            }
        }
        controls.compel(attack, stats.alicorn);
    }
}

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ExperienceFeedback<'w> {
    time: Res<'w, Time<Fixed>>,
    numbers: MessageWriter<'w, CombatNumber>,
    levels: MessageWriter<'w, LevelUp>,
    sounds: MessageWriter<'w, Cue>,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Recipients<'w, 's> {
    pip: Res<'w, PipData>,
    players: Query<
        'w,
        's,
        (
            &'static PlayerId,
            &'static Player,
            &'static mut Vitals,
            &'static mut Focus,
        ),
    >,
    feedback: ExperienceFeedback<'w>,
}

impl Recipients<'_, '_> {
    fn grant(&mut self, room: &Room, reward: Experience) {
        for (&id, actor, mut stats, mut focus) in &mut self.players {
            self.feedback.grant(
                (id, actor, &mut stats, &mut focus),
                &self.pip,
                room,
                &reward,
            );
        }
    }
}

pub(super) fn award(
    room: Res<Room>,
    mut rewards: ResMut<Messages<Experience>>,
    mut recipients: Recipients,
) {
    for reward in rewards.drain() {
        recipients.grant(&room, reward);
    }
}

#[cfg(feature = "coop")]
pub(super) fn award_shared(
    (InRef(room), InRef(amounts)): (InRef<Room>, InRef<[u32]>),
    mut recipients: Recipients,
) {
    for &amount in amounts {
        recipients.grant(
            room,
            Experience {
                amount,
                center: None,
            },
        );
    }
}

impl ExperienceFeedback<'_> {
    pub(crate) fn grant(
        &mut self,
        (owner, actor, stats, focus): (PlayerId, &Player, &mut Vitals, &mut Focus),
        pip: &PipData,
        room: &Room,
        reward: &Experience,
    ) {
        if reward.amount == 0 {
            return;
        }
        let old_level = stats.progress.level;
        let (granted, learned) = stats
            .progress
            .gain_with(reward.amount, Some(&pip.progression));
        self.numbers.write(CombatNumber {
            kind: NumberKind::Experience(owner),
            center: reward
                .center
                .unwrap_or_else(|| actor.feet + Vec2::Y * actor.height(room)),
            amount: reward.amount as f32,
            time: self.time.elapsed_secs_f64(),
        });
        if stats.progress.level != old_level {
            stats.recalculate(pip);
            self.levels.write(LevelUp {
                owner,
                level: stats.progress.level,
            });
            if owner == PlayerId::HOST {
                audible(&mut self.sounds, "levelup", 1.);
            }
            let levels = stats.progress.level - old_level;
            if granted > 0 {
                focus.reward("info/skillPoints", String::new(), granted);
            }
            focus.report_growth(learned, &mut self.sounds);
            focus.reward("info/perkPoint", String::new(), levels);
        }
    }
}

/// Unit.damage uses the same roll on both sides of an attack.
pub(crate) fn shock(fraction: f32) -> u8 {
    let duration = ((0.2 + fastrand::f32() * 0.8) * 30. * 4. * fraction).round() as u8;
    if duration < 5 { 0 } else { duration.min(30) }
}

pub(super) struct InternalHit {
    amount: f32,
    shock: u8,
}

impl InternalHit {
    pub(super) fn report(self, world: &mut World, entity: Entity, center: Vec2, time: f64) {
        if world
            .get_mut::<Player>(entity)
            .is_some_and(|mut actor| actor.impact(0., self.shock))
        {
            world.get_mut::<Focus>(entity).unwrap().drop_carried();
        }
        // Unit.damage hides small internal hits and groups the others
        // with ordinary hits on the player.
        if CombatNumber::show_damage(100, self.amount)
            && let Some(&id) = world.get::<PlayerId>(entity)
        {
            world.write_message(CombatNumber {
                kind: NumberKind::Player(id),
                center,
                amount: self.amount,
                time,
            });
        }
    }
}

/// Read equipped slots without caching a second copy on the player. A broken
/// outfit comes off before the damage roll, while the accessory still applies.
#[derive(Default)]
pub(crate) struct Protection<'a> {
    outfit: Option<(&'a ArmorSpec, crate::catalog::Id, u32)>,
    accessory: Option<&'a ArmorSpec>,
    control_locked: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct DirectHit {
    pub raw: f32,
    pub kind: u8,
    pub armor_multiplier: f32,
    pub penetration: f32,
    pub critical: Option<f32>,
}

impl DirectHit {
    pub(crate) fn number(self, target: PlayerId) -> NumberKind {
        if self.critical.is_some() {
            NumberKind::PlayerCritical(target)
        } else {
            NumberKind::Player(target)
        }
    }

    pub(crate) fn projectile(raw: f32, kind: u8, effects: HitEffects) -> Self {
        Self {
            raw,
            kind,
            armor_multiplier: effects.armor,
            penetration: effects.penetration,
            critical: effects.critical.roll(),
        }
    }

    pub(crate) fn new(raw: f32, kind: u8) -> Self {
        Self {
            raw,
            kind,
            armor_multiplier: 1.,
            penetration: 0.,
            critical: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Wound {
    Blocked,
    Penetrated(f32),
}

impl Wound {
    pub(crate) fn amount(self) -> f32 {
        match self {
            Self::Blocked => 0.,
            Self::Penetrated(amount) => amount,
        }
    }

    pub(crate) fn allows_effects(self, victim: &Vitals) -> bool {
        matches!(self, Self::Penetrated(_)) && victim.health > 0.
    }
}

pub(crate) struct ResolvedHit {
    pub wound: Wound,
    pub armor: f32,
}

#[derive(Clone, Copy)]
enum Delivery {
    Direct {
        multiplier: f32,
        penetration: f32,
        critical: Option<f32>,
    },
    Periodic,
}

impl<'a> Protection<'a> {
    pub fn equipped(bag: &Inventory, catalog: &Catalog, data: &'a PipData) -> Self {
        if bag.rat_form() {
            return Self::default();
        }
        let armor = |id| data.armor_for(catalog.get(id), bag.armor_level(id));
        let outfit = bag
            .worn()
            .and_then(|id| Some((armor(id)?, id, data.entry(catalog.get(id)).max_hp)));
        Self {
            outfit,
            accessory: bag.accessory().filter(|_| !bag.alicorn()).and_then(armor),
            control_locked: false,
        }
    }

    // Read control when the hit lands. A shot can outlive the script
    // or defeat transition that was running when it was fired.
    pub(crate) fn during(mut self, story: &StoryState, id: PlayerId) -> Self {
        self.control_locked = story.controls(id);
        self
    }

    pub(crate) fn knockback(&self, actor: &mut Player, impulse: Vec2) {
        if !self.control_locked {
            actor.knockback(impulse);
        }
    }

    pub(crate) fn after_hit(mut self, bag: &Inventory) -> Self {
        // The hit can break the outfit before Unit.damage rolls its effects.
        self.outfit = self.outfit.filter(|&(_, id, _)| bag.worn() == Some(id));
        self
    }

    fn transmission(&self, kind: u8) -> (f32, f32) {
        let body = self
            .outfit
            .and_then(|(spec, ..)| spec.outfit_resistance(kind));
        let accessory = self.accessory.and_then(|spec| spec.resistance(kind));
        (1. - body.unwrap_or(0.), 1. - accessory.unwrap_or(0.))
    }

    pub(crate) fn vulnerability(&self, stats: &Vitals, kind: u8) -> f32 {
        let (body, accessory) = self.transmission(kind);
        stats
            .bonuses
            .vulnerability_with_armor(kind, body * accessory)
    }

    #[cfg(feature = "client")]
    pub(crate) fn resistance_sources(&self, kind: u8) -> impl Iterator<Item = (&'a str, f32)> {
        let (body, accessory) = self.transmission(kind);
        [
            (self.outfit.map(|(spec, ..)| spec), body),
            (self.accessory, accessory),
        ]
        .into_iter()
        .filter(|&(_, factor)| factor != 1.)
        .filter_map(|(spec, factor)| Some((spec?.id.as_str(), factor)))
    }

    fn accepts_effect(&self, stats: &Vitals, kind: u8) -> bool {
        let vulnerability = self.vulnerability(stats, kind);
        // Unit.damage requires >10% vulnerability. Compare in resistance
        // units so an authored 90% (notably antihim) survives f32 subtraction.
        1. - vulnerability < 0.9
    }

    pub(crate) fn wears_socks(&self) -> bool {
        self.outfit.is_some_and(|(spec, ..)| spec.is_socks())
    }

    pub(crate) fn visibility(&self) -> f32 {
        self.outfit
            .into_iter()
            .map(|(spec, ..)| spec)
            .chain(self.accessory)
            .map(|spec| 1. - spec.sneak)
            .product()
    }

    pub(crate) fn radiation_transmission(&self) -> f32 {
        self.radiation_sources().map(|(_, factor)| factor).product()
    }

    pub(crate) fn radiation_sources(&self) -> impl Iterator<Item = (&'a str, f32)> {
        [self.outfit.map(|(spec, ..)| spec), self.accessory]
            .into_iter()
            .flatten()
            .map(|spec| (spec.id.as_str(), 1. - spec.radx))
    }

    pub fn dodge(&self) -> f32 {
        self.outfit.map_or(NO_ARMOR_DODGE, |(spec, ..)| spec.dexter)
            + self.accessory.map_or(0., |spec| spec.dexter)
    }

    // Bleeding, poison, Pink Cloud and internal damage add no pinok. The
    // existing recoil can still break a new grip. Crystal absorption returns
    // before either check in UnitPlayer.damage.
    fn recoil_fraction(raw: f32, kind: u8, max: f32) -> f32 {
        if matches!(kind, 12 | 13 | 19 | 100) {
            0.
        } else {
            raw / max
        }
    }

    /// UnitPlayer.damage accumulates recoil before armor. Unit.damage
    /// derives shock from HP loss. An active crystal absorbs both, even
    /// on the hit that consumes the last point of mana.
    pub(crate) fn hit_with_impact(
        &self,
        actor: &mut Player,
        victim: &mut Vitals,
        raw: f32,
        kind: u8,
        bag: &mut Inventory,
        focus: &mut Focus,
    ) -> f32 {
        self.hit(actor, victim, DirectHit::new(raw, kind), bag, focus)
            .amount()
    }

    pub(crate) fn hit(
        &self,
        actor: &mut Player,
        victim: &mut Vitals,
        hit: DirectHit,
        bag: &mut Inventory,
        focus: &mut Focus,
    ) -> Wound {
        self.resolve_hit(actor, victim, hit, bag, focus).wound
    }

    /// Return the actual flat protection spent by this hit alongside the
    /// wound. Recalculating it would reroll outfit quality and shield wear.
    pub(crate) fn resolve_hit(
        &self,
        actor: &mut Player,
        victim: &mut Vitals,
        DirectHit {
            raw,
            kind,
            armor_multiplier,
            penetration,
            critical,
        }: DirectHit,
        bag: &mut Inventory,
        focus: &mut Focus,
    ) -> ResolvedHit {
        let crystal = victim.crystal_protects(kind);
        let max = victim.max_health;
        if !crystal {
            let fraction = Self::recoil_fraction(raw, kind, max);
            Self::recoil(actor, fraction, focus);
            if fraction > 0.
                && let Some((id, n)) = victim.lose_supplies(raw, bag)
            {
                let line = focus.notify("info/itemDestr");
                line.item = Some(id);
                line.value = Some(n);
            }
        }
        let resolved = self.apply(
            (actor, victim),
            raw,
            kind,
            Delivery::Direct {
                multiplier: armor_multiplier,
                penetration,
                critical,
            },
            bag,
            |id| {
                focus.notify("info/brokenArmor").item = Some(id);
            },
        );
        if !crystal {
            actor.startle(shock(resolved.wound.amount() / max));
        }
        resolved
    }

    fn recoil(actor: &mut Player, fraction: f32, focus: &mut Focus) {
        if actor.impact(fraction, 0) {
            focus.drop_carried();
        }
    }

    /// UnitPlayer.electroDamage samples pinok before the new impact.
    /// The discharge bypasses flat armor and shields, unlike a spark bullet.
    pub(super) fn discharge(
        &self,
        actor: &mut Player,
        victim: &mut Vitals,
        voltage: f32,
        bag: &mut Inventory,
        focus: &mut Focus,
    ) -> f32 {
        let raw = if actor.staggered() {
            voltage * 2.
        } else {
            voltage
        };
        let shadow = victim.shadow_form();
        let kind = if shadow { 100 } else { 9 };
        if !victim.crystal_protects(kind) {
            Self::recoil(
                actor,
                Self::recoil_fraction(raw, kind, victim.max_health),
                focus,
            );
        }
        let resolved = self.apply((actor, victim), raw, kind, Delivery::Periodic, bag, |id| {
            focus.notify("info/brokenArmor").item = Some(id);
        });
        if shadow {
            actor.shock_shadow();
        }
        resolved.wound.amount()
    }

    fn apply(
        &self,
        (actor, victim): (&Player, &mut Vitals),
        raw: f32,
        kind: u8,
        delivery: Delivery,
        bag: &mut Inventory,
        broken: impl FnOnce(crate::catalog::Id),
    ) -> ResolvedHit {
        // UnitPlayer.damage disables electronics even if a crystal consumes
        // the hit. Each pulse adds its own rounded duration before defenses.
        if kind == 8 && raw > 30. {
            let sensitivity = victim.bonuses.value("pipEmpVulner", 3.);
            victim.pip_off += (raw * sensitivity.max(0.)).round();
        }
        if victim.crystal_absorbs(raw, kind) {
            return ResolvedHit {
                wound: Wound::Blocked,
                armor: 0.,
            };
        }
        let (factor, mut transmission) = self.transmission(kind);
        let mut armor = 0.;
        // Unit.damage(..., true) bypasses flat protection but still wears
        // armor and applies percentage resistances on each chemical pulse.
        let direct = matches!(delivery, Delivery::Direct { .. });
        let physical = direct && matches!(kind, 0 | 1 | 2 | 4 | 10 | 14);
        let magical = direct && matches!(kind, 3 | 5 | 6 | 9 | 11 | 18);
        if physical || magical {
            armor = victim.bonuses.value("skin", 0.);
        }
        if let Some((spec, id, hp)) = self.outfit {
            let wear = match kind {
                7 | 8 | 12 | 13 | 100 => 0.,
                10 => 2.,
                19 => 3.,
                _ => 1.,
            };
            if !spec.und
                && wear > 0.
                && bag.wear_armor(
                    id,
                    hp,
                    raw * factor * wear * victim.bonuses.value("armorVulner", 1.),
                )
            {
                broken(id);
            } else {
                transmission *= factor;
                let condition = ArmorSpec::outfit_condition(bag, id);
                if (physical || magical)
                    && spec.qual > 0.
                    && fastrand::f32() < spec.qual * condition
                {
                    armor += (if magical { spec.marmor } else { spec.armor }) * condition;
                }
            }
        }
        // UnitPlayer.damage handles the EMP timer, crystal, inventory,
        // armor wear and pinok before Unit.damage checks invulner.
        if self.control_locked || victim.downed.is_some() {
            return ResolvedHit {
                wound: Wound::Blocked,
                armor: 0.,
            };
        }
        // Pers.setParameters multiplies the current vulnerability by surviving
        // armor before applying flat resistances from the inventory.
        let mut damage = raw * victim.bonuses.vulnerability_with_armor(kind, transmission);
        // Unit.damage checks the ladder after the raw hit can dislodge
        // the player. Aerial insulation never reduces armor wear or recoil.
        if kind == 9 && actor.support.is_none() && !actor.immersed && actor.ladder == 0 {
            damage *= 0.5;
        }
        // Unit.damage consumes the active magical shield even for direct
        // necrotic and pink hits that bypass conventional body armor.
        if let Delivery::Direct {
            multiplier,
            penetration,
            critical,
        } = delivery
        {
            armor += victim.shield_armor(damage);
            // Weapon.pier reduces combined flat protection only. Surplus
            // penetration cannot amplify a hit or undo elemental resistance.
            armor = (armor * multiplier - penetration).max(0.);
            // Recoil, armor wear and shield depletion depend on the original hit.
            // Only the surviving portion of a bullet can be a critical wound.
            return ResolvedHit {
                wound: victim.direct_wound(damage, kind, armor, critical.unwrap_or(1.)),
                armor,
            };
        }
        ResolvedHit {
            wound: victim.resolve_wound(damage, kind, armor, 1.),
            armor,
        }
    }
}

/// UnitPlayer.h2o starts suffocation on the frame after air runs out.
fn breathe(air: &mut f32, submerged: bool, frames: f32, consumption: f32) -> bool {
    if !submerged {
        *air = (*air + 10. * frames).min(1000.);
    } else if *air > 0. {
        *air = (*air - frames * consumption).max(0.);
    } else {
        return true;
    }
    false
}

// Defer motion changes so ordinary health updates and body movement can
// both read the player. Effect.secEffect sets shok even if crystal absorbed fire.
fn periodic_impact(
    commands: &mut Commands,
    entity: Entity,
    actor: &Player,
    stats: &Vitals,
    raw: f32,
    kind: u8,
) {
    if stats.crystal_protects(kind) {
        if kind == 3 {
            commands.queue(move |world: &mut World| {
                if let Some(mut player) = world.get_mut::<Player>(entity) {
                    player.startle(33);
                }
            });
        }
        return;
    }
    let fraction = Protection::recoil_fraction(raw, kind, stats.max_health);
    if fraction == 0. && !actor.staggered() && kind != 3 {
        return;
    }
    commands.queue(move |world: &mut World| {
        if world
            .get_mut::<Player>(entity)
            .is_some_and(|mut player| player.impact(fraction, if kind == 3 { 33 } else { 0 }))
        {
            let mut focus = world.get_mut::<Focus>(entity).unwrap();
            focus.drop_carried();
        }
    });
}

pub(super) fn advance(
    time: Res<Time<Fixed>>,
    (room, story): (Res<Room>, Res<StoryState>),
    mut players: Query<(Entity, &PlayerId, &Player, &mut Inventory, &mut Vitals)>,
    (catalog, pip): (Res<Catalog>, Res<PipData>),
    mut environment: radiation::Environment,
    mut commands: Commands,
    mut feedback: (
        MessageWriter<Bubble>,
        MessageWriter<PlayerEmission>,
        MessageWriter<CombatNumber>,
        MessageWriter<Cue>,
    ),
) {
    let frames = time.delta_secs() * REFERENCE_HZ;
    // Roll once on each original animation frame, independent of display FPS.
    let now = time.elapsed_secs_f64() * f64::from(REFERENCE_HZ);
    let pulse = now.fract() < f64::from(frames);
    if pulse
        && players.iter().any(|(_, id, _, _, stats)| {
            stats.active() && (*id != PlayerId::HOST || story.defeat <= 0.)
        })
    {
        environment.refresh(&room);
        if (story.control || players.iter().any(|(_, id, ..)| *id != PlayerId::HOST))
            && !room.protects_player()
        {
            environment.affect_creatures(&room, &mut commands);
        }
    }
    for (entity, &id, actor, mut bag, mut stats) in &mut players {
        if stats.downed.is_some() || (story.defeat > 0. && id == PlayerId::HOST) {
            continue;
        }
        let locked = story.controls(id);
        if stats.health > 0.
            && let Some(effect) = stats.advance_armor(
                &bag,
                &catalog,
                &pip,
                !locked && actor.armor_requested,
                frames,
            )
        {
            let key = format!("eff_start/{effect}");
            commands.queue(move |world: &mut World| {
                world.get_mut::<Focus>(entity).unwrap().notify(key);
            });
        }
        let mut clouds = [0.; 3];
        if stats.health <= 0. {
            stats.exposure = 0.;
        } else if pulse {
            let size = actor.size(&room);
            let body = Rect::from_center_size(actor.feet + Vec2::Y * size.y * 0.5, size);
            // UnitPlayer emits one droplet per reference frame only while
            // spending alicorn sprint mana under a roof.
            if stats.alicorn
                && actor.boosting_flight()
                && !room.open_sky
                && stats.mana_recovery < 0.
            {
                feedback.1.write(PlayerEmission::FlightTrail {
                    center: body.center(),
                    velocity: actor.velocity / SPEED_UNIT,
                });
            }
            let (rate, damage) = stats
                .sources
                .sample(&environment.field, body, actor.immersed);
            clouds = damage;
            stats.exposure = rate;
            stats.feed_radiation(rate);
            if !locked && rate > 0. {
                let gear = Protection::equipped(&bag, &catalog, &pip);
                stats.irradiate(1. / REFERENCE_HZ, gear.radiation_transmission());
            }
            if rate > 0.1 && fastrand::f32() < (rate / 10.).min(0.5) {
                feedback
                    .3
                    .write(Cue(format!("geiger{}", fastrand::u8(1..=3)), 1.));
            }
        }
        if pulse
            && stats.health > 0.
            && stats.soaking.tick(actor.swimming)
            && let Some(rule) = pip.timed_effects.get("namok")
        {
            stats.add_effect(&pip, "namok", rule.seconds);
        }
        if actor.swimming && stats.health > 0. && pulse {
            let chance = if stats.breath > 0. { 0.1 } else { 0.5 };
            if fastrand::f32() < chance {
                let mouth = vec2(23. * f32::from(actor.facing), 58.) / TILE;
                feedback.0.write(Bubble(actor.feet + mouth));
            }
        }
        let drowning = stats.sustain(frames, actor.swimming, room.protects_player() || locked);
        if drowning > 0. {
            periodic_impact(&mut commands, entity, actor, &stats, drowning, 100);
        }
        if pulse {
            stats.passive_regeneration(actor.exertion.battle);
        }
        let immersion = actor.immersed.then_some(effects::Immersion {
            swimming: actor.swimming,
            damage: room.radiation.contact,
        });
        if stats.health > 0.
            && (immersion.is_some_and(|water| water.damage.is_some())
                || clouds != [0.; 3]
                || !stats.effects.is_empty()
                || stats.bleeding > 0.
                || stats.poison > 0.
                || stats.wound_cooldown > 0.)
        {
            // Expiry is infrequent. Queue the notice at the existing pre-attack
            // flush so ticking vitals never locks the focus used by body motion.
            let center = actor.center(&room);
            let tick = stats.tick_effects(time.delta_secs(), &pip, immersion, |id, meal| {
                Focus::queue_effect_end(&mut commands, entity, id, meal, center);
            });
            if tick.fetter
                && let Some(origin) = actor.fetter
            {
                feedback.1.write(PlayerEmission::Fetter(origin));
            }
            if tick.blind {
                feedback.1.write(PlayerEmission::Blind(actor.feet));
            }
            if tick.drip {
                commands.write_message(MotionEvent::drip(actor.feet, actor.height(&room)));
            }
            if tick.fire.is_some() {
                feedback.1.write(PlayerEmission::Flame(center));
            }
            // Effect.secEffect and Unit.step can both fire on the same tick.
            // Only the drink originates at the mouth. Toxic water has no emitter.
            if tick.intoxication > 0. {
                let mouth = vec2(20. * f32::from(actor.facing), 40.) / TILE;
                feedback.1.write(PlayerEmission::Poison(actor.feet + mouth));
            }
            if tick.poison > 0. {
                feedback.1.write(PlayerEmission::Poison(center));
            }
            if let Some(number) = CombatNumber::healing(tick.recovered, center, &time) {
                feedback.2.write(number);
            }
            if tick.sacrifice > 0. && !room.protects_player() {
                feedback
                    .1
                    .write(PlayerEmission::Blood { center, count: 50 });
                if !locked {
                    let hit = stats.internal_hit(tick.sacrifice);
                    let time = time.elapsed_secs_f64();
                    commands
                        .queue(move |world: &mut World| hit.report(world, entity, center, time));
                }
            }
            for (kind, raw) in radiation::cloud_damage(clouds)
                .into_iter()
                .chain([
                    (19, tick.pink),
                    (10, tick.acid),
                    (3, tick.fire.unwrap_or_default()),
                    (12, tick.intoxication),
                    (13, tick.bleeding),
                    (12, tick.poison),
                ])
                .chain(tick.water)
            {
                if raw <= 0. || stats.health <= 0. {
                    continue;
                }
                if !room.protects_player() {
                    periodic_impact(&mut commands, entity, actor, &stats, raw, kind);
                    let amount = if matches!(kind, 3 | 7 | 10 | 16 | 19) {
                        let gear = Protection::equipped(&bag, &catalog, &pip).during(&story, id);
                        gear.apply(
                            (actor, &mut stats),
                            raw,
                            kind,
                            Delivery::Periodic,
                            &mut bag,
                            |id| {
                                commands.queue(move |world: &mut World| {
                                    world
                                        .get_mut::<Focus>(entity)
                                        .unwrap()
                                        .notify("info/brokenArmor")
                                        .item = Some(id);
                                });
                            },
                        )
                        .wound
                        .amount()
                    } else if locked {
                        0.
                    } else {
                        stats.wound(raw, kind, 0.)
                    };
                    if amount <= 0. {
                        continue;
                    }
                    #[cfg(feature = "client")]
                    if kind == 13 {
                        commands.write_message(crate::creature::HitFx::Contact {
                            body: crate::creature::HitFx::body(actor, &stats, &room),
                            contact: None,
                            scale: 1.,
                            wound: crate::creature::WoundFx {
                                kind,
                                amount,
                                boosted: false,
                            },
                        });
                    }
                    feedback.2.write(CombatNumber {
                        kind: if kind == 19 {
                            NumberKind::PinkCloud
                        } else {
                            NumberKind::Periodic
                        },
                        center,
                        amount,
                        time: time.elapsed_secs_f64(),
                    });
                }
            }
        }
    }
}

pub(super) fn feedback(
    mut players: Query<(Entity, &PlayerId, &Player, &mut Vitals, &mut Focus)>,
    (time, room, mut numbers): (Res<Time<Fixed>>, Res<Room>, MessageWriter<CombatNumber>),
    mut critical: MessageWriter<CriticalHealth>,
    mut sounds: MessageWriter<Cue>,
) {
    let mut low_health = false;
    for (entity, &owner, player, mut stats, mut focus) in &mut players {
        if stats.is_added() {
            stats.reported_severity = stats.severity;
        }
        // Unit.damage shares a 45-frame label cooldown across status names.
        // The number renderer already groups these by victim, including refreshes.
        if let Some(key) = stats.hurt.status {
            stats.hurt.status = None;
            if stats.health > 0. {
                numbers.write(CombatNumber {
                    center: player.center(&room),
                    kind: NumberKind::Status(entity, key),
                    amount: 0.,
                    time: time.elapsed_secs_f64(),
                });
            }
        }
        #[cfg(feature = "client")]
        if stats.hurt.remark {
            stats.hurt.remark = false;
            if stats.health > 0. {
                focus.remark.get_or_insert("dam");
            }
        }
        if stats.hurt.critical {
            stats.hurt.critical = false;
            critical.write(CriticalHealth(owner));
            low_health = true;
        }
        for (index, &level) in stats.severity.iter().enumerate() {
            if level <= stats.reported_severity[index] {
                continue;
            }
            let message = match index {
                4 if level < 2 => continue,
                4 => "tmana",
                3 => "blood",
                _ => "trauma",
            };
            focus.notify(format!("info/{message}{level}"));
        }
        stats.reported_severity = stats.severity;
    }
    if low_health {
        audible(&mut sounds, "lowhp", 1.);
    }
}

#[cfg(test)]
#[path = "../../tests/unit/play/health.rs"]
mod tests;
