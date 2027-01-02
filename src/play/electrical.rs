//! A timed discharge is an ordinary hit from Box. A powered room conducts
//! through metal and water independently, on the player's own contact clock.
use super::*;
#[cfg(feature = "client")]
use crate::creature::view::{ElectricArc, Fleck};
use crate::creature::{Brain, Senses};
use crate::room::Pulse;

#[derive(Component, Clone, Copy)]
pub(super) struct Emitter {
    period: f32,
    remaining: f32,
}

impl Emitter {
    pub(super) fn new(pulse: Pulse) -> Self {
        let period = f32::from(pulse.period.get());
        Self {
            period,
            remaining: period - f32::from(pulse.phase),
        }
    }

    fn due(&mut self, frames: f32) -> bool {
        self.remaining -= frames;
        if self.remaining > 0. {
            return false;
        }
        self.remaining += self.period;
        true
    }
}

fn overlaps(delta: Vec2, size: Vec2, other: Vec2) -> bool {
    // Box.attMoln excludes edges which merely touch.
    delta.abs().cmplt((size + other) * 0.5).all()
}

pub(super) fn pulse(
    time: Res<Time<Fixed>>,
    room: Res<Room>,
    mut emitters: Query<(&Prop, &Position, &mut Emitter)>,
    (targets, bodies): (devices::Contacts, toss::Bodies),
    mut pet: summon::Companion,
    mut players: Query<(hazards::HitPlayer, &Senses)>,
    mut out: hazards::Feedback,
) {
    let frames = time.delta_secs() * REFERENCE_HZ;
    for (index, pos, mut emitter) in &mut emitters {
        let obj = &room.objects[index.0];
        if !obj.enabled || obj.broken || !emitter.due(frames) {
            continue;
        }
        let hazard = obj.hazard.as_ref().expect("timed hazard");
        let size = Vec2::from(obj.size);
        #[cfg(feature = "client")]
        out.commands.write_message(ElectricArc::Column {
            center: pos.0,
            height: size.y,
        });
        for (mut player, senses) in &mut players {
            let (middle, player_size) = player.actor.bounds(&room);
            // Unit.udarBox returns before resetting neujaz for a lightning hit.
            if player.stats.active()
                && senses.accepts_box()
                && overlaps(middle - pos.0, player_size, size)
            {
                out.hurt(
                    &time,
                    &room,
                    &mut player,
                    health::DirectHit::new(hazard.damage, hazard.damage_type),
                    None,
                );
            }
            pet.discharge(
                &room,
                (*player.id, &mut player.stats),
                pos.0,
                size * 0.5,
                hazard.damage,
            );
        }
        // Box.attMoln sweeps loc.units, including mechanical traps and
        // deployed mines. Let the normal hit path resolve their defenses.
        let mut strike = |entity, center| {
            Periodic::Discharge.damage(
                &mut out.commands,
                entity,
                center,
                hazard.damage,
                hazard.damage_type,
            );
        };
        for (entity, prop, target, hp, brain, low, rotation, remains) in &targets {
            let unit = &room.objects[prop.0];
            if unit.combat_target()
                && brain.is_none_or(Brain::accepts_box)
                && let Some((center, extent)) = unit.impact_bounds((target, low), Some(hp), remains)
                && crate::physics::overlaps_rect(center, extent, rotation, pos.0, size)
            {
                strike(entity, center);
            }
        }
        for (entity, bounds, _) in toss::living(&bodies) {
            if overlaps(bounds.center() - pos.0, bounds.size(), size) {
                strike(entity, bounds.center());
            }
        }
    }
}

#[derive(Component, Default)]
pub(super) struct Circuit {
    cooldown: f32,
    #[cfg(feature = "client")]
    spark: f32,
}

impl Circuit {
    fn new(powered: bool) -> Self {
        Self {
            cooldown: if powered { 45. } else { 0. },
            #[cfg(feature = "client")]
            spark: 0.,
        }
    }

