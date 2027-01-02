//! Spell-created bodies have no room placement, loot roll or experience.
//! Fields and ghost tiles expire on room exit. The pet follows its owner.
use super::health::DirectHit;
use super::*;
use crate::{
    creature::{LowProfile, entry_fraction},
    pip_data::SpellSpec,
};

mod attack;
mod orders;
pub(crate) mod pet;
pub(crate) mod wild;
pub(crate) use pet::Companion;
#[cfg(feature = "client")]
mod view;

pub(super) fn install(app: &mut App) {
    #[cfg(feature = "client")]
    app.add_message::<GhostFlash>();
    app.add_systems(
        FixedLast,
        wild::update
            .before(quests::resolve)
            .run_if(any_with_component::<wild::Wild>.or_eager(on_message::<StoryCommand>)),
    )
    .add_systems(
        FixedLast,
        pet::enter
            .after(journey::cross)
            .run_if(any_with_component::<pet::Pet>),
    )
    .add_systems(
        FixedUpdate,
        (
            expire
                .after(burst::resolve)
                .run_if(any_with_component::<Wall>),
            pet::sync.after(AttackStep).before(strike::hit),
            pet::advance
                .after(pet::sync)
                .before(strike::hit)
                .run_if(any_with_component::<pet::Pet>),
        ),
    );
}

#[cfg(feature = "client")]
pub(super) fn install_view(app: &mut App) {
    view::install(app);
}

#[derive(Component, Clone)]
pub(crate) struct Wall {
    center: Vec2,
    age: f32,
    lifetime: Option<f32>,
}

#[cfg(feature = "client")]
#[derive(Message, Clone)]
pub(crate) struct GhostFlash(Vec2);

#[derive(Component)]
pub(crate) struct Ghost(pub Vec2);

#[derive(Component, Clone)]
pub(crate) struct Shield {
    pub(crate) owner: PlayerId,
    center: Vec2,
    half: Vec2,
    power: Option<f32>,
}

impl Shield {
    fn active(
        &self,
        room: &Room,
        (id, stats): (PlayerId, &Vitals),
        pet: Option<&pet::Pet>,
    ) -> bool {
        if id != self.owner {
            return false;
        }
        if let Some(pet) = pet {
            stats.health > 0. && !room.pet_off && pet.room.is_some() && stats.pets.active(pet.kind)
        } else {
            self.power.is_some_and(|hp| hp > 0.)
        }
    }

    pub(crate) fn wall(owner: PlayerId, center: Vec2, hp: f32) -> Self {
        Self {
            owner,
            center,
            half: vec2(20., 60.) / TILE,
            power: Some(hp),
        }
    }

    fn hurt_wall(&mut self, room: &Room, mut hit: DirectHit) {
        // UnitMWall has mechanical resistances, except that necromantic
        // damage still hurts it. Immune projectiles still hit the barrier.
        if hit.raw <= 0. || matches!(hit.kind, 7 | 8 | 12 | 13) {
            return;
        }
        let Some(hp) = &mut self.power else { return };
        // A fixed barrier is always suspended. Its three-tile body uses
        // both water probes from Unit.checkWater for electric damage.
        let quarter = Vec2::Y * (self.half.y * 0.5);
        if hit.kind == 9 && !room.wet(self.center - quarter) && !room.wet(self.center + quarter) {
            hit.raw *= 0.5;
        }
        *hp -= hit.raw * hit.critical.unwrap_or(1.);
    }
}

type Occupant = (
    &'static Prop,
    (&'static Position, Option<&'static LowProfile>),
    Option<&'static Rotation>,
    Option<&'static Health>,
);

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Occupied<'w, 's> {
    props: Query<'w, 's, Occupant>,
    walls: Query<'w, 's, &'static Wall>,
}

impl Occupied<'_, '_> {
    fn free(&self, room: &Room, center: Vec2) -> bool {
        let cell = center.floor().as_ivec2();
        let tile = room.tile(cell.x, cell.y);
        // Location.testTile checks unit bodies. Mines, pets, the caster
        // and corpses pass through ghost tiles. Scenery never occupies one.
        !tile.solid
            && !tile.water
            && tile.ladder == 0
            && tile.door.is_none()
            && !self
                .walls
                .iter()
                .any(|wall| wall.lifetime.is_some() && wall.center == center)
            && !self.props.iter().any(|(prop, pose, rotation, hp)| {
                let obj = &room.objects[prop.0];
                let unit = matches!(
                    obj.kind,
                    Kind::Creature | Kind::Training | Kind::Snare | Kind::Captive
                ) || obj.is_turret()
                    || obj.device.is_some()
                    || obj.kind == Kind::Npc && obj.enabled;
                unit && obj.impact_bounds(pose, hp, None).is_some_and(|(at, size)| {
                    crate::physics::overlaps_rect(at, size, rotation, center, Vec2::ONE)
                })
            })
    }
}

