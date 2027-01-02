//! Enemy telekinesis uses the same movable entities as the player.
//! The holder owns a single grip. Removing the source also releases it.
use super::*;
use crate::play::{Journey, TeleGuard};

#[derive(Component, Clone)]
pub(crate) struct EnemyLift {
    source: Entity,
    pub(crate) faction: i32,
    spell: Spell,
}

// A ghoul pulls its target repeatedly but never gets a throwable Grip.
#[derive(Clone)]
enum Spell {
    Pull,
    Throw(Caster),
}

#[cfg(feature = "client")]
impl EnemyLift {
    pub(crate) fn color(&self) -> [f32; 3] {
        match self.spell {
            Spell::Pull => [1., 0., 0.6],
            Spell::Throw(Caster::Moon) => [1., 0., 0.],
            Spell::Throw(Caster::Alicorn(Aspect::Veil)) => [0.2, 0.4, 1.],
            Spell::Throw(Caster::Alicorn(Aspect::Blink)) => [187. / 255., 0.2, 1.],
            Spell::Throw(Caster::Alicorn(Aspect::Psy)) => [0., 1., 1. / 3.],
        }
    }
}

#[derive(Component)]
pub(crate) struct Thrown {
    room: crate::room::RoomKey,
    remaining: f32,
    force: f32,
}

impl Thrown {
    /// A repulsion wave sets t_throw without assigning wall damage.
    pub(crate) fn repelled(room: crate::room::RoomKey) -> Self {
        Self {
            room,
            remaining: 30.,
            force: 0.,
        }
    }

    pub(crate) fn active_in(&self, room: crate::room::RoomKey) -> bool {
        self.room == room && self.remaining > 0.
    }
}

/// Sampled once per physics step, in player order. A melee sweep may
/// hit several shields, independently of the creature's current target.
pub(super) struct Held {
    pub body: Entity,
    pub owner: usize,
    pub recoil: f32,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Targets<'w, 's> {
    pub(super) guard: TeleGuard<'w, 's>,
    held: Query<'w, 's, &'static EnemyLift>,
    // Include players' current grips before any other caster can claim them.
    pub(super) carried: Local<'s, Vec<Held>>,
    pub(super) pending: Local<'s, Vec<Entity>>,
}

impl Targets<'_, '_> {
    pub(super) fn holder(&self, id: Entity) -> Option<usize> {
        self.carried
            .iter()
            .find(|held| held.body == id)
            .map(|held| held.owner)
    }
}

pub(super) struct Battle<'a, 'w, 's> {
    pub(super) source: Entity,
    pub(super) index: usize,
    pub(super) player: &'a mut Player,
    pub(super) avatar: Entity,
    pub(super) pet: Option<Vec2>,
    pub(super) vitals: &'a Vitals,
    pub(super) journey: &'a mut Journey,
    pub(super) commands: &'a mut Commands<'w, 's>,
    pub(super) targets: &'a mut Targets<'w, 's>,
    pub(super) faction: i32,
    pub(super) control_locked: bool,
}

impl Battle<'_, '_, '_> {
    fn lift(&mut self, entity: Entity, spell: Spell) {
        self.targets.pending.push(entity);
        self.commands.entity(entity).insert(EnemyLift {
            source: self.source,
            faction: self.faction,
            spell,
        });
    }

    // UnitZombie.superSila2 sets levit to 2 every frame. A successful
    // self-lift suspends the pull only while the player maintains it.
    pub(super) fn pull_player(&mut self, target: Entity, anchor: Vec2) {
        if target != self.avatar {
            // Other creatures use the same pull acceleration, but have no
            // player channel or input state. Recheck the entity after AI.
            self.commands.queue(move |world: &mut World| {
                let Some(position) = world.get::<Position>(target).copied() else {
                    return;
                };
                if !world.get::<Health>(target).is_some_and(Health::alive) {
                    return;
                }
                if let Some(mut brain) = world.get_mut::<Brain>(target) {
                    pull_velocity(&mut brain.velocity, anchor - position.0);
                }
            });
            return;
        }
        if self.targets.pending.contains(&target) {
            return;
        }
        let held = self.targets.held.get(target).ok();
        if held.is_some_and(|lift| lift.source != self.source) {
            return;
        }
        if self.control_locked || self.player.hovering().is_some() || self.player.resisting_lift() {
            if held.is_some() {
                self.commands.entity(target).try_remove::<EnemyLift>();
            }
            return;
        }
        if held.is_none() {
            self.lift(target, Spell::Pull);
        }
        self.player.ladder = 0;
        self.player.support = None;
        pull_velocity(&mut self.player.velocity, anchor - self.player.feet);
    }
}

