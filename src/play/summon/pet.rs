//! One active follower per player. The pet entity only exists while alive.
//! A room can suspend the entity without dismissing the companion.
use super::orders::{Button, Order, Orders};
use super::*;
mod follow;
mod roster;
use follow::Station;
pub(crate) use roster::{Kind, Roster};

#[derive(Clone, Copy, Default)]
enum Rush {
    #[default]
    Idle,
    Dash {
        thrust: Vec2,
        left: f32,
    },
    Recover {
        thrust: Vec2,
        left: f32,
    },
}

impl Rush {
    const DURATION: f32 = 15.;

    fn attacking(self) -> bool {
        matches!(self, Self::Dash { .. })
    }

    fn advance(&mut self, step: f32, hit: bool) {
        match self {
            Self::Idle => {}
            Self::Dash { thrust, .. } if hit => {
                *self = Self::Recover {
                    thrust: *thrust * 0.5,
                    left: Self::DURATION,
                };
            }
            Self::Dash { left, .. } | Self::Recover { left, .. } => {
                *left -= step;
                if *left <= 0. {
                    *self = Self::Idle;
                }
            }
        }
    }
}

#[derive(Component, Clone)]
#[cfg_attr(feature = "client", require(Transient))]
pub(crate) struct Pet {
    pub(in crate::play) room: Option<crate::room::RoomKey>,
    pub(super) kind: Kind,
    velocity: Vec2,
    order: Order,
    station: Option<Station>,
    button: Button,
    scan: f32,
    rush: Rush,
    contact_immunity: f32,
    pub(super) age: f32,
    pub(super) previous_center: Vec2,
    pub(super) previous_rotation: f32,
    pub(super) rotation: f32,
    pub(super) facing: i8,
    pub(super) fighting: bool,
    pub(super) takeoff: Option<f32>,
    pub(super) weapon: attack::Weapon,
}

impl Pet {
    pub(super) fn spinning(&self) -> bool {
        self.fighting || !matches!(self.rush, Rush::Idle)
    }

    fn speed(&self) -> f32 {
        let walk = if self.kind == Kind::Moon { 7. } else { 5. };
        if self.fighting || self.order.destination().is_some() {
            walk * 2.
        } else {
            walk
        }
    }

    /// UnitPet.forces brakes overspeed before applying thrust. During a
    /// charge runSpeed is added on each frame, not a cap on displacement.
    fn steer(&mut self, delta: Vec2, phase: bool, wet: bool, step: f32) -> Vec2 {
        let mut drag: f32 = if self.velocity.length_squared() > self.speed().powi(2) {
            0.8
        } else {
            1.
        };
        if wet {
            drag *= 0.9;
        }
        let distance = delta.length();
        let approach = if self.fighting {
            self.kind.range() * 0.9
        } else {
            100. / TILE
        };
        let mut force = match &mut self.rush {
            Rush::Dash { thrust, .. } => *thrust,
            Rush::Recover { thrust, .. } => {
                *thrust *= 0.95_f32.powf(step);
                drag *= 0.9;
                *thrust
            }
            Rush::Idle if phase || distance >= approach => {
                (delta * (1.5 * TILE / 200.)).clamp_length_max(3.)
            }
            Rush::Idle if self.fighting && distance < 100. / TILE => {
                vec2(-delta.x, -delta.y * 0.5 + 3. / TILE).normalize_or_zero() * 1.5
            }
            Rush::Idle => {
                drag *= if self.fighting { 0.85 } else { 0.95 };
                Vec2::ZERO
            }
        };
        if wet && !phase && self.kind != Kind::Moon {
            force.y += 0.5;
        }
        // Integrate the recurrence v' = drag*v + force in fractional
        // reference frames, keeping the thrust independent of fixed Hz.
        if drag == 1. {
            self.velocity += force * step;
        } else {
            let retention = drag.powf(step);
            self.velocity = self.velocity * retention + force * ((1. - retention) / (1. - drag));
        }
        self.velocity * (step / TILE)
    }

