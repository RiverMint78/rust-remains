//! Unit.damageWall and Unit.udarBox. Contact and wall damage bypass
//! player attacks and critical hits, but still award normal kill credit.
use super::*;
use crate::play::{PlayerId, Wound};

impl Brain {
    // Box, wall and spike damage is an unarmed physical impact. The contact
    // has already exchanged momentum, and never rolls weapon modifiers.
    pub(crate) fn impact_defense(&mut self, stats: &Stats, raw: f32, kind: u8) -> Option<Wound> {
        let before = self.damage_taken(stats, raw, kind);
        if before <= 0. || self.collapsing() {
            return None;
        }
        let defense = self.defend(stats, before, 1., kind, 0., false);
        Some(Wound::physical(kind, before, defense))
    }

    pub(crate) fn accepts_box_from(&self, source: usize) -> bool {
        self.accepts_box() && !self.rides(source)
    }

    /// Body checks share the brief immunity from falling props.
    pub(crate) fn snap_jaws(
        &mut self,
        jaws: &mut crate::play::hazards::Jaws,
        stats: &super::Stats,
    ) -> f32 {
        self.contact_immunity = ImpactTarget::CONTACT_IMMUNITY;
        jaws.snap(&mut self.velocity, stats.mass / 50., stats.knocked)
    }

    pub(crate) fn try_ram(&mut self) -> bool {
        if !self.accepts_box() {
            return false;
        }
        self.contact_immunity = ImpactTarget::CONTACT_IMMUNITY;
        true
    }

    // A box transfers momentum without interrupting a clinging bite.
    pub(crate) fn take_box_velocity(&mut self, after: Vec2) {
        self.shove += after - self.velocity;
        self.velocity = after;
    }

    // Unit.damage rolls shok for each wound. Unit.otbros adds each impulse
    // independently, including hits which the armor absorbed completely.
    pub(crate) fn direct_hit(&mut self, health_fraction: f32, impulse: Vec2) {
        if health_fraction > 0. {
            self.shock = self.shock.max(shock(health_fraction));
            self.expose(200.);
        }
        if impulse == Vec2::ZERO {
            return;
        }
        // UnitBloat.otbros releases a bite before the next flight decision.
        if let Some(flight) = &mut self.flight
            && flight.phase == flight::Phase::Clinging
        {
            flight.phase = flight::Phase::Free;
        }
        self.velocity += impulse;
        self.shove += impulse;
    }

    // Unit.run projects to the tile face in both cases. Only a breach
    // carries the attacker forward and consumes the pending turn.
    fn breach(
        &mut self,
        commands: &mut Commands,
        room: &Room,
        cell: IVec2,
        incoming: f32,
        rig: Rig,
    ) -> bool {
        let damage = match rig {
            Rig::Bossraider if self.mode.moving() => 50.,
            Rig::Bossnecr => 110.,
            Rig::Vortex => 20.,
            _ => return false,
        };
        let tile = room.tile(cell.x, cell.y);
        if let Some(index) = tile.door_index()
            && (!self.breach_target() || room.objects[index].lock.kind == 4)
        {
            return false;
        }
        let hit = crate::breakable::WallHit {
            impulse: bevy::prelude::Vec2::ZERO,
            decal: 4,
            cell,
            point: None,
            damage,
            audible: true,
        };
        let Some(damage) = hit.effective_damage(&tile) else {
            return false;
        };
        // Rotor rebounds already play the blade contact.
        if tile.door.is_some() && rig != Rig::Vortex {
            doors::strike(commands, hit);
        } else {
            commands.write_message(hit);
        }
        if damage < tile.hp {
            return false;
        }
        self.velocity.x = incoming * 0.75;
        self.wall = None;
        true
    }

    pub(super) fn rush_impact(
        &mut self,
        commands: &mut Commands,
        rig: Rig,
        body: &Body,
        cell: IVec2,
        incoming: f32,
    ) {
        if !matches!(rig, Rig::Bossraider | Rig::Bossnecr)
            || body.wet
            || body.lifted
            || incoming.abs() <= 10. * SPEED
            || self.velocity.x != 0.
        {
            return;
        }
        self.breach(commands, body.room, cell, incoming, rig);
    }

