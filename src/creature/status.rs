//! Unit.checkWater and Effect.step share the source frame clock.
use super::*;
use crate::{play::Periodic, room::Object};

// Unit.setHeroVulners runs after temporary resistances are subtracted.
// Hero types are alternatives, not cumulative ranks.
fn hero_vulnerability(hero: u8, kind: u8) -> f32 {
    match (hero, kind) {
        (0, _) => 1.,
        (3, 8) => 0.8 * 0.75,
        (_, 8) => 0.8,
        (_, 15 | 16 | 18) => 0.7,
        (2, 0) => 0.5,
        (2, 1 | 2) => 0.65,
        (2, 4) => 0.75,
        (3, 5) => 0.6,
        (3, 6) => 0.5,
        (3, 3 | 9) => 0.7,
        _ => 1.,
    }
}

impl Room {
    /// Unit.putLoc and Unit.setEffParams reset non-player Pink Cloud
    /// vulnerability in biome 5, including newly summoned units.
    pub(crate) fn unit_immunity(&self, data: &PipData, kind: u8) -> bool {
        kind == 19
            && data
                .loot_pools
                .get(&self.region)
                .is_some_and(|land| land.biome == 5)
    }
}

impl Object {
    pub(crate) fn hero_type(&self) -> u8 {
        self.actor.as_ref().map_or(0, |actor| actor.hero)
    }
}

// Unit.setParameters replays active effects when the set changes.
// Keep the few fields consumed by NPCs, independent of player skills.
#[derive(Clone)]
pub(super) struct Modifiers {
    pub(super) drag: f32,
    pub(super) precision: f32,
    pub(super) melee_rate: f32,
    resistance: Vec<(u8, f32)>,
}

impl Default for Modifiers {
    fn default() -> Self {
        Self {
            drag: 1.,
            precision: 1.,
            melee_rate: 1.,
            resistance: Vec::new(),
        }
    }
}

impl Stats {
    // A newly spawned target can be hit before it receives its brain.
    // Its placement already carries the same hero type as Level::for_object.
    pub(crate) fn incoming_damage(
        &self,
        obj: &Object,
        brain: Option<&Brain>,
        amount: f32,
        kind: u8,
    ) -> f32 {
        match brain {
            Some(brain) => brain.damage_taken(self, amount, kind),
            None => self.damage_taken(amount, kind) * hero_vulnerability(obj.hero_type(), kind),
        }
    }

    // Unit.damage excludes doop actors from both blind and contusion.
    // Slime and Necros use that flag without being mechanisms.
    pub(crate) fn susceptible_to_disruption(&self) -> bool {
        !self.mechanism && !self.slime && !matches!(self.rig, Rig::Necros | Rig::Spectre)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Immersion {
    #[default]
    Dry,
    Wading,
    Swimming,
}

impl Body<'_> {
    pub(super) fn immersion(&self, height: f32) -> Immersion {
        if self.wet {
            Immersion::Swimming
        } else if self.room.wading_at(self.feet, height) {
            Immersion::Wading
        } else {
            Immersion::Dry
        }
    }
}

impl Brain {
    pub(super) fn immersed(&self) -> bool {
        self.immersion != Immersion::Dry
    }

    fn update_immersion(&mut self, body: &Body, height: f32) -> bool {
        let previous = self.immersed();
        self.immersion = body.immersion(height);
        previous != self.immersed()
    }