pub(super) fn cast(
    commands: &mut Commands,
    owner: PlayerId,
    room: &Room,
    spec: &SpellSpec,
    power: f32,
    target: Vec2,
    occupied: &Occupied,
) -> bool {
    let hp = spec.hp * power;
    match spec.id.as_str() {
        "sp_mwall" => {
            commands.spawn((
                Terrain,
                Wall {
                    center: target,
                    age: 0.,
                    lifetime: None,
                },
                Shield::wall(owner, target, hp),
            ));
            true
        }
        "sp_gwall" => {
            let mut placed = false;
            let lifetime = (spec.dam * power).round() * REFERENCE_HZ;
            for y in [1., 0., -1.] {
                let center = target.floor() + vec2(0.5, y + 0.5);
                // Spell.gwall emits even when the cell failed testTile.
                #[cfg(feature = "client")]
                commands.write_message(GhostFlash(center));
                if occupied.free(room, center) {
                    commands.spawn((
                        Terrain,
                        Ghost(center),
                        Wall {
                            center,
                            age: 0.,
                            lifetime: Some(lifetime),
                        },
                        Health(hp.round()),
                    ));
                    placed = true;
                }
            }
            placed
        }

        _ => false,
    }
}

fn expire(
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    mut walls: Query<(Entity, &mut Wall, Option<&mut Shield>, Option<&Health>)>,
) {
    let dt = time.delta_secs() * REFERENCE_HZ;
    for (entity, mut wall, shield, hp) in &mut walls {
        wall.age += dt;
        if let Some(mut field) = shield {
            let hp = field.power.expect("wall durability");
            if hp <= 0. {
                #[cfg(feature = "client")]
                commands.write_message(crate::creature::view::SummonBurst::Field {
                    center: wall.center,
                    size: field.half * 2.,
                });
            }
            let remaining = hp - 0.2 * dt;
            field.power = Some(remaining);
            if remaining > 0. {
                continue;
            }
        } else if wall.lifetime.is_some_and(|end| wall.age < end) && hp.is_some_and(Health::alive) {
            continue;
        }
        commands.entity(entity).despawn();
    }
}

type GhostTiles<'w, 's> = Query<
    'w,
    's,
    (&'static Ghost, &'static mut Health),
    (Without<Prop>, Without<toss::Toss>, Without<wild::Wild>),
>;

/// Bullet.explDestroy uses the tile's center and flat terrain damage.
/// Bullet.explBlast tests magic shields and companions as units instead.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct AreaTargets<'w, 's> {
    fields: Defenses<'w, 's>,
    tiles: GhostTiles<'w, 's>,
}

impl AreaTargets<'_, '_> {
    pub(super) fn hit_tiles(&mut self, area: burst::Burst) {
        if area.force >= 1. {
            for (tile, mut hp) in &mut self.tiles {
                if tile.0.distance_squared(area.center) < area.radius * area.radius {
                    hp.hurt(area.force.trunc());
                }
            }
        }
    }

    pub(super) fn hit_units(
        &mut self,
        room: &Room,
        (owner, stats): (PlayerId, &mut Vitals),
        area: burst::Burst,
        effects: &HitEffects,
        wave: &burst::Wave,
    ) {
        if area.damage <= 0. {
            return;
        }
        for mut target in &mut self.fields.targets {
            let body = &target.body;
            if !target.active(room, (owner, stats)) {
                continue;
            }
            let exposure = wave.contact(area, room, body.center, body.half * 2., false);
            if exposure.scale <= 0. {
                continue;
            }
            let hit = DirectHit::projectile(
                crate::creature::damage_roll(area.damage * exposure.scale),
                area.kind,
                *effects,
            );
            let center = body.center;
            target.hurt(
                &mut self.fields.commands,
                room,
                stats,
                center,
                hit,
                exposure.impulse / SPEED_UNIT,
            );
        }
    }
}