    pub(super) fn hurt(
        &mut self,
        commands: &mut Commands,
        (target, center): (Entity, Vec2),
        (room, body): (&Room, &Shield),
        stats: &mut Vitals,
        mut hit: DirectHit,
        impulse: Vec2,
    ) {
        // Unit.damage halves D_SPARK in the air, including projectile hits.
        if hit.kind == 9
            && self.takeoff.is_some()
            && !room.wet(body.center - Vec2::Y * body.half.y * 0.5)
        {
            hit.raw *= 0.5;
        }
        let amount = stats.hurt_pet(self.kind, hit);
        // Unit.otbros still applies to hits absorbed by armor. Companion
        // mass is six and velocity is in pixels per reference frame.
        if hit.raw > 0. && self.kind != Kind::Moon && impulse != Vec2::ZERO {
            self.velocity += impulse * ((0.8 + fastrand::f32() * 0.4) / 6.);
        }
        if amount > 0.5 && CombatNumber::show_damage(hit.kind, amount) {
            let kind = NumberKind::Creature {
                target,
                critical: hit.critical.is_some(),
                sneak: false,
            };
            commands.queue(move |world: &mut World| {
                world.write_message(CombatNumber {
                    kind,
                    center,
                    amount,
                    time: world.resource::<Time<Fixed>>().elapsed_secs_f64(),
                });
            });
        }
    }

    fn new(kind: Kind, room: Option<crate::room::RoomKey>, center: Vec2) -> Self {
        let rotation = -30_f32.to_radians();
        Self {
            kind,
            room,
            velocity: Vec2::ZERO,
            order: default(),
            station: None,
            button: default(),
            scan: 0.,
            rush: Rush::Idle,
            contact_immunity: 0.,
            age: 0.,
            previous_center: center,
            previous_rotation: rotation,
            rotation,
            facing: 1,
            fighting: false,
            takeoff: Some(0.),
            weapon: default(),
        }
    }
}

// Contact immunity belongs to the follower, independent of player immunity.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Companion<'w, 's> {
    bodies: Query<'w, 's, (Entity, &'static mut Pet, &'static Shield)>,
    commands: Commands<'w, 's>,
}

impl Companion<'_, '_> {
    pub(crate) fn owner(&self, entity: Entity) -> Option<PlayerId> {
        self.bodies.get(entity).ok().map(|(_, _, body)| body.owner)
    }

    pub(crate) fn aim(&self, room: &Room, (id, stats): (PlayerId, &Vitals)) -> Option<Vec2> {
        let (_, pet, body) = self.bodies.iter().find(|(_, _, body)| body.owner == id)?;
        body.active(room, (id, stats), Some(pet))
            .then_some(body.center + Vec2::X * (f32::from(pet.facing) * body.half.x * 0.5))
    }

    pub(crate) fn target(
        &self,
        room: &Room,
        (id, stats): (PlayerId, &Vitals),
    ) -> Option<(Entity, Vec2, Vec2)> {
        let (entity, pet, body) = self.bodies.iter().find(|(_, _, body)| body.owner == id)?;
        body.active(room, (id, stats), Some(pet))
            .then_some((entity, body.center, body.half))
    }

    fn on_touch(
        &mut self,
        room: &Room,
        (id, stats): (PlayerId, &mut Vitals),
        center: Vec2,
        half: Vec2,
        attack: impl FnOnce(&mut Pet) -> DirectHit,
    ) {
        if let Some((entity, mut pet, body)) =
            self.bodies.iter_mut().find(|(_, _, body)| body.owner == id)
            && body.active(room, (id, stats), Some(&pet))
            && pet.contact_immunity <= 0.
            && (center - body.center).abs().cmple(half + body.half).all()
        {
            let hit = attack(&mut pet);
            pet.hurt(
                &mut self.commands,
                (entity, body.center),
                (room, body),
                stats,
                hit,
                Vec2::ZERO,
            );
        }
    }