    // Scheduled actors have no lift or splash effects. Keep the authored
    // feet when crouching, but use the lowered height for both probes.
    pub(super) fn resident_body<'a>(
        &mut self,
        room: &'a Room,
        center: Vec2,
        size: Vec2,
        stats: Option<&Stats>,
    ) -> Body<'a> {
        let feet = Self::feet_at(center, size);
        let size = stats.map_or(size, |s| self.stance_size(s, size));
        let body = Body {
            room,
            feet,
            size,
            wet: room.swimming_at(feet, size.y),
            lifted: false,
        };
        self.update_immersion(&body, size.y);
        body
    }

    pub(crate) fn resident_water(
        &mut self,
        room: &Room,
        center: Vec2,
        obj: &Object,
        remains: Option<&Remains>,
        species: &CreatureData,
    ) -> bool {
        let (size, stats) = match remains {
            Some(body) => (body.size, None),
            None => (obj.size.into(), Some(&species.entries[&obj.id].stats)),
        };
        self.resident_body(room, center, size, stats).wet
    }

    // Unit.checkWater uses a second, lower probe for bodies taller than a
    // tile. It changes contact and friction, but only body.wet (isPlav)
    // can extinguish a burn or advance the soaking timer.
    pub(super) fn water_contact(
        &mut self,
        commands: &mut Commands,
        body: &Body,
        height: f32,
        mass: f32,
        alive: bool,
        pulse: bool,
    ) {
        if self.update_immersion(body, height) {
            let vy = self.velocity.y / SPEED;
            // Unit.die disables idle splashes. A fast entry still splashes.
            if alive || vy.abs() > 8. {
                commands.write_message(MotionEvent::unit_splash(
                    body.feet,
                    height,
                    self.velocity.y,
                    mass,
                ));
            }
            let sound = if vy < -5. {
                Some(match mass {
                    m if m > 2. => "fall_water0",
                    m if m > 0.4 => "fall_water1",
                    m if m > 0.2 => "fall_water2",
                    _ => "fall_item_water",
                })
            } else if vy > 5. && mass > 0.4 {
                Some("fall_water2")
            } else {
                None
            };
            if let Some(key) = sound {
                commands.write_message(SpatialCue(Cue(key.into(), vy.abs() / 10.), body.feet));
            }
        }
        if pulse && self.immersion == Immersion::Wading && self.velocity.x.abs() > 3. * SPEED {
            commands.write_message(MotionEvent::Splash {
                position: body.feet + Vec2::Y * height * 0.25,
                width: body.size.x,
                speed: 0.,
                count: 1,
            });
        }
    }

    // Unit.actions runs after control, including contact and weapon release.
    // Effect.secEffect then replaces the decayed value on a burning pulse.
    pub(crate) fn finish_shock(&mut self, decay: bool, burn_tick: bool) {
        if burn_tick {
            self.shock = 33;
        } else if decay {
            self.shock = self.shock.saturating_sub(1);
        }
    }

    pub(crate) fn damage_taken(&self, stats: &Stats, amount: f32, kind: u8) -> f32 {
        if stats.rig == Rig::Spectre || self.in_shadow() {
            return 0.;
        }
        self.ailments
            .damage_taken(Some((stats, self.level.hero)), amount, kind)
    }
}

// Chemical burns and Pink Cloud each refresh their own duration. A weaker
// dose keeps both the stronger dose's damage and its source.
#[derive(Default, Clone)]
struct TimedWound {
    remaining: u16,
    power: f32,
    owner: Option<PlayerId>,
}

impl TimedWound {
    fn refresh(&mut self, frames: u16, power: f32, owner: Option<PlayerId>) -> bool {
        self.remaining = frames;
        if power < self.power {
            return false;
        }
        self.power = power;
        self.owner = owner;
        true
    }

    fn tick(&mut self) -> Option<(Periodic, f32)> {
        if self.remaining == 0 {
            return None;
        }
        let due = self.remaining.is_multiple_of(REFERENCE_HZ as u16);
        let damage = self.power;
        self.remaining -= 1;
        if self.remaining == 0 {
            self.power = 0.;
        }
        due.then_some((Periodic::Affliction(self.owner), damage))
    }
}

/// UnitTrain uses the same effects as living units, without a brain or AI.
/// Normal actors retain the state in their brain across room transitions.
#[derive(Component, Default, Clone)]
pub(crate) struct Ailments {
    burning: u16,
    burn_damage: f32,
    chemburn: TimedWound,
    pink_cloud: TimedWound,
    freezing: u16,
    contusion: u16,
    soaking: crate::play::health::Soaking,
    wet_time: u16,
    pub(super) modifiers: Modifiers,
    pub(super) wounds: Wounds,
    blindness: u16,
    // Effects share their original clocks, but can come from different combatants.
    burn_owner: Option<PlayerId>,
    // A blocked splash can still hurt on its first chemical burn pulse.
    pub(super) pending_acid: Option<Offender>,
    poison_owner: Option<PlayerId>,
    bleed_owner: Option<PlayerId>,
}