#[derive(QueryData)]
#[query_data(mutable)]
pub(super) struct ShieldTarget {
    entity: Entity,
    pub(super) body: &'static mut Shield,
    pet: Option<&'static mut pet::Pet>,
}

impl ShieldTargetItem<'_, '_> {
    pub(super) fn active(&self, room: &Room, owner: (PlayerId, &Vitals)) -> bool {
        self.body.active(room, owner, self.pet.as_deref())
    }

    pub(super) fn hurt(
        &mut self,
        commands: &mut Commands,
        room: &Room,
        stats: &mut Vitals,
        at: Vec2,
        hit: DirectHit,
        impulse: Vec2,
    ) {
        if let Some(pet) = &mut self.pet {
            pet.hurt(
                commands,
                (self.entity, at),
                (room, &self.body),
                stats,
                hit,
                impulse,
            );
        } else {
            self.body.hurt_wall(room, hit);
        }
    }
}

/// Hostile projectiles intersect friendly magic just as they intersect a
/// friendly unit. They pass through ghost tiles. Use only the first contact.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Defenses<'w, 's> {
    pub(super) targets: Query<'w, 's, ShieldTarget>,
    pub(super) commands: Commands<'w, 's>,
}

impl Defenses<'_, '_> {
    pub(crate) fn contact(
        &self,
        room: &Room,
        owner: (PlayerId, &Vitals),
        from: Vec2,
        to: Vec2,
    ) -> Option<(f32, Entity)> {
        self.targets
            .iter()
            .filter_map(|target| {
                let body = target.body;
                if !body.active(room, owner, target.pet) {
                    return None;
                }
                let t = entry_fraction(from - body.center, to - from, body.half)?;
                Some((t, target.entity))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
    }

    // The projectile selected an active shield in this same sweep.
    pub(crate) fn absorb(
        &mut self,
        room: &Room,
        stats: &mut Vitals,
        (entity, at): (Entity, Vec2),
        hit: DirectHit,
        impulse: Vec2,
    ) {
        let mut target = self.targets.get_mut(entity).unwrap();
        target.hurt(&mut self.commands, room, stats, at, hit, impulse);
    }
}

#[cfg(test)]
fn probe(world: &mut World, from: Vec2, to: Vec2, damage: f32, impulse: Vec2) -> Option<Vec2> {
    use bevy::ecs::system::RunSystemOnce;
    world
        .run_system_once(
            move |room: Res<Room>,
                  mut defenses: Defenses,
                  mut stats: crate::LocalActor<&mut Vitals>| {
                let (t, entity) = defenses.contact(&room, (PlayerId::HOST, &stats), from, to)?;
                let contact = from.lerp(to, t);
                defenses.absorb(
                    &room,
                    &mut stats,
                    (entity, contact),
                    DirectHit::new(damage, 1),
                    impulse,
                );
                Some(contact)
            },
        )
        .unwrap()
}

#[cfg(test)]
fn detonate(world: &mut World, center: Vec2, force: f32) {
    use bevy::ecs::system::RunSystemOnce;
    world
        .run_system_once(
            move |room: Res<Room>,
                  mut targets: AreaTargets,
                  mut stats: crate::LocalActor<&mut Vitals>| {
                let area = traps::explosion(center, 2., 100., force, strike::Periodic::Discharge);
                targets.hit_tiles(area);
                targets.hit_units(
                    &room,
                    (PlayerId::HOST, &mut stats),
                    area,
                    &area.effects,
                    &burst::Wave::default(),
                );
            },
        )
        .unwrap();
}

#[test]
fn summoned_walls_have_distinct_collision_rules_and_no_xp_placement() {
    use bevy::ecs::system::RunSystemOnce;
    let mut room = Room::test_grid(6, 5);
    room.tiles[6 + 2].water = true;
    room.tiles[18 + 2].ladder = 1;
    let mut world = World::new();
    world.insert_resource(room);
    #[cfg(feature = "client")]
    world.init_resource::<Messages<GhostFlash>>();
    let ghost = |mut commands: Commands, room: Res<Room>, occupied: Occupied| {
        let spec = SpellSpec {
            id: "sp_gwall".into(),
            hp: 100.,
            dam: 10.,
            magic: 0.,
            mana: 0.,
            cooldown: 0.,
            distance: 0.,
            radius: 0.,
            line: true,
            tele: false,
            attack: true,
            sustain: false,
            sound: String::new(),
        };
        cast(
            &mut commands,
            PlayerId::HOST,
            &room,
            &spec,
            1.,
            vec2(2.8, 2.4),
            &occupied,
        )
    };
    assert!(world.run_system_once(ghost).unwrap());
    assert!(!world.run_system_once(ghost).unwrap());
    let wall = world.query::<&Ghost>().single(&world).unwrap();
    assert_eq!(wall.0, vec2(2.5, 2.5));
    world.spawn(Vitals::new(default()));
    let ray = |world: &mut World| probe(world, vec2(0.5, 2.5), vec2(5.5, 2.5), 100., Vec2::ZERO);
    assert_eq!(ray(&mut world), None);
    let mut wall = Shield::wall(PlayerId::HOST, vec2(3.5, 2.5), 100.);
    let room = world.resource::<Room>();
    for kind in [7, 8, 12, 13] {
        wall.hurt_wall(room, DirectHit::new(100., kind));
    }
    assert_eq!(wall.power, Some(100.));
    wall.hurt_wall(room, DirectHit::new(20., 9));
    assert_eq!(wall.power, Some(90.));
    wall.hurt_wall(room, DirectHit::new(10., 16));
    assert_eq!(wall.power, Some(80.));
    world.resource_mut::<Room>().tiles[18 + 3].water = true;
    wall.hurt_wall(world.resource::<Room>(), DirectHit::new(20., 9));
    assert_eq!(wall.power, Some(60.));
    world.spawn(wall);
    assert_eq!(ray(&mut world), Some(vec2(3., 2.5)));
    assert_eq!(ray(&mut world), None);
    // Bullets crossed the ghost tile. Splash now deals flat terrain
    // damage there, and separately destroys an adjacent magic shield.
    let field = world
        .spawn(Shield::wall(PlayerId::HOST, vec2(3.5, 2.5), 10.))
        .id();
    let blast = |world: &mut World| detonate(world, vec2(2.5, 2.5), 60.);
    blast(&mut world);
    assert!(world.get::<Shield>(field).unwrap().power.unwrap() <= 0.);
    let durability = world
        .query_filtered::<&Health, With<Ghost>>()
        .single(&world)
        .unwrap();
    assert_eq!(durability.0, 40.);
    blast(&mut world);
    assert!(
        !world
            .query_filtered::<&Health, With<Ghost>>()
            .single(&world)
            .unwrap()
            .alive()
    );
    assert_eq!(world.query::<&Prop>().iter(&world).count(), 0);
    assert!(world.resource::<Room>().objects.is_empty());
}

#[cfg(test)]
fn call_moon(room: Res<Room>, actor: crate::LocalActor<(&mut Vitals, &mut Focus)>) {
    let (mut stats, mut focus) = actor.into_inner();
    pet::call(&mut stats, &room, &mut focus);
}

#[test]
fn summoned_moon_waits_outside_restricted_rooms_without_taking_hits() {
    use bevy::ecs::system::RunSystemOnce;
    let mut world = World::new();
    world.init_resource::<Journey>();
    let mut room = Room::test_grid(6, 5);
    room.pet_off = true;
    world.insert_resource(room);
    let feet = vec2(3., 1.);
    let player = world
        .spawn((Player::new(feet), Vitals::new(default())))
        .id();
    world.init_resource::<Time<Fixed>>();
    world.init_resource::<Messages<CombatNumber>>();
    world.run_system_once(call_moon).unwrap();
    assert_eq!(world.query::<&Shield>().iter(&world).count(), 0);

    world.resource_mut::<Room>().pet_off = false;
    world.run_system_once(call_moon).unwrap();
    world.run_system_once(pet::sync).unwrap();
    let (pet, _) = world.query::<(Entity, &Shield)>().single(&world).unwrap();
    let health = |w: &World| {
        w.get::<Vitals>(player)
            .unwrap()
            .pet_stats(pet::Kind::Moon)
            .hp
    };
    let initial = health(&world);
    world
        .run_system_once(
            |room: Res<Room>, mut pet: Companion, mut stats: crate::LocalActor<&mut Vitals>| {
                pet.discharge(
                    &room,
                    (PlayerId::HOST, &mut stats),
                    vec2(3., 2.),
                    Vec2::ONE,
                    4.,
                );
            },
        )
        .unwrap();
    let hp = health(&world);
    assert!((initial - hp - 2.).abs() < 0.001);
    let ray = |world: &mut World| probe(world, vec2(1., 2.), vec2(5., 2.), 1., Vec2::X);
    let touch =
        |room: Res<Room>, mut target: Companion, mut stats: crate::LocalActor<&mut Vitals>| {
            target.contact(
                &room,
                (PlayerId::HOST, &mut stats),
                vec2(3., 2.),
                Vec2::ONE,
                1,
                |_| 5.,
            );
            target.aim(&room, (PlayerId::HOST, &stats))
        };
    assert!(ray(&mut world).is_some());
    assert!(world.run_system_once(touch).unwrap().is_some());
    assert!(world.run_system_once(touch).unwrap().is_some());
    assert_eq!(health(&world), hp - 6.);
    world.resource_mut::<Room>().pet_off = true;
    world.resource_mut::<Journey>().scene.at = [1, 0, 0];
    world.run_system_once(pet::enter).unwrap();
    assert_eq!(ray(&mut world), None);
    assert_eq!(world.run_system_once(touch).unwrap(), None);
    detonate(&mut world, vec2(3., 2.), 0.);
    assert_eq!(health(&world), hp - 6.);
    let notices = crate::local::<Focus>(&world).notices.len();
    world.resource_mut::<Journey>().scene.at = [2, 0, 0];
    world.run_system_once(pet::enter).unwrap();
    assert_eq!(crate::local::<Focus>(&world).notices.len(), notices);

    // A second cast heals the existing pet. Returning to the same room
    // must still place it by its owner, even after multiple forbidden rooms.
    world.run_system_once(call_moon).unwrap();
    world.resource_mut::<Room>().pet_off = false;
    world.resource_mut::<Journey>().scene.at = [0, 0, 0];
    world.get_mut::<Player>(player).unwrap().feet.x = 4.;
    world.run_system_once(pet::enter).unwrap();
    let body = world.get::<Shield>(pet).unwrap();
    assert_eq!((health(&world), body.center.x), (initial, 4.));
    assert_eq!(
        world.get::<pet::Pet>(pet).unwrap().previous_center,
        body.center
    );
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled player data"]
fn rival_swing_damages_a_present_companion_only() {
    use bevy::ecs::system::RunSystemOnce;
    let (mut world, mut step, _, pos) = strike::mortal_target();
    world.resource_mut::<Room>().pet_off = false;
    world.run_system_once(call_moon).unwrap();
    let host = world
        .query_filtered::<Entity, With<Player>>()
        .single(&world)
        .unwrap();
    let mut stats = Vitals::new(world.resource::<crate::pip_data::PipData>().physiology);
    pet::call(&mut stats, world.resource::<Room>(), &mut Focus::default());
    let guest = world
        .spawn((
            Player::new(pos),
            PlayerId(1),
            crate::RemotePlayer,
            stats,
            Inventory::default(),
        ))
        .id();
    world.run_system_once(pet::sync).unwrap();
    let (id, _) = world
        .query_filtered::<(Entity, &Shield), With<pet::Pet>>()
        .iter(&world)
        .find(|(_, body)| body.owner == PlayerId(1))
        .unwrap();
    let hp = |world: &World, player| {
        world
            .get::<Vitals>(player)
            .unwrap()
            .pet_stats(pet::Kind::Moon)
            .hp
    };
    let initial = hp(&world, guest);
    let mut effects = HitEffects::plain().rival();
    effects.critical = strike::Critical {
        chance: 1.,
        multiplier: 2.,
    };
    for (restricted, downed) in [(false, false), (true, false), (false, true)] {
        world.resource_mut::<Room>().pet_off = restricted;
        if downed {
            world.get_mut::<Vitals>(guest).unwrap().health = 0.;
        }
        strike::support_impact(
            &mut world.commands(),
            id,
            pos,
            Vec2::X,
            (2., 1),
            0.,
            effects,
        );
        world.flush();
        step.run(&mut world);
        assert_eq!(hp(&world, guest), initial - 4.);
        assert_eq!(hp(&world, host), initial);
    }
    let mut messages = world.resource_mut::<Messages<CombatNumber>>();
    let mut numbers = messages.drain();
    let number = numbers.next().unwrap();
    assert_eq!(
        number.kind,
        NumberKind::Creature {
            target: id,
            critical: true,
            sneak: false
        }
    );
    assert_eq!((number.center, number.amount), (pos, 4.));
    assert!(numbers.next().is_none());
}