    fn tick(&mut self, frames: f32, touching: bool) -> bool {
        self.cooldown -= frames;
        if self.cooldown > 0. {
            return false;
        }
        if !touching {
            self.cooldown = 0.;
            return false;
        }
        self.cooldown += 20.;
        true
    }
}

pub(super) fn enter(commands: &mut Commands, room: &Room) {
    if room.electro_damage() > 0. {
        commands.write_message(events::Trigger::CircuitNotice(None));
    }
}

#[derive(Message, Clone, Copy)]
pub(super) struct Shock(PlayerId, Vec2);

pub(super) fn live_contact(room: &Room, index: usize) -> bool {
    let obj = &room.objects[index];
    obj.mat == 1
        && matches!(
            obj.kind,
            Kind::Door
                | Kind::Container
                | Kind::Movable
                | Kind::Platform
                | Kind::Button
                | Kind::Terminal
                | Kind::Station
        )
        && room.electro_damage() > 0.
}

/// actTele and actAction both check sight before rejecting a live metal box.
pub(super) fn touch(
    commands: &mut Commands,
    room: &Room,
    index: usize,
    point: Vec2,
    player: PlayerId,
) -> bool {
    if !live_contact(room, index) {
        return false;
    }
    commands.write_message(Shock(player, point));
    true
}

/// A failed force-field hack has its own voltage even in an unpowered
/// room. Only contact with environmental conductors uses Circuit's timer.
pub(super) fn discharge(
    commands: &mut Commands,
    (room, time): (&Room, &Time<Fixed>),
    (actor, stats, bag): (&mut Player, &mut Vitals, &mut Inventory),
    gear: &health::Protection,
    focus: &mut Focus,
    voltage: f32,
    _target: Option<Vec2>,
) {
    let center = actor.center(room);
    let amount = if room.protects_player() {
        0.
    } else {
        gear.discharge(actor, stats, voltage, bag, focus)
    };
    commands.write_message(SpatialCue(Cue("electro".into(), 1.), actor.feet));
    commands.write_message(CombatNumber {
        kind: NumberKind::Periodic,
        center,
        amount,
        time: time.elapsed_secs_f64(),
    });
    #[cfg(feature = "client")]
    if let Some(to) = _target {
        commands.write_message(ElectricArc::Contact { from: center, to });
    }
}

pub(super) fn conduct(
    mut commands: Commands,
    (room, time): (Res<Room>, Res<Time<Fixed>>),
    (visit, story): (Res<RoomVisit>, Res<StoryState>),
    mut players: Query<(
        &PlayerId,
        &mut Player,
        &mut Vitals,
        &mut Inventory,
        &mut Focus,
        &mut Circuit,
    )>,
    (catalog, pip): (Res<Catalog>, Res<crate::pip_data::PipData>),
    mut events: MessageReader<Shock>,
    #[cfg(feature = "client")] mut particles: MessageWriter<Fleck>,
) {
    let frames = time.delta_secs() * REFERENCE_HZ;
    let voltage = room.electro_damage();
    let touches = events.read().copied().collect::<Vec<_>>();
    for (&id, mut actor, mut stats, mut bag, mut focus, mut circuit) in &mut players {
        if visit.is_changed() || circuit.is_added() {
            *circuit = Circuit::new(voltage > 0.);
        }
        let live = voltage > 0. && stats.active() && !room.protects_player();
        let contact = if live && circuit.cooldown <= frames {
            actor.conductive_contact()
        } else {
            None
        };
        let exposed = circuit.tick(frames, live && (contact.is_some() || actor.immersed));
        if !live {
            continue;
        }
        #[cfg(feature = "client")]
        {
            // UnitPlayer.showElectroBlock samples one tile each source frame.
            circuit.spark += frames;
            if circuit.spark >= 1. {
                circuit.spark -= 1.;
                let center = actor.center(&room);
                let point = center + (vec2(fastrand::f32(), fastrand::f32()) - 0.5) * (320. / TILE);
                let cell = point.floor().as_ivec2();
                let tile = room.tile(cell.x, cell.y);
                if tile.mat == 1 && tile.hp > 0. {
                    particles.write(Fleck {
                        name: "electro",
                        position: cell.as_vec2() + 0.5,
                    });
                }
            }
        }
        // The 45-frame grace and 20-frame cooldown govern surfaces only.
        // Deliberate interactions strike independently of the surface clock.
        for target in touches
            .iter()
            .filter(|shock| shock.0 == id)
            .map(|shock| Some(shock.1))
            .chain(exposed.then_some(contact))
        {
            if !stats.active() {
                break;
            }
            let gear = health::Protection::equipped(&bag, &catalog, &pip).during(&story, id);
            discharge(
                &mut commands,
                (&room, &time),
                (&mut actor, &mut stats, &mut bag),
                &gear,
                &mut focus,
                voltage,
                target,
            );
        }
    }
}