    pub(crate) fn contact(
        &mut self,
        room: &Room,
        owner: (PlayerId, &mut Vitals),
        center: Vec2,
        half: Vec2,
        kind: u8,
        raw: impl FnOnce(f32) -> f32,
    ) {
        self.on_touch(room, owner, center, half, |pet| {
            pet.contact_immunity = 20.;
            DirectHit::new(raw(pet.velocity.x * REFERENCE_HZ / TILE), kind)
        });
    }

    pub(crate) fn discharge(
        &mut self,
        room: &Room,
        owner: (PlayerId, &mut Vitals),
        center: Vec2,
        half: Vec2,
        raw: f32,
    ) {
        // Unit.udarBox returns before resetting contact immunity.
        self.on_touch(room, owner, center, half, |_| DirectHit::new(raw, 9));
    }
}

pub(in crate::play) fn call(stats: &mut Vitals, room: &Room, focus: &mut Focus) {
    if stats.pets.selected != Some(Kind::Moon) {
        stats.select_pet(Kind::Moon, room, focus, true);
    } else {
        let amount = stats.pet_stats(Kind::Moon).max_hp;
        stats.heal_pet(Kind::Moon, amount);
    }
}

fn disappear(commands: &mut Commands, entity: Entity, pet: &Pet, body: &Shield) {
    #[cfg(feature = "client")]
    if pet.room.is_some() {
        use crate::creature::view::SummonBurst;
        commands.write_message(match pet.kind {
            Kind::Moon => SummonBurst::Moon(body.center),
            Kind::Phoenix => SummonBurst::Phoenix(body.center),
            Kind::Owl => SummonBurst::Owl(body.center),
        });
    }
    #[cfg(not(feature = "client"))]
    let _ = (pet, body);
    commands.entity(entity).despawn();
}

pub(super) fn sync(
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    room: Res<Room>,
    mut journey: ResMut<Journey>,
    mut owners: Query<(&PlayerId, &Player, &mut Vitals, &mut Focus)>,
    existing: Query<(Entity, &Pet, &Shield)>,
) {
    for (&owner, actor, mut stats, mut focus) in &mut owners {
        let body = existing.iter().find(|(_, _, body)| body.owner == owner);
        if let Some((_, pet, _)) = body
            && stats.pets.selected == Some(pet.kind)
            && stats.pets.fraction(pet.kind) <= 0.
        {
            stats.downed(pet.kind, &mut focus);
        }
        if stats.health > 0. {
            stats.advance_pets(&room, &mut focus, time.delta_secs() * REFERENCE_HZ);
        }
        let selected = stats.pets.selected;
        // Conversation requirements in NPC.as read currentPet, including when
        // the pet is temporarily unable to follow the player into a room.
        if owner == PlayerId::HOST
            && journey.campaign.read().triggers.contains("pet/phoenix")
                != (selected == Some(Kind::Phoenix))
        {
            if selected == Some(Kind::Phoenix) {
                journey
                    .campaign
                    .write()
                    .triggers
                    .insert("pet/phoenix".into());
            } else {
                journey.campaign.write().triggers.remove("pet/phoenix");
            }
        }
        let live = selected.filter(|&k| stats.pets.active(k) && stats.health > 0.);
        let healed = std::mem::take(&mut stats.pets.healing);
        if let Some((e, pet, shield)) = body {
            if live == Some(pet.kind) {
                if healed > 0. && !room.pet_off {
                    commands.write_message(CombatNumber {
                        kind: NumberKind::Regeneration,
                        center: shield.center,
                        amount: healed,
                        time: time.elapsed_secs_f64(),
                    });
                }
                continue;
            }
            disappear(&mut commands, e, pet, shield);
        }
        let Some(kind) = live else {
            continue;
        };
        let perch = stats.pets.tame_at.take();
        let feet = perch.unwrap_or(actor.feet + Vec2::Y * (20. / TILE));
        let half = Vec2::splat(19. / TILE);
        let center = feet + Vec2::Y * half.y;
        let mut pet = Pet::new(kind, (!room.pet_off).then_some(journey.scene.at), center);
        if perch.is_some() {
            pet.age = 60.;
            pet.takeoff = Some(pet.age);
        }
        pet.station = Some(Station::hover(center, 0.));
        commands.spawn((
            pet,
            Shield {
                owner,
                center,
                half,
                power: None,
            },
        ));
    }
    for (entity, pet, body) in &existing {
        if !owners.iter().any(|(id, ..)| *id == body.owner) {
            disappear(&mut commands, entity, pet, body);
        }
    }
}