    pub(super) fn rotor_impact(
        &mut self,
        commands: &mut Commands,
        room: &Room,
        obstacle: Option<IVec2>,
        incoming: f32,
    ) -> bool {
        if incoming == 0. || self.velocity.x != 0. {
            return false;
        }
        if obstacle.is_some_and(|cell| self.breach(commands, room, cell, incoming, Rig::Vortex)) {
            return false;
        }
        self.velocity.x = -incoming * 0.8;
        true
    }
}

#[test]
fn knockback_releases_a_bite_on_either_axis_without_resetting_a_dive() {
    use flight::Phase::*;
    for (phase, impulse, next) in [
        (Clinging, Vec2::ZERO, Clinging),
        (Clinging, Vec2::NEG_X, Free),
        (Clinging, Vec2::Y, Free),
        (Dive, Vec2::X, Dive),
    ] {
        let mut flight = flight::Flight::new(1., false);
        flight.phase = phase;
        let mut brain = Brain {
            flight: Some(flight),
            ..default()
        };
        brain.take_box_velocity(Vec2::ONE);
        brain.direct_hit(0., impulse);
        assert!(brain.flight.unwrap().phase == next);
        assert_eq!(brain.velocity, Vec2::ONE + impulse);
    }
}

#[test]
fn simultaneous_hits_add_momentum_but_roll_shock_per_wound() {
    let mut brain = Brain {
        last_hp: 100.,
        ..default()
    };
    // Each pellet is below the five-frame threshold even at maximum roll.
    for _ in 0..8 {
        brain.direct_hit(0.03, Vec2::X);
    }
    brain.direct_hit(0., Vec2::Y);
    assert_eq!(brain.velocity(), vec2(8., 1.));
    assert_eq!(brain.shock, 0);
    brain.direct_hit(0.3, Vec2::ZERO);
    let strong = brain.shock;
    assert!(strong >= 7);
    brain.direct_hit(0.01, Vec2::NEG_X);
    brain.exclude_periodic_loss(10.);
    assert_eq!(brain.shock, strong);
    assert_eq!(brain.last_hp, 90.);
    assert_eq!(brain.velocity(), vec2(7., 1.));
}

#[derive(Component, Default)]
pub(super) struct Rotor {
    coast: u8,
}

impl Rotor {
    // One targeting interval of follow-through after a successful cut.
    pub(super) fn cut(&mut self, velocity: &mut Vec2, facing: f32, speed: f32) {
        self.coast = 10;
        let axis = velocity.try_normalize().unwrap_or(Vec2::X * facing);
        *velocity = (axis + Vec2::Y).try_normalize().unwrap_or(Vec2::X * facing) * speed;
    }

    pub(super) fn steer(
        &mut self,
        slot: usize,
        center: Vec2,
        width: f32,
        others: &[(usize, Vec2, f32)],
        thrust: f32,
        velocity: &mut Vec2,
    ) -> bool {
        let departing = self.coast > 0;
        self.coast = self.coast.saturating_sub(1);
        let mut force = Vec2::ZERO;
        for &(other, at, w) in others {
            if other == slot {
                continue;
            }
            let delta = center - at;
            let space = width + w;
            if delta.length_squared() >= space * space {
                continue;
            }
            let outward =
                delta
                    .try_normalize()
                    .unwrap_or(if slot < other { Vec2::Y } else { Vec2::NEG_Y });
            force += outward * (1. - delta.length() / space);
        }
        *velocity += force.clamp_length_max(1.) * thrust;
        departing
    }
}

#[test]
fn rotor_cuts_only_lateral_breakables_and_leaves_turns_to_control() {
    use crate::breakable::{WallHit, apply_hit};
    let mut room = super::tests::arena();
    let cell = ivec2(3, 1);
    let tile = &mut room.tiles[11];
    tile.solid = true;
    tile.hp = 40.;
    tile.threshold = 20.;
    let mut world = World::new();
    world.init_resource::<Messages<WallHit>>();
    for (blocked, speed) in [(true, -8.), (false, 7.5)] {
        let mut brain = Brain {
            facing: 1.,
            wall: Some(WallSide::Right),
            decision: 17,
            ..default()
        };
        assert_eq!(
            brain.rotor_impact(&mut world.commands(), &room, Some(cell), 10.),
            blocked
        );
        assert_eq!(
            (brain.velocity.x, brain.decision, brain.facing),
            (speed, 17, 1.)
        );
        if blocked {
            assert!(!brain.rotor_impact(&mut world.commands(), &room, None, 10.));
            brain.velocity.x = 0.;
            assert!(!brain.rotor_impact(&mut world.commands(), &room, None, 0.));
            assert!(brain.rotor_impact(&mut world.commands(), &room, None, 10.));
        }
        brain.flight_turn();
        assert_eq!(brain.facing, if blocked { -1. } else { 1. });
        world.flush();
        let hit = world
            .resource_mut::<Messages<WallHit>>()
            .drain()
            .next()
            .unwrap();
        assert_eq!(apply_hit(&mut room, &hit), !blocked);
    }
}