#[test]
fn phased_columns_hit_only_on_their_own_frames_and_exclude_shared_edges() {
    let mut emitters = [30, 20, 10, 0].map(|phase| {
        Emitter::new(Pulse {
            period: 40.try_into().unwrap(),
            phase,
        })
    });
    let mut fired = Vec::new();
    for frame in 1..=50 {
        for (i, emitter) in emitters.iter_mut().enumerate() {
            if emitter.due(1.) {
                fired.push((frame, i));
            }
        }
    }
    assert_eq!(fired, [(10, 0), (20, 1), (30, 2), (40, 3), (50, 0)]);
    assert!(!overlaps(Vec2::X, Vec2::ONE, Vec2::ONE));
    assert!(overlaps(Vec2::X * 0.99, Vec2::ONE, Vec2::ONE));
}

#[test]
fn powered_entry_and_repeated_contacts_share_no_drift_at_fixed_rate() {
    let mut circuit = Circuit::new(true);
    let step = REFERENCE_HZ / crate::SIMULATION_HZ as f32;
    let hits = (1..=crate::SIMULATION_HZ * 3)
        .filter(|_| circuit.tick(step, true))
        .map(|tick| (tick as f32 * step).floor() as u16)
        .collect::<Vec<_>>();
    assert_eq!(hits, [45, 65, 85]);
    assert!(Circuit::new(false).tick(step, true));
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled equipment and damage tables"]
fn conductor_hits_only_the_user_and_water_has_per_player_cooldowns() {
    use std::time::Duration;
    let (mut world, ..) = strike::mortal_target();
    let host = world
        .query_filtered::<Entity, With<Player>>()
        .single(&world)
        .unwrap();
    let guest = strike::spawn_guest(&mut world, vec2(4., 1.));
    let hp = |world: &World, id| world.get::<Vitals>(id).unwrap().health;
    let start = hp(&world, guest);
    let mut room = world.resource_mut::<Room>();
    room.power_sources = vec![(0, 10.)];
    room.objects[0].enabled = true;
    room.objects[0].opened = false;
    world.init_resource::<RoomVisit>();
    world.init_resource::<StoryState>();
    world.init_resource::<Messages<Fleck>>();
    world.init_resource::<Messages<ElectricArc>>();
    world.init_resource::<Messages<Shock>>();
    let mut step = Schedule::default();
    step.add_systems(conduct);
    world.get_mut::<Player>(host).unwrap().immersed = true;
    world.write_message(Shock(PlayerId(1), Vec2::ONE));
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(Duration::from_secs(1));
    step.run(&mut world);
    assert_eq!(hp(&world, host), start);
    let after_touch = hp(&world, guest);
    assert!(after_touch < start);
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(Duration::from_millis(500));
    step.run(&mut world);
    let after_water = hp(&world, host);
    assert!(after_water < start);
    assert_eq!(hp(&world, guest), after_touch);
    world.get_mut::<Player>(guest).unwrap().immersed = true;
    step.run(&mut world);
    assert_eq!(hp(&world, host), after_water);
    assert!(hp(&world, guest) < after_touch);
}