fn pull_velocity(velocity: &mut Vec2, delta: Vec2) {
    let pull = delta.normalize_or_zero() * (2. * SPEED);
    for axis in 0..2 {
        if velocity[axis] * pull[axis].signum() < 10. * SPEED {
            velocity[axis] += pull[axis];
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Caster {
    Alicorn(Aspect),
    Moon,
}

#[derive(Clone, Copy)]
pub(super) struct Grip {
    target: Target,
    caster: Caster,
}

#[derive(Clone, Copy)]
enum Target {
    Player(Entity, u16),
    Object(Entity),
}

impl Caster {
    fn resistance(self, skill: u16) -> u16 {
        match self {
            Self::Alicorn(Aspect::Veil | Aspect::Psy) => skill / 2,
            _ => skill,
        }
    }

    fn pull(self, delta: Vec2, velocity: &mut Vec2) {
        // The per-axis cap gates the next impulse. It doesn't clip existing momentum.
        let accel = match self {
            Self::Moon => 6.,
            Self::Alicorn(Aspect::Blink) => 5.,
            Self::Alicorn(_) => 4.,
        } * SPEED;
        for i in 0..2 {
            if delta[i].abs() > 15. / TILE && velocity[i] * delta[i].signum() < 4. * accel {
                velocity[i] += accel * delta[i].signum();
            }
        }
    }

    fn impulse(self, x: f32, width: f32, mass: f32, delta: Vec2) -> Vec2 {
        let force = match self {
            Self::Moon if x < 200. / TILE || x > width - 200. / TILE => 60. * 0.6,
            Self::Moon => 60.,
            Self::Alicorn(Aspect::Blink) => 45.,
            Self::Alicorn(_) => 30.,
        };
        // Obj.norma only caps the vector, including for point-blank throws.
        flight::steer(delta, force * SPEED / mass.max(1.).sqrt())
    }

    pub(super) fn acquire(
        self,
        battle: &mut Battle,
        body: &Body,
        sees_player: bool,
    ) -> Option<Grip> {
        let (chance, radius) = match self {
            Self::Moon => (0.5, 1000.),
            Self::Alicorn(_) => (0.25, 600.),
        };
        let targets = &mut *battle.targets;
        let available = |id| {
            targets.holder(id).is_none()
                && !targets.pending.contains(&id)
                && !targets.held.contains(id)
        };
        let target = if !battle.control_locked
            && sees_player
            && available(battle.avatar)
            && fastrand::f32() < chance
        {
            let skill = battle.vitals.bonuses.value("teleEnemy", 60.) as u16;
            let strength = self.resistance(skill);
            if strength <= 1 {
                return None;
            }
            battle.player.ladder = 0;
            battle.player.support = None;
            Target::Player(battle.avatar, strength)
        } else {
            let eye = body.feet + Vec2::Y * body.size.y * 0.5;
            let (entity, ..) = targets
                .guard
                .boxes
                .iter()
                .filter(|(id, prop, pos, ..)| {
                    let item = &body.room.objects[prop.0];
                    item.loose_scenery()
                        && item.mass >= 1.
                        && available(*id)
                        && item.enabled
                        && eye.distance_squared(pos.0) <= (radius / TILE).powi(2)
                        && fastrand::f32() < 0.3
                        && body.room.line_open(eye, pos.0)
                })
                .min_by_key(|(_, prop, ..)| prop.0)?;
            Target::Object(entity)
        };
        let grip = Grip {
            target,
            caster: self,
        };
        battle.lift(grip.entity(), Spell::Throw(self));
        Some(grip)
    }
}

impl Grip {
    pub(super) fn entity(self) -> Entity {
        match self.target {
            Target::Object(id) | Target::Player(id, _) => id,
        }
    }

    pub(super) fn release(grip: Option<Self>, commands: &mut Commands) {
        if let Some(grip) = grip {
            commands.entity(grip.entity()).try_remove::<EnemyLift>();
        }
    }

    pub(super) fn guide(&mut self, battle: &mut Battle, body: &Body, facing: f32) -> bool {
        let (feet, reach, velocity) = match &mut self.target {
            Target::Player(id, left) => {
                if *id != battle.avatar {
                    return false;
                }
                let actor = &mut battle.player;
                if actor.resisting_lift() {
                    *left = left.saturating_sub(1);
                }
                if *left <= 1 || battle.control_locked || !battle.vitals.active() {
                    return false;
                }
                actor.support = None;
                actor.ladder = 0;
                (actor.feet, 150., &mut actor.velocity)
            }
            Target::Object(entity) => {
                if battle.targets.holder(*entity).is_some() {
                    return false;
                }
                let Ok((_, prop, pos, _, speed)) = battle.targets.guard.boxes.get_mut(*entity)
                else {
                    return false;
                };
                let feet = pos.0 - Vec2::Y * body.room.objects[prop.0].size[1] * 0.5;
                (feet, 80., &mut speed.into_inner().0)
            }
        };
        let delta = body.feet + vec2(reach * facing, 40.) / TILE - feet;
        self.caster.pull(delta, velocity);
        true
    }

    pub(super) fn launch(
        self,
        battle: &mut Battle,
        room: &Room,
        target: Vec2,
        facing: f32,
        damage: f32,
    ) {
        Self::release(Some(self), battle.commands);
        let impulse = |x, mass, delta| self.caster.impulse(x, room.columns as f32, mass, delta);
        match self.target {
            Target::Player(entity, _) if entity == battle.avatar && !battle.control_locked => {
                let actor = &mut battle.player;
                actor.velocity +=
                    impulse(actor.feet.x, Player::MASS, vec2(100. * facing, 30.) / TILE);
                actor.support = None;
                actor.ladder = 0;
                battle.commands.entity(entity).insert(Thrown {
                    room: battle.journey.scene.at,
                    force: damage * 0.5,
                    remaining: 30.,
                });
            }
            Target::Object(entity) if battle.targets.holder(entity).is_none() => {
                if let Ok((_, prop, pos, _, mut velocity)) =
                    battle.targets.guard.boxes.get_mut(entity)
                {
                    let mut delta = target - pos.0;
                    delta.y += delta.x.abs() * 0.25;
                    velocity.0 += impulse(pos.x, room.objects[prop.0].mass, delta);
                    let faction = battle.faction;
                    battle
                        .commands
                        .entity(entity)
                        .entry::<crate::play::Falling>()
                        .and_modify(move |mut body| {
                            body.begin_throw(crate::play::Lifter::Resident(faction))
                        });
                }
            }
            _ => (),
        }
    }
}

#[test]
fn hostile_lift_respects_rank_mass_and_only_weakens_boss_throws_at_edges() {
    let ordinary = Caster::Alicorn(Aspect::Psy);
    let blink = Caster::Alicorn(Aspect::Blink);
    assert_eq!(ordinary.resistance(90), 45);
    assert_eq!(blink.resistance(90), 90);
    let far = Vec2::X * 10.;
    for (caster, pull, force) in [
        (ordinary, 4., 30.),
        (blink, 5., 45.),
        (Caster::Moon, 6., 36.),
    ] {
        let mut velocity = Vec2::ZERO;
        for _ in 0..8 {
            caster.pull(far, &mut velocity);
        }
        assert_eq!(velocity, Vec2::X * pull * 4. * SPEED);
        assert_eq!(
            caster.impulse(1., 40., 4., far),
            Vec2::X * (force * SPEED / 2.)
        );
        let near = Vec2::X * (5. / TILE);
        assert_eq!(caster.impulse(1., 40., 1., near), near * REFERENCE_HZ);
    }
    assert_eq!(
        Caster::Moon.impulse(20., 40., 1., far),
        Vec2::X * 60. * SPEED
    );
}

pub(in crate::creature) fn ward_cleanup(
    mut commands: Commands,
    held: Query<(Entity, &EnemyLift, Option<&Vitals>)>,
    controllers: Query<(&Brain, &Health)>,
) {
    for (target, lift, player) in &held {
        if player.is_some_and(|stats| !stats.active())
            || !controllers.get(lift.source).is_ok_and(|(brain, health)| {
                health.alive()
                    && match lift.spell {
                        Spell::Pull => brain
                            .power
                            .as_deref()
                            .is_some_and(|power| power.pulling(target)),
                        Spell::Throw(caster) => match caster {
                            Caster::Moon => brain.moon.as_ref().and_then(|moon| moon.grip),
                            Caster::Alicorn(_) => brain.wings.as_deref().and_then(|w| w.grip()),
                        }
                        .is_some_and(|grip| grip.entity() == target),
                    }
            })
        {
            commands.entity(target).remove::<EnemyLift>();
        }
    }
}

pub(in crate::creature) fn wall_damage(
    mut commands: Commands,
    (room, journey, clock): (Res<Room>, Res<Journey>, Res<Time<Fixed>>),
    story: Res<crate::story::StoryState>,
    (catalog, pip): (Res<Catalog>, Res<PipData>),
    mut players: Query<(
        Entity,
        &PlayerId,
        &mut Thrown,
        &mut Player,
        &mut Vitals,
        &mut Inventory,
        &mut crate::play::Focus,
    )>,
) {
    for (entity, &id, mut flight, mut player, mut stats, mut bag, mut focus) in &mut players {
        if !flight.active_in(journey.scene.at) || !stats.active() {
            commands.entity(entity).remove::<Thrown>();
            continue;
        }
        let Some((_at, scale)) = player.thrown_impact else {
            // The caster launches after player movement. Count only steps
            // in which the player actually moved under the throw.
            if player.exertion.thrown {
                flight.remaining -= clock.delta_secs() * REFERENCE_HZ;
                if flight.remaining <= 0. {
                    commands.entity(entity).remove::<Thrown>();
                }
            }
            continue;
        };
        commands.entity(entity).remove::<Thrown>();
        if room.protects_player() || flight.force <= 0. {
            continue;
        }
        let protection = Protection::equipped(&bag, &catalog, &pip).during(&story, id);
        let raw = scale * flight.force;
        let amount =
            protection.hit_with_impact(&mut player, &mut stats, raw, 2, &mut bag, &mut focus);
        let center = player.center(&room);
        #[cfg(feature = "client")]
        commands.write_message(HitFx::Contact {
            contact: Some(_at),
            body: HitFx::body(&player, &stats, &room),
            scale: 1.,
            wound: WoundFx {
                kind: 2,
                amount,
                boosted: false,
            },
        });
        commands.write_message(CombatNumber {
            center,
            kind: NumberKind::Player(id),
            amount,
            time: clock.elapsed_secs_f64(),
        });
        commands.write_message(SpatialCue(Cue("hit_flesh".into(), 1.), player.feet));
    }
}