/// Exchange the normal component in the player's moving frame. An object
/// that isn't coming toward the player remains freely traversable.
pub(crate) fn box_impact(
    mass: f32,
    velocity: &mut Vec2,
    unit_mass: f32,
    knocked: f32,
    unit_velocity: &mut Vec2,
    normal: Vec2,
) -> Option<f32> {
    let incoming = velocity.dot(normal);
    // Box.attDrop gets its energy from the prop. Moving with it softens
    // contact, but a jump through a settling box cannot launch it back.
    let closing = incoming - unit_velocity.dot(normal).max(0.);
    // Ignore solver drift on a nominally resting box.
    if incoming <= avian2d::prelude::SleepThreshold::default().linear || closing <= 0. {
        return None;
    }
    let approach = normal * closing;
    let mut relative = approach;
    let mut impulse = Vec2::ZERO;
    let damage = box_contact(
        mass,
        (closing / SPEED).powi(2),
        &mut relative,
        Some((unit_mass, &mut impulse, knocked)),
    );
    *velocity += relative - approach;
    *unit_velocity += impulse;
    Some(damage)
}

#[test]
fn box_impact_respects_mass_approach_and_tangential_speed() {
    let hit = |mass: f32, speed: f32, pace: f32| {
        let mut prop = vec2(speed * SPEED, 2.);
        let mut player = vec2(pace * SPEED, -1.);
        let raw = box_impact(
            mass,
            &mut prop,
            crate::motor::Player::MASS,
            1.,
            &mut player,
            Vec2::X,
        );
        assert_eq!((prop.y, player.y), (2., -1.));
        (raw, player.x)
    };
    assert_eq!(hit(1., 0., -10.).0, None);
    assert_eq!(hit(1., 4., 5.).0, None);
    let (damage, after) = hit(1., 1., -12.);
    assert_eq!(damage, Some(0.));
    assert!((after + 12. * SPEED - hit(1., 1., 0.).1).abs() < 1e-5);
    let (soft, shove) = hit(1., 8., 4.);
    assert_eq!(soft, Some(0.));
    assert!(shove > 4. * SPEED);
    let (hard, heavy) = hit(1., 8., 0.);
    assert!(hard.unwrap() > 0.);
    assert!(heavy > hit(0.2, 8., 0.).1);
}

pub(crate) const BOX_DAMAGE_SPEED2: f32 = 50.;

pub(crate) fn box_damage(mass: f32, speed2: f32) -> f32 {
    // Slower hits may push a player without spending contact immunity.
    mass * (speed2 - BOX_DAMAGE_SPEED2).max(0.) * 0.3
}

// Box.attDrop takes one speed sample for the whole overlap pass. Each
// unit exchanges momentum with the box as left by the previous contact.
pub(crate) fn box_contact(
    mass: f32,
    speed2: f32,
    velocity: &mut Vec2,
    movable: Option<(f32, &mut Vec2, f32)>,
) -> f32 {
    if let Some((unit_mass, unit_velocity, knocked)) = movable {
        let shared = (*velocity * mass + *unit_velocity * unit_mass) / (mass + unit_mass);
        *unit_velocity = shared + (shared - *unit_velocity) * knocked;
        *velocity = shared + (shared - *velocity) * 0.25;
    } else {
        *velocity *= 0.5;
    }
    box_damage(mass, speed2)
}

pub(crate) struct WallContact {
    pub(crate) player_throw: Option<PlayerId>,
    pub(super) face: Vec2,
    pub(crate) amount: f32,
}

impl WallContact {
    pub(crate) fn try_stun(&self, brain: &mut Brain, hp: Health, max_hp: f32) {
        if hp.alive() && fastrand::f32() < self.amount / max_hp {
            brain.stun(45);
        }
    }