pub(super) fn enter(
    room: Res<Room>,
    journey: Res<Journey>,
    mut owners: Query<(&PlayerId, &Player, &mut Focus)>,
    mut pets: Query<(&mut Pet, &mut Shield)>,
) {
    let destination = (!room.pet_off).then_some(journey.scene.at);
    for (mut pet, mut body) in &mut pets {
        let Some((_, owner, mut focus)) = owners.iter_mut().find(|(id, ..)| **id == body.owner)
        else {
            continue;
        };
        if pet.room == destination {
            continue;
        }
        pet.room = destination;
        pet.weapon.enter();
        if room.pet_off {
            focus.notify("info/noPetFollow");
            continue;
        }
        // UnitPlayer.setLocPos keeps the follower at the player's feet
        // through a crawl passage, even when it opens onto a tall room.
        let mut feet = owner.feet + Vec2::Y * (30. / TILE);
        if owner.crouched || !room.clear_for(feet, body.half * 2.) {
            feet = owner.feet;
        }
        body.center = feet + Vec2::Y * body.half.y;
        let weapon = std::mem::take(&mut pet.weapon);
        *pet = Pet::new(pet.kind, destination, body.center);
        pet.weapon = weapon;
    }
}

pub(super) fn advance(
    mut commands: Commands,
    (time, journey, room): (Res<Time<Fixed>>, Res<Journey>, Res<Room>),
    mut flights: ResMut<ranged::Flights>,
    mut owners: Query<(
        &PlayerId,
        &Player,
        &mut Vitals,
        &Surfaces,
        &Focus,
        &Controls,
        &Pointer,
        &vision::Vision,
        Option<&crate::creature::Senses>,
    )>,
    mut pets: Query<(Entity, &mut Pet, &mut Shield)>,
    mut orders: Orders,
) {
    for (entity, pet, body) in &mut pets {
        let Some((&id, actor, mut stats, surfaces, focus, input, pointer, sight, senses)) =
            owners.iter_mut().find(|owner| *owner.0 == body.owner)
        else {
            continue;
        };
        let owner = orders::Owner {
            id,
            actor,
            sight,
            senses,
            pet: entity,
        };
        let pet = pet.into_inner();
        let body = body.into_inner();
        pet.previous_center = body.center;
        pet.previous_rotation = pet.rotation;
        if room.pet_off || stats.health <= 0. {
            continue;
        }
        let step = time.delta_secs() * REFERENCE_HZ;
        pet.contact_immunity = (pet.contact_immunity - step).max(0.);
        pet.age += step;
        if let Some(order) = orders.command(
            &room,
            &mut pet.button,
            &owner,
            (input, pointer, focus.selected),
            body,
            step,
        ) && (order.target().is_some() || pet.age >= 60.)
        {
            pet.order = order;
            pet.scan = if order.destination().is_some() {
                100.
            } else {
                15.
            };
            pet.rush = Rush::Idle;
            pet.fighting = order.target().is_some();
        }
        let kind = pet.kind;
        let damage = stats.pet_stats(kind).damage;
        pet.scan -= step;
        if let Some(at) = pet.order.destination()
            && (pet.scan <= 0. || at.distance_squared(body.center) < (20. / TILE).powi(2))
        {
            // Keep the ordered point for the remainder of the goto timer.
            pet.station = Some(Station::hover(at, pet.scan));
            pet.order = Order::Follow;
            pet.scan = 0.;
        }
        let mut target = orders.target(&room, &owner, body, pet.order);
        if pet.order.target().is_some() && target.is_none() {
            pet.order = Order::Follow;
            pet.scan = 0.;
            if pet.rush.attacking() {
                pet.rush = Rush::Idle;
            }
        }
        // The entrance fade only inhibits autonomous acquisition. Following
        // the player and attacking an explicitly selected unit remain live.
        let battle = journey.in_combat(id);
        if pet.age >= 60.
            && pet.order.destination().is_none()
            && !pet.rush.attacking()
            && (pet.scan <= 0. || battle && !pet.fighting)
        {
            target = orders.scan(&room, &owner, body, target, kind, damage);
            if let Some(found) = target
                && pet.order.target().is_none()
            {
                pet.order = Order::Automatic(found.entity);
            }
            pet.fighting = target.is_some() || battle;
            pet.scan = if pet.fighting { 15. } else { 30. };
        }
        let start = body.center;
        let (goal, perch) = if let Some(target) = target {
            pet.station = None;
            (target.feet() + Vec2::Y * (80. / TILE + body.half.y), false)
        } else if let Some(goal) = pet.order.destination() {
            (goal, false)
        } else {
            pet.follow_goal(&room, actor, body, &surfaces.shelves, step)
        };
        let delta = goal - start;
        let distance = delta.length();
        let wet = room.wet(start + Vec2::Y * body.half.y * 0.5);
        let phase = pet.order.recalling()
            || target.is_none()
                && follow::owner_distance_squared(&room, actor, body) >= (400. / TILE).powi(2);
        if perch && !phase && distance < 20. / TILE {
            pet.takeoff = None;
        } else {
            pet.takeoff.get_or_insert(pet.age);
        }
        if kind != Kind::Moon {
            // A resting bird faces its owner instead of flipping every time
            // its remaining drift carries it past the chosen point.
            let resting = pet.order == Order::Follow && !pet.fighting && distance < 100. / TILE;
            let look = if resting { actor.feet.x } else { goal.x };
            if (look - start.x).abs() > 1. / TILE {
                pet.facing = if look > start.x { 1 } else { -1 };
            }
        }
        let aim = target
            .filter(|t| distance <= kind.range() && orders::sees(&room, body, t.center))
            .map(|t| t.center);
        if kind == Kind::Moon {
            if matches!(pet.rush, Rush::Idle)
                && let Some(point) = aim
            {
                pet.rush = Rush::Dash {
                    thrust: (point - start).normalize_or_zero() * pet.speed(),
                    left: Rush::DURATION,
                };
            }
            pet.rotation -= step * if pet.spinning() { 30_f32 } else { 3_f32 }.to_radians();
        } else {
            pet.weapon.step(
                (&mut commands, &mut flights, (id, entity)),
                kind,
                start,
                aim.filter(|_| !wet),
                damage,
                step,
            );
        }
        if pet.takeoff.is_none() {
            pet.velocity = Vec2::ZERO;
            body.center = goal;
            continue;
        }
        let offset = pet.steer(delta, phase, wet, step);
        let mut next = start + offset;
        if !phase {
            let size = body.half * 2.;
            let mut feet = start - Vec2::Y * body.half.y;
            if room.clear_for(feet, size) {
                feet.x = room.horizontal_for(feet, size, offset.x);
                next = vec2(
                    feet.x,
                    room.vertical_for(feet, size, offset.y, true).y + body.half.y,
                );
                if (next.x - start.x - offset.x).abs() > 1e-5 {
                    pet.velocity.x *= -0.2;
                }
                if (next.y - start.y - offset.y).abs() > 1e-5 {
                    pet.velocity.y *= -0.2;
                }
            }
        }
        body.center = room.resident_center(next, body.half * 2.);
        if pet.rush.attacking()
            && let Some(target) = target
            && let Some((victim, contact, impulse)) =
                orders.ram(&room, target, body, start, &mut pet.velocity)
        {
            // The collision flash is independent of the victim's material
            // response. The latter is emitted by the normal damage path.
            crate::creature::contact_feedback(
                &mut commands,
                (target.feet(), target.center, contact),
                crate::play::health::DirectHit::new(damage, 1),
                None,
                false,
            );
            let mut hit = HitEffects::plain();
            hit.companion = Some(entity);
            hit.owner = id;
            support_impact(
                &mut commands,
                victim,
                contact,
                impulse.normalize_or_zero(),
                (damage, 1),
                impulse.length(),
                hit,
            );
            stats.hurt_pet(kind, DirectHit::new(damage * 0.02, 100));
            pet.rush.advance(step, true);
        } else {
            pet.rush.advance(step, false);
        }
    }
}

