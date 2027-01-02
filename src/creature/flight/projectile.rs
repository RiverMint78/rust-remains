//! Mounted weapons, spit and spells keep their individual motion and
//! effects while sharing the gun projectile's ordered world contacts.
use super::*;
use crate::{
    creature::ballistics::{self, Contact, Obstacles, Shot},
    play::ranged::ballistic_step,
    pulse::{ContactFx, PulseFx, Stream},
};

/// The trajectory and fuse move together. A homing lock and the entity
/// it was following belong exclusively to the world that launched it.
pub(crate) enum CrossingProjectile {
    Round(raider::Projectile),
    Missile(Droplet, Option<Airburst>),
    Sticky(Droplet, Sticky),
}

impl CrossingProjectile {
    pub(in crate::creature) fn send(
        commands: &mut Commands,
        entity: Entity,
        to: crate::room::RoomKey,
    ) {
        commands.queue(move |world: &mut World| {
            let cargo = Self::take(world, entity);
            world
                .resource_mut::<crate::play::Journey>()
                .land
                .queue_projectile(to, cargo);
        });
    }

    fn take(world: &mut World, entity: Entity) -> Self {
        let mut source = world.entity_mut(entity);
        let cargo = if let Some(round) = source.take::<raider::Projectile>() {
            Self::Round(round)
        } else {
            let drop = source.take::<Droplet>().unwrap();
            match source.take::<Sticky>() {
                Some(arc) => Self::Sticky(drop, arc),
                None => Self::Missile(drop, source.take::<Airburst>()),
            }
        };
        source.despawn();
        cargo
    }

    // When the last player leaves, keep flying rounds with the background
    // simulation. Afterglows finish with the old scene.
    #[cfg(feature = "coop")]
    pub(crate) fn drain(world: &mut World) -> Vec<Self> {
        let mut shots =
            world.query_filtered::<Entity, Or<(With<raider::Projectile>, With<Droplet>)>>();
        let ids = shots.iter(world).collect::<Vec<_>>();
        let mut rounds = Vec::with_capacity(ids.len());
        for entity in ids {
            let mut shot = Self::take(world, entity);
            match &mut shot {
                Self::Round(round) => round.retire(world),
                Self::Missile(drop, _) if drop.linger.is_some() => continue,
                Self::Missile(drop, _) | Self::Sticky(drop, _) => drop.travel.retire(world),
            }
            rounds.push(shot);
        }
        rounds
    }

    pub(crate) fn spawn(self, commands: &mut Commands) {
        match self {
            Self::Round(round) => {
                commands.spawn(round);
            }
            Self::Sticky(drop, arc) => {
                commands.spawn((drop, arc));
            }
            Self::Missile(drop, fuse) => {
                let mut missile = commands.spawn(drop);
                if let Some(fuse) = fuse {
                    missile.insert(fuse);
                }
            }
        }
    }
}

impl Secretion {
    fn residue(&self, contact: Contact, material: Option<u8>) -> Option<Residue> {
        if self.radius > 0. || self.punch || contact == Contact::Clear {
            return None;
        }
        // The flare is independent of the projectile. Non-kinetic shots
        // keep playing their original clip for up to four frames on contact.
        if !(1..=6).contains(&self.decal) {
            return Some(Residue::AFTERGLOW);
        }
        if self.frames > 1
            && material.is_some_and(|m| ContactFx::resolve(self.decal, m) == ContactFx::Sparks)
        {
            return Some(Residue {
                left: self.impact_frames(),
                impact: true,
            });
        }
        matches!(
            contact,
            Contact::Player(_) | Contact::Surface(_) | Contact::Body(..) | Contact::Switch(_)
        )
        .then_some(Residue {
            left: 1.,
            impact: false,
        })
    }