    pub(crate) fn sound(&self, stats: &Stats) -> Option<&'static str> {
        // A sideways vortex already played the blade strike on contact.
        (stats.rig != Rig::Vortex || self.face.x == 0.).then(|| stats.body_impact())
    }

    pub(super) fn new(velocity: Vec2, axis: Vec2, damwall: f32) -> Option<Self> {
        let normal = velocity.dot(axis);
        Some(Self {
            player_throw: None,
            face: axis * normal.signum(),
            amount: crate::motor::thrown_unit_damage(velocity, normal, damwall)?,
        })
    }
}

pub(crate) struct ImpactTarget<'a> {
    pub entity: Entity,
    pub prop: usize,
    pub center: Vec2,
    pub health: &'a mut Health,
    pub brain: &'a mut Brain,
    pub object: &'a crate::room::Object,
    pub species: &'a Species,
    pub weapons: (&'a PipData, &'a Catalog),
}

impl Stats {
    /// Exchange momentum with the box in contact order. A sleeping victim
    /// may have no brain yet, and a fallen body is free even if it was fixed.
    /// Return the new velocity without mutating a cached unit during sampling.
    pub(crate) fn collide_box(
        &self,
        brain: Option<&Brain>,
        alive: bool,
        mass: f32,
        speed2: f32,
        velocity: &mut Vec2,
    ) -> (f32, Vec2) {
        let fixed = alive && (self.fixed || brain.is_some_and(|b| b.anchor.is_some()));
        let mut after = brain.map_or(Vec2::ZERO, Brain::velocity);
        let movable = (!fixed).then_some((self.mass / 50., &mut after, self.knocked));
        (box_contact(mass, speed2, velocity, movable), after)
    }

    fn body_impact(&self) -> &'static str {
        if self.slime { "hit_slime" } else { "hit_flesh" }
    }
}