#[cfg(test)]
#[test]
fn companion_armor_blocks_damage_but_not_impulse() {
    let mut world = World::new();
    world.init_resource::<Time<Fixed>>();
    world.init_resource::<Messages<CombatNumber>>();
    let room = Room::test_grid(5, 5);
    let mut stats = Vitals::new(default());
    stats.pets.selected = Some(Kind::Owl);
    let shield = Shield {
        owner: PlayerId::HOST,
        center: Vec2::splat(2.),
        half: Vec2::splat(19. / TILE),
        power: None,
    };
    let mut pet = Pet::new(Kind::Owl, Some([0, 0, 0]), shield.center);
    let id = world.spawn_empty().id();
    pet.hurt(
        &mut world.commands(),
        (id, shield.center),
        (&room, &shield),
        &mut stats,
        DirectHit::new(4., 1),
        Vec2::X * 6.,
    );
    world.flush();
    assert_eq!(stats.pets.fraction(Kind::Owl), 1.);
    assert!(world.resource::<Messages<CombatNumber>>().is_empty());
    assert!((0.8..=1.2).contains(&pet.velocity.x));
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled creature tables"]
fn moon_acquires_on_battle_and_reaches_the_far_side_of_its_attack_range() {
    for hz in [30, 128] {
        let (mut world, _, enemy, _) = strike::mortal_target();
        world.init_resource::<Messages<crate::creature::HitFx>>();
        let mut room = world.resource_mut::<Room>();
        room.columns = 24;
        room.rows = 10;
        room.tiles = vec![default(); 240];
        room.pet_off = false;
        let obj = &mut room.objects[0];
        obj.enabled = true;
        obj.actor = None;
        let center = vec2(2., 3.);
        world.get_mut::<Position>(enemy).unwrap().0 = center + Vec2::X * (380. / TILE);
        let mut moon = Pet::new(Kind::Moon, Some([0, 0, 0]), center);
        moon.age = 60.;
        moon.scan = 30.;
        let blade = world
            .spawn((
                moon,
                Shield {
                    owner: PlayerId::HOST,
                    center,
                    half: Vec2::splat(19. / TILE),
                    power: None,
                },
            ))
            .id();
        world
            .resource_mut::<Journey>()
            .spotted(PlayerId::HOST, None);
        world.init_resource::<StoryState>();
        world
            .resource_mut::<Time<Fixed>>()
            .advance_by(std::time::Duration::from_secs_f32(1. / hz as f32));
        let mut step = Schedule::default();
        step.add_systems(advance);
        for _ in 0..hz / 2 {
            step.run(&mut world);
        }
        let hits = world.resource::<Messages<strike::Blow>>();
        assert_eq!(hits.len(), 1);
        let hit = hits.iter_current_update_messages().next().unwrap();
        assert_eq!(hit.effects.companion, Some(blade));
        assert!(!hit.effects.credits_player());
        let flashes = world.resource::<Messages<crate::creature::HitFx>>();
        assert_eq!(flashes.len(), 1);
        assert!(matches!(flashes.iter_current_update_messages().next(),
            Some(crate::creature::HitFx::Contact { contact: Some(_), scale, .. })
                if *scale == crate::creature::HitFx::contact_scale(hit.damage)));
        let mut brain = world.get_mut::<crate::creature::Brain>(enemy).unwrap();
        assert!(!brain.accepts_box());
        assert!(!brain.try_ram());
        assert!(matches!(
            world.get::<Pet>(blade).unwrap().rush,
            Rush::Recover { .. }
        ));
    }
}