    pub(in crate::creature) fn wall_hit(
        &self,
        at: Vec2,
        direction: Vec2,
    ) -> Option<crate::breakable::WallHit> {
        (self.radius == 0. && self.destroy > 0.).then(|| crate::breakable::WallHit {
            impulse: direction * self.knock * (REFERENCE_HZ / TILE),
            decal: self.decal,
            cell: at.floor().as_ivec2(),
            point: Some(at),
            damage: self.destroy,
            audible: self.stream == 0,
        })
    }

    /// Bullet.popadalo emits the resolved flare independently of the beam.
    fn impact(&self, commands: &mut Commands, shot: &Shot, at: Vec2, mat: u8) {
        if self.radius == 0.
            && let Some(effect) = PulseFx::strike(
                shot.effects.decal,
                mat,
                at,
                shot.direction(),
                shot.damage,
                self.flare,
            )
        {
            commands.write_message(effect);
        }
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled weapons and emitter sheets"]
fn enemy_weapons_resolve_default_explicit_and_empty_contact_effects() {
    use crate::pulse::{ImpactArt, PulseData};
    let game = crate::content::test_game();
    let data = &crate::content::CREATURES;
    let pulse: PulseData = game.decode("pulse").unwrap();
    let shots = data
        .entries
        .values()
        .flat_map(|unit| &unit.projectiles)
        .chain(data.turret_shots.values());
    for spec in shots.clone() {
        if let Some(flare) = spec.flare {
            let key = flare.name();
            assert!(
                pulse.particles.contains_key(key) || data.effects.contains_key(key),
                "{} references missing emitter {key}",
                spec.model
            );
        }
        if spec.stretch == ProjectileStretch::Beam {
            assert!(spec.screen && spec.flare.is_some(), "{}", spec.model);
        }
    }
    let plasma = &data.turret_shots[&3];
    let spark = shots.clone().find(|s| s.model == "robospark").unwrap();
    for spec in [plasma, spark] {
        for contact in [Contact::Player(PlayerId::HOST), Contact::Wall(1)] {
            let tail = spec.residue(contact, Some(1)).unwrap();
            assert_eq!(tail.left, 4.);
            assert!(!tail.impact);
        }
        assert!(spec.residue(Contact::Clear, None).is_none());
    }
    let mut world = World::new();
    world.init_resource::<Messages<PulseFx>>();
    for (model, expected) in [
        ("robolaser", Some("laser2")),
        ("robosparkl", Some("sparkl")),
        ("turret5", Some("plasma2")),
        ("pinkbloat", None),
    ] {
        let spec = shots.clone().find(|s| s.model == model).unwrap();
        let shot = ballistics::test_shot(Vec2::ZERO, Vec2::X, 4, None, spec.kind);
        for mat in [0, 1, 10] {
            spec.impact(&mut world.commands(), &shot, shot.to, mat);
            world.flush();
            let mut events = world.resource_mut::<Messages<PulseFx>>();
            let mut fx = events.drain();
            let name = fx.next().map(|event| {
                let PulseFx::Impact {
                    art: ImpactArt::Emitter(Some(flare)),
                    at,
                    ..
                } = event
                else {
                    panic!("unexpected contact for {model}");
                };
                assert_eq!(at, shot.to);
                flare.name()
            });
            assert_eq!(name, expected.filter(|_| mat != 0), "{model} mat={mat}");
            assert!(fx.next().is_none());
        }
    }
}

/// SmartBullet adds a bounded velocity vector toward the target, then
/// Bullet applies the original launch-axis thrust. Both run once per
/// reference frame. Keep the speed cap independent of actual speed so a
/// rocket can brake, stop and eventually reverse after overshooting.
#[derive(Component)]
pub(in crate::creature) struct Homing {
    speed_limit: f32,
    thrust: Vec2,
    rival: Option<(Entity, Vec2)>,
}

impl Homing {
    pub(super) fn new(velocity: Vec2, acceleration: f32, rival: Option<(Entity, Vec2)>) -> Self {
        Self {
            speed_limit: velocity.length(),
            rival,
            thrust: velocity.normalize_or_zero() * (acceleration * SPEED),
        }
    }

    // SmartBullet retains its own target. If the lock is lost, fly
    // toward the last observed point instead of switching to the player.
    fn aim(
        &mut self,
        obstacles: &Obstacles,
        room: &Room,
        drop: &Droplet,
        players: &ballistics::Victims,
    ) -> Option<Vec2> {
        let Some((entity, aim)) = &mut self.rival else {
            let Some(Offender::Player(id)) = drop.travel.rival else {
                return None;
            };
            let (_, actor, _) = players.living().find(|(owner, ..)| *owner == id)?;
            return Some(actor.center(room));
        };
        if let Some(point) = obstacles.aim(room, drop.group, *entity) {
            *aim = point;
        }
        Some(*aim)
    }

    fn integrate(
        &mut self,
        mut from: Vec2,
        velocity: &mut Vec2,
        target: Vec2,
        guidance: f32,
        age: std::ops::Range<f32>,
    ) -> Vec2 {
        for tick in age.start.floor() as u32..age.end.ceil() as u32 {
            let frame = tick as f32;
            if frame >= age.start {
                let correction = steer(target - from, guidance * SPEED);
                if self.speed_limit < 150. * SPEED {
                    self.speed_limit += self.thrust.length();
                }
                *velocity =
                    (*velocity + correction).clamp_length_max(self.speed_limit) + self.thrust;
            }
            let frames = (frame + 1.).min(age.end) - frame.max(age.start);
            from += *velocity * (frames / REFERENCE_HZ);
        }
        from
    }
}

// Droplet velocities are in tiles/s. Each authored acceleration changes
// that velocity by SPEED per source frame, before Bullet.run moves it.
fn unguided_step(
    velocity: &mut Vec2,
    thrust: f32,
    gravity: f32,
    stream: Option<&mut Stream>,
    dt: f32,
) -> Vec2 {
    let frames = dt * REFERENCE_HZ;
    let mut acceleration = Vec2::NEG_Y * (gravity * SPEED);
    if thrust != 0. {
        acceleration += velocity.normalize_or_zero() * (thrust * SPEED);
    }
    if let Some(stream) = stream {
        *velocity += acceleration * frames;
        *velocity = stream.step(*velocity / REFERENCE_HZ, frames) * REFERENCE_HZ;
    } else if acceleration != Vec2::ZERO {
        return ballistic_step(velocity, acceleration, frames) / REFERENCE_HZ;
    }
    *velocity * dt
}

impl Droplet {
    // A crossing transfers the live projectile, leaving only a fading
    // segment in the original room. It never enters the damage sweep.
    #[cfg(feature = "client")]
    fn departing_beam(&self, room: crate::room::RoomKey, edge: Vec2) -> Self {
        Self {
            room,
            position: edge,
            kind: self.kind.clone(),
            damage: 0.,
            splash: 0.,
            stream: None,
            travel: default(),
            linger: Some(Residue::AFTERGLOW),
            ..*self
        }
    }

    fn approach(
        &mut self,
        shot: &mut Shot,
        journey: &mut crate::play::Journey,
        active: &Room,
        spec: &Secretion,
        rules: (&Obstacles, &Vitals),
    ) -> ballistics::Approach {
        let end = shot.to;
        let force = if spec.radius > 0. { 0. } else { spec.destroy };
        let from = self.room;
        let result = shot.approach(
            &mut self.room,
            journey,
            Some(active),
            &mut self.travel,
            force,
            rules,
        );
        self.damage = shot.damage;
        if from != self.room {
            self.source = None;
            self.start += shot.to - end;
        }
        match result {
            ballistics::Approach::Entered(_) => {
                self.previous = shot.from;
                self.position = shot.from;
                self.visible_from = shot.from;
            }
            ballistics::Approach::Flying => {
                self.previous = shot.to;
                self.position = shot.to;
                self.visible_from = shot.to;
            }
            ballistics::Approach::Stopped => {}
        }
        result
    }

    fn step(
        &mut self,
        spec: &Secretion,
        dt: f32,
        faction: i32,
        homing: Option<(&mut Homing, Vec2)>,
    ) -> Shot {
        // Source frames rarely end on a fixed tick. Clip the final sweep
        // to the remaining lifetime, including WPunch's five-frame reach.
        let dt = if spec.lifetime > 0 {
            dt.min((f32::from(spec.lifetime) - self.age).max(0.) / REFERENCE_HZ)
        } else {
            dt
        };
        let start = self.age;
        self.age += dt * REFERENCE_HZ;
        let to = if let Some((guide, center)) = homing {
            guide.integrate(
                self.position,
                &mut self.velocity,
                center,
                spec.guidance,
                start..self.age,
            )
        } else {
            self.position
                + unguided_step(
                    &mut self.velocity,
                    spec.acceleration,
                    spec.gravity,
                    self.stream.as_mut(),
                    dt,
                )
        };
        self.sweep(spec, faction, to)
    }

    fn sweep(&self, spec: &Secretion, faction: i32, to: Vec2) -> Shot {
        Shot {
            from: self.position,
            to,
            faction,
            group: Some(self.group),
            precision: self.precision,
            anti_precision: 0.,
            pierce: spec.pierce,
            distance: self.start.distance(self.position),
            kind: spec.kind,
            damage: self.damage,
            knock: spec.knock,
            effects: crate::play::HitEffects::secretion(spec, self.critical),
        }
    }
}

#[test]
fn slime_and_rocket_cover_the_authored_distance_in_one_second() {
    // Slime falls at 2..=31 px/frame. A gas rocket accelerates through 11..=40.
    for (dir, speed, thrust, gravity, pixels) in [
        (Vec2::NEG_Y, 1., 0., 1., 495.),
        (vec2(0.6, 0.8), 10., 1., 0., 765.),
    ] {
        let mut velocity = dir * (speed * SPEED);
        let mut position = Vec2::ZERO;
        let dt = 1. / crate::SIMULATION_HZ as f32;
        for _ in 0..crate::SIMULATION_HZ {
            position += unguided_step(&mut velocity, thrust, gravity, None, dt);
        }
        assert!((position * TILE).abs_diff_eq(dir * pixels, 0.002));
    }
}

#[test]
#[ignore = "requires the compiled creature weapons"]
fn hidden_beam_keeps_its_range_but_restarts_the_visible_segment() {
    let data = &crate::content::CREATURES;
    let mut room = crate::creature::tests::arena();
    room.tiles.fill(default());
    let west = [-1, 0, 0];
    let mut journey = crate::play::Journey::default();
    journey.land.region.rooms.insert(west, room.clone());
    let mut world = World::new();
    let mut brain = Brain::default();
    Volley::primary(&data.entries["spritebot"], brain.shooter()).launch(
        &mut brain.demask,
        &mut world.commands(),
        west,
        vec2(4., 2.),
        Vec2::X,
        false,
    );
    world.flush();
    let mut query = world.query::<&mut Droplet>();
    let mut drop = query.single_mut(&mut world).unwrap();
    let weapon = drop.spec(data);
    assert!(weapon.stretch == ProjectileStretch::Beam);
    #[cfg(feature = "client")]
    {
        let edge = vec2(8., 2.);
        let tail = drop.departing_beam(west, edge);
        assert_eq!((tail.visible_from, tail.position), (drop.position, edge));
        assert_eq!((tail.damage, tail.splash), (0., 0.));
        assert!(!tail.linger.unwrap().follows_muzzle());
        assert!(drop.linger.is_none() && drop.damage > 0.);
    }
    let (mut empty, mut state) = ballistics::empty_range();
    let obstacles = state.get_mut(&mut empty).unwrap();
    let rules = (&obstacles, &Vitals::new(default()));
    drop.velocity = Vec2::X * 128.;
    let mut hidden = drop.step(weapon, 2. / 128., 1, None);
    assert!(matches!(
        drop.approach(&mut hidden, &mut journey, &room, weapon, rules),
        ballistics::Approach::Flying
    ));
    assert_eq!(drop.visible_from, drop.position);
    let mut arriving = drop.step(weapon, 3. / 128., 1, None);
    assert!(matches!(
        drop.approach(&mut arriving, &mut journey, &room, weapon, rules),
        ballistics::Approach::Entered(_)
    ));
    assert_eq!(drop.room, journey.scene.at);
    assert!((arriving.to.distance(drop.visible_from) - 1.).abs() < 1e-5);
    assert!((arriving.to.distance(drop.start) - 5.).abs() < 1e-5);
}

#[test]
#[ignore = "requires the compiled creature weapons"]
fn scorpion_launches_one_directed_sting_and_stops_at_its_authored_reach() {
    let data = &crate::content::CREATURES;
    let species = &data.entries["scorp3"];
    let room = crate::creature::tests::arena();
    let body = Body::dry(&room, vec2(4., 1.), vec2(70., 39.) / TILE);
    let mut world = World::new();
    world.init_resource::<Messages<SpatialCue>>();
    let mut brain = Brain {
        facing: -1.,
        mode: Mode::Strike,
        ..default()
    };
    for frame in (1..=STRIKE_FRAMES).rev() {
        brain.emission = frame;
        brain.secrete(species, &body, [0; 3], &mut world.commands(), 1);
    }
    world.flush();
    let mut query = world.query::<&mut Droplet>();
    let mut drop = query.single_mut(&mut world).unwrap();
    let weapon = drop.spec(data);
    assert!(weapon.punch && weapon.frames == 0);
    assert_eq!((drop.damage, weapon.knock), (48., 20.));
    let origin = body.feet + vec2(-70. / 3., 39. * 0.75) / TILE;
    assert!(origin.distance(drop.start) < 1e-6);
    for _ in 0..22 {
        let shot = drop.step(weapon, 1. / 128., 1, None);
        assert!(shot.to.x < shot.from.x);
        drop.position = shot.to;
    }
    assert_eq!(drop.age, 5.);
    let reach = drop.velocity * (5. / REFERENCE_HZ);
    assert!((36. - 1e-4..=54. + 1e-4).contains(&(reach.length() * TILE)));
    assert!((drop.position - origin - reach).length() < 1e-5);
    assert_eq!(
        world.resource_mut::<Messages<SpatialCue>>().drain().count(),
        1
    );
}

/// Thunderhead's flak shell keeps the point the gun aimed at on release.
/// Bullet.run rolls at each 9px subdivision of a reference frame. Rolling
/// once per physics tick instead changes the fuse when the tick rate changes.
#[derive(Component)]
pub(crate) struct Airburst {
    target: Vec2,
    samples: f32,
}

impl Airburst {
    pub(super) fn new(target: Vec2, velocity: Vec2) -> Self {
        let largest = velocity.abs().max_element() / SPEED;
        Self {
            target,
            samples: (largest / 9.).floor() + 1.,
        }
    }

    fn detonation(
        &self,
        from: Vec2,
        to: Vec2,
        age: std::ops::Range<f32>,
        mut roll: impl FnMut() -> f32,
    ) -> Option<Vec2> {
        let before = age.start * self.samples;
        let after = age.end * self.samples;
        for sample in (before as u32 + 1)..=after as u32 {
            let t = (sample as f32 - before) / (after - before);
            let at = from.lerp(to, t);
            if (at - self.target).abs().cmplt(vec2(50., 200.) / TILE).all() && roll() < 0.3 {
                return Some(at);
            }
        }
        None
    }
}

#[test]
fn smart_round_brakes_before_reversing_and_keeps_launch_axis_thrust() {
    for hz in [64., 128., 256.] {
        let mut velocity = Vec2::X * 15. * SPEED;
        let mut rocket = Homing::new(velocity, 0.65, None);
        let mut position = Vec2::ZERO;
        let mut age: f32 = 0.;
        // A target behind the shell subtracts 5px/frame each pulse. The
        // initial motor adds 0.65px/frame, always in the launch direction.
        while age < 4. {
            let end = (age + REFERENCE_HZ / hz).min(4.);
            position = rocket.integrate(position, &mut velocity, -Vec2::X * 20., 5., age..end);
            age = end;
        }
        assert!((position.x * TILE - 16.5).abs() < 0.001);
        assert!((velocity.x / SPEED + 2.4).abs() < 0.001);
        assert_eq!(velocity.y, 0.);
    }
}

#[test]
fn flak_keeps_the_original_aim_and_subframe_fuse_across_tick_rates() {
    let fuse = Airburst::new(vec2(101., 190.) / TILE, Vec2::X * 50. * SPEED);
    for hz in [64., 128., 256.] {
        let mut rolls = 0;
        let at = (0..hz as u32)
            .find_map(|tick| {
                let age = |tick| tick as f32 * REFERENCE_HZ / hz;
                let point = |tick| Vec2::X * (50. * age(tick) / TILE);
                fuse.detonation(
                    point(tick),
                    point(tick + 1),
                    age(tick)..age(tick + 1),
                    || {
                        rolls += 1;
                        if rolls == 3 { 0.29 } else { 0.3 }
                    },
                )
            })
            .unwrap();
        assert_eq!(rolls, 3);
        // 50px is still outside the fuse. First three polls are at 58.3, 66.7, 75.
        assert!((at.x * TILE - 75.).abs() < 0.001);
    }
}

type Missiles<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut Droplet,
        Option<&'static mut Sticky>,
        Option<&'static Airburst>,
        Option<&'static mut Homing>,
    ),
>;

pub(in crate::creature) fn droplets(
    mut drops: Missiles,
    mut contacts: ParamSet<(Obstacles, crate::play::devices::Residents)>,
    (room, mut journey, time, story): (
        Res<Room>,
        ResMut<crate::play::Journey>,
        Res<Time<Fixed>>,
        Res<crate::story::StoryState>,
    ),
    (data, catalog, pip): (Res<CreatureData>, Res<Catalog>, Res<PipData>),
    mut players: ballistics::Victims,
    (mut commands, mut numbers): (Commands, MessageWriter<CombatNumber>),
) {
    let dt = time.delta_secs();
    'missiles: for (entity, mut drop, sticky, fuse, guide) in &mut drops {
        let away = drop.room != journey.scene.at;
        if let Some(visual) = &mut drop.linger {
            visual.left -= dt * REFERENCE_HZ;
            if visual.left <= 0. || away {
                commands.entity(entity).despawn();
            } else {
                drop.age += dt * REFERENCE_HZ;
            }
            continue;
        }
        let spec = drop.spec(&data);
        if !journey.simulating(drop.room) || away && spec.punch {
            commands.entity(entity).despawn();
            continue;
        }
        let faction = if drop.group == Group::Player {
            100
        } else if drop.kind == "turret" {
            4
        } else {
            data.entries[&drop.kind].stats.faction
        };
        if let Some(mut arc) = sticky {
            if away && journey.occupied(drop.room) {
                CrossingProjectile::send(&mut commands, entity, drop.room);
                continue;
            }
            let room_before = drop.room;
            let Some((at, impact, expired)) =
                arc.0.unassisted(&mut journey, &room, &mut drop.room, dt)
            else {
                commands.entity(entity).despawn();
                continue;
            };
            drop.age += dt * REFERENCE_HZ;
            drop.previous = if drop.room == room_before {
                drop.position
            } else {
                at
            };
            drop.position = at;
            if drop.room != journey.scene.at && journey.occupied(drop.room) {
                CrossingProjectile::send(&mut commands, entity, drop.room);
                continue;
            }
            if impact > 0. && drop.room == journey.scene.at {
                commands.write_message(SpatialCue(Cue("fall_grenade".into(), impact), at));
            }
            if expired
                || drop.room == journey.scene.at
                    && room.open_sky
                    && contacts.p1().contains_opponent(
                        &room,
                        at,
                        faction,
                        players.0.iter().map(|(_, actor, stats, ..)| (actor, stats)),
                    )
            {
                let effects = crate::play::HitEffects::secretion(spec, drop.critical);
                if drop.room == journey.scene.at {
                    machine::explode(&mut commands, at, spec, drop.splash, faction, effects);
                } else {
                    journey.land.resident_explosion(
                        drop.room,
                        at,
                        spec,
                        drop.splash,
                        faction,
                        effects,
                    );
                }
                commands.entity(entity).despawn();
            }
            continue;
        }
        let mut obstacles = contacts.p0();
        // Leaving the room or losing a player lock ends guidance. A missile
        // already in flight must not turn toward another party member.
        let mut guide = guide.and_then(|mut guide| {
            if !away && let Some(point) = guide.aim(&obstacles, &room, &drop, &players) {
                Some((guide.into_inner(), point))
            } else {
                commands.entity(entity).remove::<Homing>();
                None
            }
        });
        let guide_was_active = guide.is_some();
        'segments: for pending in ballistics::segments(drop.tail.take()) {
            let (mut shot, burst) = if let Some((end, burst)) = pending {
                (drop.sweep(spec, faction, end), burst)
            } else {
                let previous = drop.age;
                let mut shot = drop.step(spec, dt, faction, guide.take());
                // Airburst is relative to the rebased launch point. Roll the
                // fuse only once, even if this sweep reaches a second world.
                let burst = fuse.and_then(|f| {
                    f.detonation(
                        shot.from - drop.start,
                        shot.to - drop.start,
                        previous..drop.age,
                        fastrand::f32,
                    )
                });
                if let Some(delta) = burst {
                    shot.to = drop.start + delta;
                }
                (shot, burst.is_some())
            };
            shot.effects.resident_attacker = drop.source;
            let expired = spec.lifetime > 0 && drop.age >= f32::from(spec.lifetime)
                || drop.stream.as_ref().is_some_and(|s| s.expired(drop.age));
            let mut player_material = None;
            let hit = loop {
                if drop.room != journey.scene.at {
                    match drop.approach(
                        &mut shot,
                        &mut journey,
                        &room,
                        spec,
                        (&obstacles, players.campaign()),
                    ) {
                        ballistics::Approach::Entered(_) if drop.room == journey.scene.at => {}
                        ballistics::Approach::Entered(_) => {
                            drop.tail = Some((shot.to, burst));
                            CrossingProjectile::send(&mut commands, entity, drop.room);
                            continue 'missiles;
                        }
                        ballistics::Approach::Flying if !expired && !burst => continue 'segments,
                        _ => {
                            if spec.radius > 0. {
                                journey.land.resident_explosion(
                                    drop.room,
                                    shot.to,
                                    spec,
                                    drop.splash,
                                    faction,
                                    shot.effects,
                                );
                            }
                            commands.entity(entity).despawn();
                            continue 'missiles;
                        }
                    }
                }
                let hit = obstacles.trace(
                    &room,
                    &mut shot,
                    &mut drop.travel,
                    &mut players,
                    &mut commands,
                );
                drop.damage = shot.damage;
                if hit.contact == Contact::Outside && !spec.punch {
                    let end = shot.to;
                    let missile = &mut *drop;
                    if shot.cross(
                        &mut missile.room,
                        &mut journey,
                        Some(&room),
                        &mut missile.travel,
                        hit,
                    ) {
                        #[cfg(feature = "client")]
                        if spec.stretch == ProjectileStretch::Beam && hit.at != missile.visible_from
                        {
                            commands.spawn(missile.departing_beam(journey.scene.at, hit.at));
                        }
                        missile.start += shot.to - end;
                        missile.source = None;
                        if guide_was_active {
                            commands.entity(entity).remove::<Homing>();
                        }
                        continue;
                    }
                }
                let Contact::Player(id) = hit.contact else {
                    break hit;
                };
                let (_, player, vitals, bag, focus) = players.get(id);
                let center = player.center(&room);
                let protection = Protection::equipped(bag, &catalog, &pip).during(&story, id);
                if drop.precision > 0.
                    && !crate::play::ranged::bullet_hits(
                        drop.precision,
                        0.,
                        drop.start.distance(hit.at),
                        ballistics::projectile_dexterity(player, vitals, &protection),
                    )
                {
                    if spec.stream == 0 {
                        numbers.write(CombatNumber {
                            center,
                            kind: NumberKind::Miss(id),
                            amount: 0.,
                            time: time.elapsed_secs_f64(),
                        });
                    }
                    drop.travel.passed.push(ballistics::Passed::Player(id));
                    continue;
                }
                if room.protects_player() || !vitals.active() || drop.damage <= 0. {
                    break hit;
                }
                let at = hit.at;
                if spec.effect == Some(ProjectileEffect::Psy) {
                    vitals.psychic_hit(&pip, focus);
                }
                let impact = DirectHit::projectile(
                    ballistics::damage_roll(shot.damage),
                    shot.kind,
                    shot.effects,
                );
                let (result, number) = ballistics::hit_player(
                    (&id, player, vitals, bag, focus),
                    &protection,
                    impact,
                    (at, shot.direction(), shot.knock),
                    (time.elapsed_secs_f64(), &room, &mut commands),
                );
                if result.wound.allows_effects(vitals)
                    && let Some(effect) = spec.effect
                    && (spec.effect_chance >= 1. || fastrand::f32() < spec.effect_chance)
                    && let Some(key) = vitals.projectile_effect(
                        &pip,
                        &protection.after_hit(bag),
                        effect,
                        spec.effect_power,
                    )
                {
                    focus.notify(key);
                }
                numbers.write(number);
                let material = result.projectile_material();
                let left = result.remaining_power(shot.damage, shot.pierce, vitals);
                if left <= 0. {
                    player_material = Some(material);
                    break hit;
                }
                crate::play::projectile_contact(
                    &mut commands,
                    at,
                    material,
                    spec.kind,
                    shot.effects.decal,
                    shot.damage,
                    None,
                );
                drop.travel.passed.push(ballistics::Passed::Player(id));
                shot.damage = left;
            };
            let at = hit.at;
            // A crossing rebases the sweep in the destination room.
            drop.previous = shot.from;
            drop.position = at;
            if hit.contact == Contact::Clear && !expired && !burst {
                continue;
            }
            if spec.radius > 0. {
                let origin = hit.blast_origin(&shot, &room);
                machine::explode(
                    &mut commands,
                    origin,
                    spec,
                    drop.splash,
                    faction,
                    shot.effects,
                );
            }
            let material = match hit.contact {
                Contact::Clear | Contact::Outside | Contact::Steam => None,
                Contact::Wall(mat) => {
                    if let Some(wall) = spec.wall_hit(at, shot.direction()) {
                        commands.write_message(wall);
                    }
                    Some(mat)
                }
                Contact::Switch(index) => Some(room.objects[index].mat),
                Contact::Body(_, mat) | Contact::Surface(mat) => Some(mat),
                Contact::Player(_) => player_material,
            };
            // After contact the sprite may finish playing but the projectile
            // must never test for damage again.
            if !expired && let Some(mut visual) = spec.residue(hit.contact, material) {
                if let Some(stream) = &drop.stream {
                    visual.left = visual.left.min(stream.remaining(drop.age));
                }
                drop.linger = Some(visual);
            } else {
                commands.entity(entity).despawn();
            }
            let Some(material) = material else { break };
            if !matches!(hit.contact, Contact::Body(..) | Contact::Switch(_)) {
                crate::play::projectile_contact(
                    &mut commands,
                    at,
                    material,
                    spec.kind,
                    shot.effects.decal,
                    shot.damage.max(spec.destroy),
                    None,
                );
            }
            spec.impact(&mut commands, &shot, at, material);
            break;
        }
    }
}
