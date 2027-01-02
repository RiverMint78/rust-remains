//! Unit knockback from the player's spell or an alicorn counterattack.
//! The same cast can reach multiple kinds of units, each with its own motor.
use super::*;
use crate::{
    creature::{Alarm, Brain, CreatureData, Intangible, LowProfile, Remains, Resistance, Turret},
    pulse::PulseFx,
};

type BlastBody = (
    &'static Prop,
    (&'static Position, Option<&'static LowProfile>),
    &'static Health,
    Option<&'static Remains>,
    &'static mut Brain,
);

type Gun = (
    &'static Prop,
    &'static Position,
    &'static Health,
    &'static Resistance,
    &'static mut Turret,
);
type PhysicsUnit = (
    Entity,
    &'static Prop,
    &'static Position,
    &'static Health,
    &'static mut LinearVelocity,
    &'static mut Falling,
    &'static CollisionLayers,
);

#[derive(bevy::ecs::system::SystemParam)]
pub(in crate::play) struct Targets<'w, 's> {
    units: Query<'w, 's, BlastBody, Without<Intangible>>,
    guns: Query<'w, 's, Gun, Without<platforms::Travel>>,
    movable: Query<'w, 's, PhysicsUnit>,
    placed: Query<'w, 's, (&'static mut toss::Toss, &'static Health)>,
}

/// Spell.cast_blast uses the same radial impulse from either side. The
/// player's damage and stun rules are separate from enemy reactions.
#[derive(Event)]
pub(in crate::play) struct Repulsion {
    origin: Vec2,
    caster: Lifter,
    radius: f32,
    force: f32,
}

impl Repulsion {
    pub(in crate::play) fn new(
        origin: Vec2,
        caster: Lifter,
        spec: &crate::pip_data::SpellSpec,
        power: f32,
    ) -> Self {
        Self {
            origin,
            caster,
            radius: spec.radius / TILE,
            force: spec.dam * power,
        }
    }

    fn stun_frames(&self) -> u8 {
        (fastrand::f32() * self.force) as u8
    }

    fn impulse(&self, center: Vec2, mass: f32, knocked: f32) -> Option<Vec2> {
        let offset = center - self.origin;
        let distance = offset.length();
        if distance > self.radius || self.radius <= 0. {
            return None;
        }
        let scale = (1. - distance / self.radius) * (0.8 + fastrand::f32() * 0.4) * knocked / mass;
        Some(offset.normalize_or_zero() * self.force * scale.min(1.) * SPEED_UNIT)
    }
}