impl ImpactTarget<'_> {
    const CONTACT_IMMUNITY: u8 = 20;

    // Witnesses see a physical attack only if it took health, even when
    // the first impact killed the victim before it could warn its allies.
    fn report_impact(&self, commands: &mut Commands, owner: PlayerId) {
        if let Some(hit) = Provocation::new(
            self.prop,
            self.object,
            self.center,
            Some((Offender::Player(owner), Group::Player)),
        ) {
            commands.trigger(hit);
        }
    }

    fn thrown_impact(
        &mut self,
        commands: &mut Commands,
        now: f64,
        raw: f32,
        player_throw: Option<PlayerId>,
    ) {
        let injured = self.damage(commands, now, raw, 2, player_throw);
        if injured && let Some(owner) = player_throw {
            if self.health.alive() {
                self.brain.provoke_player(owner);
            }
            self.report_impact(commands, owner);
        }
    }

    // UnitTrap.undodge is 1. The caller has checked contact immunity,
    // faction, and overlap. Only one victim may close a set of jaws.
    pub(crate) fn caught(
        mut self,
        commands: &mut Commands,
        now: f64,
        jaws: &mut crate::play::hazards::Jaws,
    ) {
        let raw = self.brain.snap_jaws(jaws, &self.species.stats);
        self.damage(commands, now, raw, jaws.kind, None);
        let feet = self.center - Vec2::Y * self.object.size[1] * 0.5;
        // damage already emitted the target's blood or metal burst.
        contact_feedback(
            commands,
            (feet, self.center, jaws.center),
            DirectHit::new(raw, jaws.kind),
            None,
            false,
        );
    }

    pub(crate) fn stomp(mut self, commands: &mut Commands, now: f64, raw: f32, owner: PlayerId) {
        // Crossing the top is an edge event, independent of box and spike cooldowns.
        self.brain.provoke_player(owner);
        if self.damage(commands, now, raw, 2, Some(owner)) {
            self.report_impact(commands, owner);
        }
        commands.write_message(SpatialCue(
            Cue(self.species.stats.body_impact().into(), 1.),
            self.center,
        ));
    }

    pub(crate) fn hit_box(
        mut self,
        commands: &mut Commands,
        now: f64,
        (mass, speed2, player_throw): (f32, f32, Option<PlayerId>),
        velocity: &mut Vec2,
    ) {
        self.brain.contact_immunity = Self::CONTACT_IMMUNITY;
        let (raw, after) = self.species.stats.collide_box(
            Some(self.brain),
            self.health.alive(),
            mass,
            speed2,
            velocity,
        );
        self.brain.take_box_velocity(after);
        self.thrown_impact(commands, now, raw, player_throw);
    }

    pub(super) fn hit_wall(
        mut self,
        commands: &mut Commands,
        now: f64,
        wall: WallContact,
        size: Vec2,
    ) {
        self.thrown_impact(commands, now, wall.amount, wall.player_throw);
        wall.try_stun(self.brain, *self.health, self.object.full_health());
        let half = size * 0.5;
        #[cfg(feature = "client")]
        commands.write_message(view::StatusParticle {
            source: self.entity,
            position: self.center + wall.face * half,
            name: "bum",
        });
        if let Some(sample) = wall.sound(&self.species.stats) {
            commands.write_message(SpatialCue(
                Cue(sample.into(), 1.),
                self.center - Vec2::Y * half.y,
            ));
        }
    }

    // Report actual health loss, including a fatal hit that allies can see.
    pub(super) fn damage(
        &mut self,
        commands: &mut Commands,
        now: f64,
        raw: f32,
        kind: u8,
        owner: Option<PlayerId>,
    ) -> bool {
        if !self.health.alive() {
            // Remains accumulate damage through the same postmortem path
            // as attacks, without repeating the original kill or its loot.
            crate::play::Periodic::Discharge.damage(commands, self.entity, self.center, raw, kind);
            return false;
        }
        let Some(hit) = self.brain.impact_defense(&self.species.stats, raw, kind) else {
            return false;
        };
        // A blocked contact still affects the target's display timer. Box,
        // wall and spike impacts have no attacking unit to roll a sneak hit.
        let amount = hit.amount;
        commands.write_message(hit.number(self.entity, self.center, now));
        if hit.defense.broken && self.health.0 > amount {
            commands.write_message(CombatNumber::status(
                self.entity,
                "gui/abr",
                self.center,
                now,
            ));
        }
        if amount == 0. {
            return false;
        }
        self.brain.reward_owner = owner.unwrap_or_default();
        if self
            .brain
            .defer_collapse(commands, *self.health, amount, self.center)
        {
            return false;
        }
        let obj = self.object;
        let size = Vec2::from(obj.size);
        let (death, injured) = hit.apply_impact((obj, self.species), self.health, self.brain);
        #[cfg(feature = "client")]
        commands.write_message(hit.burst(
            (self.entity, self.center, size),
            (self.center, Vec2::ZERO),
            death,
        ));
        if let Some(death) = death {
            let feet = self.center - Vec2::Y * size.y * 0.5;
            for sound in death.cause.sounds(Some(self.species), false) {
                commands.write_message(SpatialCue(Cue(sound.into(), 1.), feet));
            }
            if !death.finish(
                commands,
                self.entity,
                (self.center, feet),
                (obj, self.species),
                self.brain,
                self.weapons,
            ) {
                defeat(
                    commands,
                    self.prop,
                    obj,
                    self.brain.reward_owner,
                    Some(feet),
                );
            }
        }
        injured
    }
}

// A fall or thrown box can finish a trial even when the victim has no
// death script of its own.
pub(super) fn defeat(
    commands: &mut Commands,
    prop: usize,
    obj: &crate::room::Object,
    owner: PlayerId,
    center: Option<Vec2>,
) {
    let trigger = crate::play::Trigger::award_defeat(commands, prop, obj, owner, center, None);
    commands.write_message(trigger);
}

#[test]
fn rotor_splits_overlap_and_coasts_after_a_cut() {
    let mut rotor = Rotor::default();
    let mut v = Vec2::ZERO;
    let nearby = [(0, Vec2::ZERO, 1.), (1, Vec2::ZERO, 1.)];
    assert!(!rotor.steer(0, Vec2::ZERO, 1., &nearby, 1., &mut v));
    let mut other = Vec2::ZERO;
    rotor.steer(1, Vec2::ZERO, 1., &nearby, 1., &mut other);
    assert!(v.y > 0. && v == -other);
    rotor.cut(&mut v, 1., 3.);
    for _ in 0..10 {
        assert!(rotor.steer(0, Vec2::ZERO, 1., &[], 1., &mut v));
    }
    assert!(!rotor.steer(0, Vec2::ZERO, 1., &[], 1., &mut v));
}