impl Ailments {
    pub(crate) fn burning(&self) -> bool {
        self.burning > 0
    }

    pub(crate) fn accepts_status(&self, target: Option<(&Stats, u8)>, effect: Affliction) -> bool {
        let kind = match effect {
            Affliction::Cut | Affliction::PinkCloud
                if target.is_some_and(|(s, _)| s.mechanism || s.robot) =>
            {
                return false;
            }
            Affliction::Cut => 13,
            Affliction::PinkCloud => 19,
            Affliction::Poison => 12,
            Affliction::Chemburn => 10,
            Affliction::Burning => 3,
            Affliction::Freezing if !target.is_some_and(|(s, _)| s.mechanism) => 11,
            Affliction::Blindness if target.is_some_and(|(s, _)| s.susceptible_to_disruption()) => {
                5
            }
            _ => return false,
        };
        self.damage_taken(target, 1., kind) > 0.1
    }

    fn active_modifiers(&self) -> [bool; 5] {
        [
            self.burning > 0,
            self.freezing > 0,
            self.wet_time > 0,
            self.blindness > 0,
            self.contusion > 0,
        ]
    }

    fn refresh_modifiers(&mut self, before: [bool; 5], data: &PipData) {
        let active = self.active_modifiers();
        if active == before {
            return;
        }
        let modifiers = &mut self.modifiers;
        modifiers.drag = 1.;
        modifiers.precision = 1.;
        modifiers.melee_rate = 1.;
        modifiers.resistance.clear();
        for (id, enabled) in ["burning", "freezing", "namok", "blindness", "contusion"]
            .into_iter()
            .zip(active)
        {
            if !enabled {
                continue;
            }
            let Some(rule) = data.timed_effects.get(id) else {
                continue;
            };
            for curve in &rule.curves {
                let change = curve.sample(id, 1, 1);
                match change.target {
                    "tormoz" => modifiers.drag = change.step.apply(modifiers.drag),
                    "precMultCont" => modifiers.precision = change.step.apply(modifiers.precision),
                    "rapidMultCont" => {
                        modifiers.melee_rate = change.step.apply(modifiers.melee_rate)
                    }
                    key => {
                        if let Some(kind) = key.strip_prefix("res/").and_then(|s| s.parse().ok()) {
                            modifiers.resistance.push((kind, change.step.1));
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn concuss(&mut self, data: &PipData) {
        let before = self.active_modifiers();
        self.contusion = (data.timed_effects["contusion"].seconds * REFERENCE_HZ) as u16;
        self.refresh_modifiers(before, data);
    }

    pub(crate) fn bleed(&mut self, amount: f32, owner: Option<PlayerId>) {
        self.wounds.bleeding += amount;
        self.bleed_owner = owner;
    }

    pub(crate) fn blocked_splash(&mut self, source: Offender, power: f32) {
        if power >= self.chemburn.power {
            self.pending_acid = Some(source);
        }
    }

    /// Both held weapons and innate projectiles use the effect's own timer.
    pub(crate) fn weapon_effect(
        &mut self,
        effect: Affliction,
        power: f32,
        owner: Option<PlayerId>,
        data: &PipData,
    ) -> &'static str {
        let id = match effect {
            Affliction::Burning => "burning",
            Affliction::Freezing => "freezing",
            Affliction::Blindness => "blindness",
            Affliction::Chemburn => "chemburn",
            Affliction::PinkCloud => "pinkcloud",
            Affliction::Cut | Affliction::Poison => return self.afflict(effect, 0, power, owner),
        };
        self.apply_affliction(
            effect,
            (data.timed_effects[id].seconds * REFERENCE_HZ) as u16,
            power,
            owner,
            data,
        )
    }

    fn apply_affliction(
        &mut self,
        effect: Affliction,
        frames: u16,
        power: f32,
        owner: Option<PlayerId>,
        data: &PipData,
    ) -> &'static str {
        let before = self.active_modifiers();
        let name = self.afflict(effect, frames, power, owner);
        self.refresh_modifiers(before, data);
        name
    }

    pub(crate) fn damage_taken(&self, target: Option<(&Stats, u8)>, amount: f32, kind: u8) -> f32 {
        // UnitTrain keeps the default vulnerabilities (including its EMP
        // override), except that bloodless actors do not bleed.
        let (base, hero) = match target {
            Some((stats, hero)) => (stats.damage_taken(amount, kind), hero),
            None if kind == 13 => return 0.,
            None => (amount, 0),
        };
        let resistance: f32 = self
            .modifiers
            .resistance
            .iter()
            .filter(|(k, _)| *k == kind)
            .map(|(_, value)| value)
            .sum();
        (base - amount * resistance).max(0.) * hero_vulnerability(hero, kind)
    }

    fn afflict(
        &mut self,
        effect: Affliction,
        frames: u16,
        power: f32,
        owner: Option<PlayerId>,
    ) -> &'static str {
        match effect {
            Affliction::Chemburn => {
                if self.chemburn.refresh(frames, power, owner) {
                    self.pending_acid = None;
                }
                "eff/chemburn"
            }
            Affliction::PinkCloud => {
                self.pink_cloud.refresh(frames, power, owner);
                "eff/pinkcloud"
            }
            Affliction::Cut => {
                self.bleed(power, owner);
                "info/cut"
            }
            Affliction::Poison => {
                self.wounds.poison += power;
                if power > 0. {
                    self.poison_owner = owner;
                }
                "pip/poison"
            }
            Affliction::Burning => {
                // Unit.addEffect refreshes duration, retaining the stronger burn.
                self.freezing = 0;
                self.burning = frames;
                if power >= self.burn_damage {
                    self.burn_damage = power;
                    self.burn_owner = owner;
                }
                "eff/burning"
            }
            Affliction::Freezing => {
                self.burning = 0;
                self.burn_damage = 0.;
                self.freezing = frames;
                "eff/freezing"
            }
            Affliction::Blindness => {
                // precMultCont affects ranged precision only. Contact attacks
                // of the small ground and flying species do not roll it.
                self.blindness = frames;
                "eff/blindness"
            }
        }
    }

    pub(crate) fn tick(
        &mut self,
        commands: &mut Commands,
        entity: Entity,
        center: Vec2,
        (feet, water_height): (Vec2, f32),
        wet: bool,
        data: &PipData,
    ) -> bool {
        #[cfg(feature = "client")]
        if self.burning > 0 {
            commands.write_message(view::StatusParticle {
                source: entity,
                position: center,
                name: "flame",
            });
        }
        if !wet && self.wet_time > 0 && self.wet_time.is_multiple_of(REFERENCE_HZ as u16) {
            commands.write_message(MotionEvent::drip(feet, water_height));
        }
        self.soak(wet, data);
        self.tick_damage(wet, data, |origin, damage, kind| {
            #[cfg(feature = "client")]
            if kind == 12 {
                commands.write_message(view::StatusParticle {
                    source: entity,
                    position: center,
                    name: "poison",
                });
            }
            origin.damage(commands, entity, center, damage, kind);
        })
    }

    // CheckWater runs even when no damage or displacement is pending.
    pub(crate) fn soak(&mut self, wet: bool, data: &PipData) {
        let before = self.active_modifiers();
        if self.soaking.tick(wet)
            && let Some(rule) = data.timed_effects.get("namok")
        {
            self.wet_time = (rule.seconds * REFERENCE_HZ) as u16;
        }
        self.wet_time = self.wet_time.saturating_sub(1);
        self.refresh_modifiers(before, data);
    }

    pub(crate) fn needs_tick(&self) -> bool {
        self.burning()
            || self.chemburn.remaining > 0
            || self.pink_cloud.remaining > 0
            || self.wounds.bleeding > 0.
            || self.wounds.poison > 0.
            || self.freezing > 0
            || self.contusion > 0
            || self.blindness > 0
    }

    pub(crate) fn tick_damage(
        &mut self,
        wet: bool,
        data: &PipData,
        mut emit: impl FnMut(Periodic, f32, u8),
    ) -> bool {
        if let Some((origin, damage)) = self.chemburn.tick() {
            let origin = self.pending_acid.take().map_or(origin, Periodic::SlimeBurn);
            emit(origin, damage, 10);
        }
        if let Some((origin, damage)) = self.pink_cloud.tick() {
            emit(origin, damage, 19);
        }
        let burn = self.effects(wet, data);
        if let Some(damage) = burn {
            emit(Periodic::Affliction(self.burn_owner), damage, 3);
        }
        if let Some((bleed, poison)) = self.wounds.tick() {
            for (kind, damage, owner) in [
                (13, bleed, self.bleed_owner),
                (12, poison, self.poison_owner),
            ] {
                if damage > 0. {
                    emit(Periodic::Affliction(owner), damage, kind);
                }
            }
        }
        burn.is_some()
    }

    pub(crate) fn effects(&mut self, wet: bool, data: &PipData) -> Option<f32> {
        let before = self.active_modifiers();
        self.freezing = self.freezing.saturating_sub(1);
        self.blindness = self.blindness.saturating_sub(1);
        self.contusion = self.contusion.saturating_sub(1);
        let mut damage = None;
        if self.burning > 0 {
            // Effect.step checks swimming immediately, then once per second.
            let due = self.burning.is_multiple_of(REFERENCE_HZ as u16);
            self.burning -= 1;
            if self.burning == 0 || due && wet {
                self.burning = 0;
                self.burn_damage = 0.;
            } else if due {
                damage = Some(self.burn_damage);
            }
        }
        self.refresh_modifiers(before, data);
        damage
    }
}

type TrainingTarget<'a> = (
    Entity,
    &'a Prop,
    &'a Position,
    Option<&'a avian2d::prelude::Rotation>,
    &'a mut Health,
    &'a mut Ailments,
);

pub(super) fn training(
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    room: Res<Room>,
    data: Res<PipData>,
    mut targets: Query<TrainingTarget>,
) {
    if !inhibitor::actor_tick(&time) {
        return;
    }
    for (entity, prop, pos, rotation, mut hp, mut ailments) in &mut targets {
        let obj = &room.objects[prop.0];
        // UnitTrain.control restores HP on each reference frame. Effects
        // stay active, so every periodic hit still traverses normal damage.
        if hp.0 != obj.full_health() {
            hp.0 = obj.full_health();
        }
        let h = crate::physics::rotated_size(obj.size.into(), rotation).y;
        let feet = pos.0 - Vec2::Y * (h * 0.5);
        let wet = room.wet(pos.0 + Vec2::Y * (h * 0.25));
        ailments.tick(&mut commands, entity, pos.0, (feet, h), wet, &data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wading_conducts_electricity_but_does_not_extinguish_a_burn() {
        let mut room = super::super::tests::arena();
        room.tiles[8 + 2].water = true;
        let body = Body {
            feet: vec2(2.5, 1.),
            size: vec2(1., 2.),
            room: &room,
            wet: false,
            lifted: false,
        };
        let mut brain = Brain::default();
        let mut world = World::new();
        world.init_resource::<Messages<MotionEvent>>();
        brain.water_contact(&mut world.commands(), &body, body.size.y, 1., true, true);
        assert!(!brain.airborne());
        brain.ailments.afflict(
            Affliction::Burning,
            7 * REFERENCE_HZ as u16,
            6.,
            Some(PlayerId::HOST),
        );
        assert_eq!(
            brain.ailments.effects(body.wet, &PipData::default()),
            Some(6.)
        );
        brain.water_contact(&mut world.commands(), &body, 1., 1., true, true);
        assert!(brain.airborne());
        world.flush();
        assert_eq!(world.resource::<Messages<MotionEvent>>().len(), 2);
    }

    #[test]
    #[ignore = "requires the compiled status curves"]
    fn contusion_stacks_with_ice_and_blindness_but_only_refreshes_itself() {
        let data = &crate::content::PIP;
        let mut brain = Brain::default();
        brain.ailments.concuss(data);
        brain.ailments.effects(false, data);
        brain.ailments.concuss(data);
        brain
            .ailments
            .weapon_effect(Affliction::Freezing, 0., Some(PlayerId::HOST), data);
        brain
            .ailments
            .weapon_effect(Affliction::Blindness, 0., Some(PlayerId::HOST), data);
        assert_eq!(brain.ailments.contusion, 1800);
        assert_eq!(brain.ailments.modifiers.drag, 0.75 * 0.75);
        assert_eq!(brain.ailments.modifiers.precision, 0.8 * 0.4);
        assert_eq!(brain.ailments.modifiers.melee_rate, 0.8);
        assert_eq!(brain.stun, 0);
        for _ in 0..450 {
            brain.ailments.effects(false, data);
        }
        assert_eq!(brain.ailments.modifiers.precision, 0.8);
        assert_eq!(brain.ailments.modifiers.drag, 0.75);
        for _ in 450..1800 {
            brain.ailments.effects(false, data);
        }
        assert_eq!(
            (
                brain.ailments.modifiers.drag,
                brain.ailments.modifiers.precision,
                brain.ailments.modifiers.melee_rate
            ),
            (1., 1., 1.)
        );
    }

    #[test]
    fn wounds_add_without_restarting_the_clock_or_cancelling_burns() {
        let data = PipData::default();
        let mut brain = Brain::default();
        let second = REFERENCE_HZ as u16;
        brain
            .ailments
            .afflict(Affliction::Burning, second * 7, 6., Some(PlayerId::HOST));
        brain.ailments.bleed(2., Some(PlayerId::HOST));
        assert_eq!(brain.ailments.effects(false, &data), Some(6.));
        assert_eq!(brain.ailments.wounds.tick(), Some((2_f32.sqrt(), 0.)));
        for frame in 1..second {
            if frame == second / 2 {
                brain.ailments.bleed(2., Some(PlayerId::HOST));
                brain
                    .ailments
                    .afflict(Affliction::Poison, 0, 4., Some(PlayerId::HOST));
            }
            assert_eq!(brain.ailments.effects(true, &data), None);
            assert_eq!(brain.ailments.wounds.tick(), None);
        }
        assert_eq!(brain.ailments.effects(true, &data), None);
        assert_eq!(brain.ailments.burning, 0);
        assert_eq!(brain.ailments.wounds.tick(), Some((3.8_f32.sqrt(), 2.)));
        for _ in 0..20 * second {
            brain.ailments.wounds.tick();
        }
        assert_eq!(brain.ailments.wounds.bleeding, 0.);
        assert_eq!(brain.ailments.wounds.poison, 0.);
    }

    #[test]
    fn pink_cloud_keeps_the_stronger_dose_and_ticks_independently_of_acid() {
        let mut status = Ailments::default();
        let data = PipData::default();
        let second = REFERENCE_HZ as u16;
        status.afflict(Affliction::PinkCloud, second, 20., None);
        status.afflict(Affliction::Chemburn, second, 4., Some(PlayerId(1)));
        let mut pulses = Vec::new();
        for frame in 0..=3 * second {
            if frame == 1 {
                status.afflict(Affliction::PinkCloud, 2 * second, 10., Some(PlayerId::HOST));
            }
            status.tick_damage(false, &data, |origin, damage, kind| {
                let Periodic::Affliction(owner) = origin else {
                    panic!("unexpected wound source");
                };
                pulses.push((frame, kind, damage, owner));
            });
        }
        assert_eq!(
            pulses,
            [
                (0, 10, 4., Some(PlayerId(1))),
                (0, 19, 20., None),
                (1, 19, 20., None),
                (second + 1, 19, 20., None),
            ]
        );
        assert!(!status.needs_tick());
    }

    #[test]
    fn burning_refreshes_without_stacking_and_water_stops_the_next_tick() {
        let data = PipData::default();
        let mut brain = Brain::default();
        let second = REFERENCE_HZ as u16;
        brain
            .ailments
            .afflict(Affliction::Burning, second * 7, 6., Some(PlayerId::HOST));
        let tick = brain.ailments.effects(false, &data);
        assert_eq!(tick, Some(6.));
        assert_eq!(brain.shock, 0);
        brain.finish_shock(true, tick.is_some());
        for remaining in (1..=33).rev() {
            let tick = brain.ailments.effects(true, &data);
            assert!(tick.is_none());
            assert_eq!(brain.shock, remaining);
            brain.finish_shock(true, tick.is_some());
        }
        assert_eq!(brain.shock, 0);
        brain
            .ailments
            .afflict(Affliction::Burning, second * 7, 6., Some(PlayerId::HOST));
        brain
            .ailments
            .afflict(Affliction::Burning, second * 7, 2., Some(PlayerId::HOST));
        for frame in 0..second * 7 {
            assert_eq!(
                brain.ailments.effects(false, &data),
                (frame % second == 0).then_some(6.)
            );
        }
        assert_eq!(brain.ailments.effects(false, &data), None);
        brain
            .ailments
            .afflict(Affliction::Burning, second * 7, 2., Some(PlayerId::HOST));
        assert_eq!(brain.ailments.effects(true, &data), None);
        assert_eq!(brain.ailments.burning, 0);
    }

    #[test]
    #[ignore = "requires the compiled biomes"]
    fn pink_cloud_immunity_only_applies_to_canterlot_units() {
        let pip = &crate::content::PIP;
        let mut room = crate::creature::tests::arena();
        for (land, immune) in [
            ("random_plant", false),
            ("minst", true),
            ("random_canter", true),
        ] {
            room.region = land.to_owned();
            assert_eq!(room.unit_immunity(pip, 19), immune);
            assert!(!room.unit_immunity(pip, 8));
        }
    }

    #[test]
    #[ignore = "requires the compiled status curves"]
    fn soaking_and_freezing_stack_and_expire_independently() {
        let pack = crate::content::test_game();
        let pip = &crate::content::PIP;
        let mut data: CreatureData = pack.decode("creatures").unwrap();
        let stats = &mut data.entries.get_mut("rat").unwrap().stats;
        stats.fire = 0.55;
        let mut brain = Brain::default();
        for _ in 0..100 {
            brain.ailments.soak(true, pip);
        }
        assert_eq!(brain.ailments.wet_time, 1799);
        assert!(
            brain
                .ailments
                .accepts_status(Some((stats, brain.level.hero)), Affliction::Burning)
        );
        brain
            .ailments
            .apply_affliction(Affliction::Freezing, 2, 0.75, Some(PlayerId::HOST), pip);
        assert!((brain.damage_taken(stats, 10., 3) - 0.5).abs() < 0.001);
        assert!(
            !brain
                .ailments
                .accepts_status(Some((stats, brain.level.hero)), Affliction::Burning)
        );
        for _ in 0..2 {
            brain.ailments.soak(false, pip);
            brain.ailments.effects(false, pip);
        }
        assert!(
            brain
                .ailments
                .accepts_status(Some((stats, brain.level.hero)), Affliction::Burning)
        );
        assert!((brain.damage_taken(stats, 10., 3) - 3.).abs() < 0.001);
        // Wetness subtracts 0.25 before type 3 scales fire by 0.7. The
        // resulting 0.091 vulnerability is below the ignition threshold.
        stats.fire = 0.38;
        brain.level.hero = 3;
        assert!((brain.damage_taken(stats, 10., 3) - 0.91).abs() < 0.001);
        assert!(
            !brain
                .ailments
                .accepts_status(Some((stats, brain.level.hero)), Affliction::Burning)
        );
    }
}