pub(in crate::play) fn repel(
    blast: On<Repulsion>,
    mut commands: Commands,
    room: Res<Room>,
    journey: Res<Journey>,
    data: Res<CreatureData>,
    mut targets: Targets,
    mut players: Query<(Entity, &mut Player, &Vitals)>,
) {
    #[cfg(feature = "client")]
    view::blast(&mut commands, blast.origin);
    commands.write_message(PulseFx::Quake(blast.origin));
    let faction = blast.caster.faction();
    if faction == hazards::proximity::PLAYER {
        commands.write_message(Alarm::at(blast.origin, 500.));
    } else {
        for (entity, mut actor, stats) in &mut players {
            let center = actor.center(&room);
            if stats.active()
                && let Some(velocity) = blast.impulse(center, Player::MASS, actor.exertion.knocked)
            {
                // UnitPlayer clears stun each frame. t_throw still lets the
                // impulse carry the player through shelves for one second.
                actor.velocity = velocity;
                actor.support = None;
                actor.riding = None;
                actor.ladder = 0;
                commands
                    .entity(entity)
                    .insert(crate::creature::Thrown::repelled(journey.scene.at));
            }
        }
    }
    // UnitTrap, Mine and mobile training targets use Avian. Do not
    // disturb a mine's sensor or a live fuse, or launch ordinary crates.
    for (entity, prop, position, hp, mut speed, mut body, layers) in &mut targets.movable {
        let obj = &room.objects[prop.0];
        if obj.enabled
            && hp.alive()
            && let Some((side, knocked)) = obj.movable_unit()
            && side != faction
            && let Some(velocity) = blast.impulse(position.0, obj.mass, knocked)
        {
            speed.0 = velocity;
            body.through_ledges = 30. / REFERENCE_HZ;
            body.lifter = Some(blast.caster);
            // This cast may follow move_objects. Ignore a beam beneath the
            // unit now, before this step's solver cancels a downward throw.
            let mut airborne = *layers;
            airborne.filters.remove(Layer::Ledge);
            if airborne != *layers {
                commands.entity(entity).insert(airborne);
            }
        }
    }
    // A placed charge has Health. Projectiles share Toss but never enter
    // loc.units, and cannot be redirected by cast_blast.
    if faction != toss::Body::CHARGE_FACTION {
        for (mut charge, hp) in &mut targets.placed {
            if hp.alive()
                && let Some(velocity) = blast.impulse(charge.center(), charge.mass(), 1.)
            {
                charge.launch(velocity, 30);
            }
        }
    }

    for (prop, position, hp, load, mut turret) in &mut targets.guns {
        let obj = &room.objects[prop.0];
        if obj.enabled
            && hp.alive()
            && obj.turret_faction() != Some(faction)
            && turret.free_velocity().is_some()
            && let Some(velocity) =
                blast.impulse(position.0, load.mass, data.turrets[&obj.id].knocked)
        {
            turret.telekinetic_blast(velocity, blast.stun_frames(), blast.caster.player());
        }
    }
    for (prop, pose, hp, remains, mut brain) in &mut targets.units {
        let obj = &room.objects[prop.0];
        let Some(unit) = data.entries.get(&obj.id) else {
            continue;
        };
        let stats = &unit.stats;
        // Unit.die leaves a neutral seated body until exterminate.
        if stats.fixed || !obj.enabled || remains.is_none() && stats.faction_for(obj) == faction {
            continue;
        }
        if let Some((center, _)) = obj.impact_bounds(pose, Some(hp), remains)
            && let Some(velocity) = blast.impulse(center, stats.mass / 50., stats.knocked)
        {
            brain.telekinetic_blast(velocity, blast.stun_frames(), blast.caster.player());
        }
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled spell and creature data"]
fn repulsion_uses_the_casters_faction_and_launches_without_damaging_the_player() {
    let (mut world, _, target, at) = strike::mortal_target();
    world.add_observer(repel);
    let player = world
        .query_filtered::<Entity, With<Player>>()
        .single(&world)
        .unwrap();
    let before = world.get::<Vitals>(player).unwrap().health;
    let rules = world.resource::<crate::pip_data::PipData>().physiology;
    let guest = world
        .spawn((PlayerId(1), Player::new(at), Vitals::new(rules)))
        .id();
    let origin = at - Vec2::X;
    let cast = |world: &mut World, caster| {
        let spec = &world.resource::<crate::pip_data::PipData>().spells["sp_blast"];
        world.trigger(Repulsion::new(origin, caster, spec, 2.));
        world.flush();
    };
    let obj = &world.resource::<Room>().objects[0];
    let side = world.resource::<CreatureData>().entries[&obj.id]
        .stats
        .faction_for(obj);
    cast(&mut world, Lifter::Resident(side));
    assert_eq!(world.get::<Vitals>(player).unwrap().health, before);
    assert!(world.get::<crate::creature::Thrown>(player).is_some());
    let launch = world.get::<Player>(player).unwrap().velocity;
    assert!(launch.x < 0. && launch.y < 0.);
    assert!(world.get::<crate::creature::Thrown>(guest).is_some());
    assert!(world.get::<Player>(guest).unwrap().velocity.x > 0.);
    assert_eq!(world.get::<Brain>(target).unwrap().velocity(), Vec2::ZERO);
    assert!(world.resource::<Messages<Alarm>>().is_empty());
    let region: crate::room::Region = crate::content::test_game().decode("region").unwrap();
    let mine = region
        .encounters
        .into_values()
        .find(|obj| obj.kind == Kind::Mine)
        .unwrap();
    let index = world.resource::<Room>().objects.len();
    let mine_side = mine.mine_faction();
    let hp = mine.hp;
    world.resource_mut::<Room>().objects.push(mine);
    let incoming = -Vec2::X * 50.;
    let mine = world
        .spawn((
            Prop(index),
            Position(at),
            Health(hp),
            hazards::Clock::default(),
            LinearVelocity(incoming),
            Falling::default(),
            Layer::Movable.layers(),
        ))
        .id();
    cast(&mut world, Lifter::Resident(mine_side));
    assert_eq!(world.get::<LinearVelocity>(mine).unwrap().0, incoming);
    assert_eq!(world.get::<Falling>(mine).unwrap().through_ledges, 0.);
    let launch = world.get::<Player>(player).unwrap().velocity;
    let guest_launch = world.get::<Player>(guest).unwrap().velocity;
    cast(&mut world, Lifter::Player(PlayerId(1)));
    assert_eq!(world.get::<Player>(guest).unwrap().velocity, guest_launch);
    assert_eq!(world.get::<Player>(player).unwrap().velocity, launch);
    assert!(world.get::<LinearVelocity>(mine).unwrap().x > 0.);
    assert_eq!(world.get::<Falling>(mine).unwrap().through_ledges, 1.);
    let layers = world.get::<CollisionLayers>(mine).unwrap();
    assert!(!layers.interacts_with(Layer::Ledge.layers()));
    assert!(layers.interacts_with(Layer::Solid.layers()));
    assert!(layers.interacts_with(Layer::Movable.layers()));
    assert_eq!(world.get::<Health>(mine).unwrap().0, hp);
    assert!(world.get::<Brain>(target).unwrap().velocity().x > 0.);
    assert_eq!(world.resource::<Messages<Alarm>>().len(), 1);
}
