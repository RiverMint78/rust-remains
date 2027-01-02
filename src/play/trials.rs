//! A trial is an ordinary room with simultaneous goals. Starting a sealed
//! challenge hides the entrance. Completing the room releases all rewards.
use super::*;
use crate::pip_data::PipData;
use crate::room::LootOrigin;
use std::collections::BTreeSet;

pub(super) mod waves;

impl Room {
    // Only this completed instance releases its restrictions. A repeat
    // attempt uses the original room rules even if its prizes were claimed.
    pub(super) fn release_trial_abilities(&mut self) {
        self.port_off = false;
        self.levit_off = false;
        self.pet_off = false;
    }

    pub(super) fn trial_goal(&self, index: usize) -> bool {
        self.trial
            .as_ref()
            .is_some_and(|trial| trial.goals.contains(&index))
    }

    /// Probation.out closes only the script's named groups on a retry.
    pub(super) fn close_trial_exits(&mut self) {
        let Some(trial) = self.trial.as_ref().filter(|t| !t.closed) else {
            return;
        };
        for index in trial.close_on_exit.clone() {
            let object = &mut self.objects[index];
            if object.opened && !object.broken {
                if object.kind == Kind::Door {
                    self.set_door(index, false);
                } else {
                    object.opened = false;
                }
            }
        }
    }

    pub(super) fn stacking_trial(&self) -> bool {
        self.trial
            .as_ref()
            .is_some_and(|t| matches!(t.id.as_str(), "tower1" | "tower2"))
    }

    pub(super) fn reset_stack(&mut self) {
        if !self.stacking_trial() {
            return;
        }
        for obj in &mut self.objects {
            match obj.kind {
                Kind::Movable
                    if !obj.summoned
                        && !matches!(obj.placement, crate::room::BodyPlacement::Fallen) =>
                {
                    use crate::room::BodyPlacement;
                    if let BodyPlacement::Moved { origin } = obj.placement {
                        obj.center = origin;
                    }
                    obj.placement = BodyPlacement::Original;
                    obj.angle = 0.;
                    obj.raised_rank = None;
                    obj.enabled = true;
                }
                Kind::Platform | Kind::Button => obj.opened = false,
                _ => {}
            }
        }
    }
}

#[derive(Component)]
pub(super) struct Balance(pub(super) f32);

// With rotation locked a single corner can hold an entire stack. Measure
// the union of actual supporting faces, including adjacent crates and ledges.
pub(super) fn balance_crates(
    contacts: Collisions,
    mut crates: Query<(Entity, &Balance, &CollisionLayers, &mut LinearVelocity)>,
    mut spans: Local<Vec<(f32, f32)>>,
) {
    for (entity, &Balance(half), layers, mut velocity) in &mut crates {
        if *layers == Layer::carried() {
            continue;
        }
        spans.clear();
        for (pair, face, _) in boxes::support_faces(entity, &contacts) {
            if !face.points.iter().any(|p| p.normal_impulse > 0.) {
                continue;
            }
            let first = pair.collider1 == entity;
            let mut left = f32::INFINITY;
            let mut right = f32::NEG_INFINITY;
            for p in &face.points {
                let x = if first { p.anchor1.x } else { p.anchor2.x };
                left = left.min(x);
                right = right.max(x);
            }
            spans.push((left, right));
        }
        if spans.is_empty() {
            continue;
        }
        spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut edge = -half;
        let mut supported = 0.;
        let mut moment = 0.;
        for &(left, right) in spans.iter() {
            let lo = left.max(edge);
            let hi = right.min(half);
            if hi > lo {
                supported += hi - lo;
                moment += (hi - lo) * (lo + hi);
                edge = hi;
            }
        }
        let excess = half - supported;
        if excess <= f32::EPSILON * half || moment == 0. {
            continue;
        }
        // Slide off the free side, leaving collisions with other crates and
        // walls to Avian. Preserve faster throws and motion back onto support.
        let outward = -moment.signum();
        let speed = velocity.x * outward;
        let slip = (GRAVITY * excess).sqrt();
        if speed >= 0. && speed < slip {
            velocity.x = outward * slip;
        }
    }
}

#[test]
fn overhang_slips_only_past_half_width() {
    let mut app = crate::physics::test_app();
    app.add_systems(FixedPostUpdate, balance_crates.after(PhysicsSystems::Last));
    app.finish();
    app.cleanup();
    let world = app.world_mut();
    let mut ids = Vec::new();
    for (i, offset) in [0.99, 1., 1.01, -1.01].into_iter().enumerate() {
        let x = 10. * i as f32;
        world.spawn((
            Position::from_xy(x, 0.),
            Layer::solid(Collider::rectangle(2., 2.)),
        ));
        ids.push(
            world
                .spawn((
                    Balance(1.),
                    Position::from_xy(x + offset, 2.),
                    Layer::movable(Collider::rectangle(2., 2.)),
                    Falling::default(),
                    LockedAxes::ROTATION_LOCKED,
                ))
                .id(),
        );
    }
    for _ in 0..crate::SIMULATION_HZ {
        app.update();
    }
    for (i, id) in ids.into_iter().enumerate() {
        let p = app.world().get::<Position>(id).unwrap().0;
        assert_eq!(p.y > 1.9, i < 2, "case {i}: {p:?}");
    }
}

// Seed from the restored leaf so entering a room is silent. Scripts and
// wave completion can both change a gate during the same simulation tick.
#[derive(Component)]
pub(super) struct Shutter(pub(super) bool);

pub(super) fn shutter_sounds(
    room: Res<Room>,
    mut shutters: Query<(&Prop, &Position, &mut Shutter)>,
    mut cues: MessageWriter<SpatialCue>,
) {
    for (prop, position, mut previous) in &mut shutters {
        let door = &room.objects[prop.0];
        if door.enabled == previous.0 {
            continue;
        }
        previous.0 = door.enabled;
        let (sample, default_sound) = if door.enabled {
            (&door.open_sound, "metal_door_open")
        } else {
            (&door.close_sound, "metal_door_close")
        };
        sound_at(
            &mut cues,
            position.0,
            if sample.is_empty() {
                default_sound
            } else {
                sample
            },
            1.,
        );
    }
}

pub(super) fn retire_prizes(room: &mut Room) {
    let Some(trial) = &room.trial else { return };
    for (index, obj) in room.objects.iter_mut().enumerate() {
        let goal = trial.goals.contains(&index);
        if obj.prize && obj.kind == Kind::Container {
            obj.take_loot();
            // Replaying a trial can still require opening its empty goal safe.
            if trial.closed || !goal {
                obj.opened = true;
                obj.interactive = false;
            }
        } else if goal {
            obj.contents.clear();
        } else {
            obj.contents
                .retain(|item| !matches!(item.origin, LootOrigin::TrialDelivery));
        }
    }
}

pub(super) fn prepare(room: &mut Room, triggers: &BTreeSet<String>) {
    let Some(trial) = &room.trial else { return };
    let claimed = triggers.contains(&format!("prob_{}", trial.id));
    for prize in room.objects.iter_mut().filter(|o| o.prize) {
        prize.clear_security();
        prize.interactive = trial.prize_active && !prize.opened;
    }
    for door in &mut room.objects {
        if door.kind == Kind::Backtrack && (trial.sealed || door.uid != "begin") {
            door.enabled = false;
            door.interactive = false;
        }
    }
    if claimed {
        retire_prizes(room);
    }
}

/// Probation.activateProb hides both the entrance and the far exit.
pub(super) fn activate(room: &mut Room) {
    for door in &mut room.objects {
        if door.kind == Kind::Backtrack {
            door.enabled = false;
            door.interactive = false;
        }
    }
}

/// A local victory releases the exits and runs the room script. Only the
/// first victory across all instances of this trial pays the prizes.
pub(super) fn check(
    room: &mut Room,
    journey: &mut Journey,
    index: usize,
    focus: Option<&mut Focus>,
    props: &interaction::Props,
    sound: &mut MessageWriter<SpatialCue>,
    commands: &mut Commands,
) {
    let Some(trial) = &mut room.trial else {
        return;
    };
    if trial.closed {
        return;
    }
    if !trial.waves.is_empty() {
        if !waves::cleared(trial, &room.objects, index, props) {
            return;
        }
    } else if !trial.goals.contains(&index) {
        return;
    }
    // A group includes the descendants registered by the current death.
    // Commands may not have spawned them yet. A living active entity's
    // HP always wins over its dormant definition, including simultaneous hits.
    for &goal in &trial.goals {
        let object = &room.objects[goal];
        match object.kind {
            Kind::Creature => {
                let active = props.iter().find_map(|(_, body, _)| {
                    (body.prop.0 == goal).then_some(body.health).flatten()
                });
                if active.map_or(object.summoned && object.hp > 0., Health::alive) {
                    return;
                }
            }
            Kind::Container | Kind::Terminal if !object.prize && !object.has_loot() => {}
            _ if object.opened => {}
            _ => return,
        }
    }
    trial.closed = true;
    let first = journey
        .campaign
        .write()
        .triggers
        .insert(format!("prob_{}", trial.id));
    if let Some(focus) = focus {
        focus.notify("info/closeProb").name = Some(format!("map/{}", trial.id));
    }
    sound_at(sound, room.objects[index].center.into(), "quest_ok", 1.);
    for (entity, body, _) in props {
        let object = &mut room.objects[body.prop.0];
        if object.kind == Kind::Backtrack && !object.enabled {
            object.enabled = true;
            object.interactive = true;
            commands.write_message(RemoteUnlock(entity));
        } else if object.prize
            && !trial.prize_active
            && (object.kind == Kind::Door || first && !object.opened)
        {
            object.remote_unlock(Some(entity), commands);
        }
    }
    if let Some(script) = &trial.completion_script {
        commands.write_message(StoryRequest::Script {
            id: script.clone(),
            owner: String::new(),
        });
    }
    room.release_trial_abilities();
}

/// Settle only what remains in the room. A save credits copies of the
/// inventory, counters and random stream without emitting pickup events.
pub(super) fn settle<'a>(
    room: &Room,
    floor: impl Iterator<Item = &'a Drop>,
    mut collector: loot::Collector,
    (bag, now): (&mut Inventory, std::time::Duration),
    (land, scale): (&crate::room::Region, (f32, f32)),
    (limits, flags): (
        &mut std::collections::BTreeMap<String, u32>,
        &mut BTreeSet<String>,
    ),
    mut receive: impl FnMut(ItemTaken),
) -> (u32, Vec<String>) {
    let mut prizes: Vec<_> = floor.filter(|drop| drop.prize).collect();
    prizes.sort_unstable_by_key(|drop| drop.stack);
    // Roll all chests against the original inventory, then credit loose
    // prizes in spawn order before the newly generated ones.
    let mut unopened = Vec::new();
    let xp = collector.rolls.unopened_prizes(
        room,
        scale,
        limits,
        collector.data,
        loot::Opener {
            catalog: collector.catalog,
            stats: collector.stats,
            bag,
        },
        &mut unopened,
    );
    let mut scripts = Vec::new();
    let mut focus = Focus::default();
    for drop in prizes.into_iter().chain(&unopened) {
        let id = drop.item(collector.catalog);
        let taken = collector
            .credit(drop, id, bag, now, &mut focus, false)
            .expect("collectible trial prize");
        receive(taken);
        if let LootOrigin::Limited(name) = &drop.origin {
            journey::record_limited_pickup(flags, name);
        }
        if let Some(actions) = events::take_effects(land, &room.region, &drop.id, flags) {
            for effect in actions {
                if let crate::room::Effect::Script(id) = effect {
                    scripts.push(id.clone());
                }
            }
        }
    }
    (xp, scripts)
}

impl Journey {
    pub(super) fn trial_scale(&self, room: &Room, data: &PipData) -> Option<(f32, f32)> {
        room.cleared_trial()
            .then(|| (self.room_difficulty(room, data), self.land.loot_limit()))
    }

    pub(super) fn claim_trial<'a>(
        &mut self,
        room: &Room,
        floor: impl Iterator<Item = &'a Drop>,
        (catalog, data, rolls): (&Catalog, &PipData, &mut LootRolls),
        (owner, bag, stats): (PlayerId, &mut Inventory, &Vitals),
        now: std::time::Duration,
        commands: &mut Commands,
        feet: Vec2,
    ) {
        let Some(scale) = self.trial_scale(room, data) else {
            return;
        };
        let campaign = &mut *self.campaign.write();
        let (xp, scripts) = settle(
            room,
            floor,
            loot::Collector {
                owner,
                rolls,
                data,
                catalog,
                stats,
                feet,
            },
            (bag, now),
            (&self.land.region, scale),
            (&mut campaign.book_drops, &mut campaign.triggers),
            |item| {
                commands.write_message(item);
            },
        );
        if xp > 0 {
            commands.write_message(Experience {
                amount: xp,
                center: None,
            });
        }
        resume_scripts(commands, scripts);
    }
}

pub(super) fn resume_scripts(commands: &mut Commands, scripts: Vec<String>) {
    for id in scripts {
        commands.write_message(StoryRequest::Script {
            id,
            owner: String::new(),
        });
    }
}

impl Room {
    pub(super) fn cleared_trial(&self) -> bool {
        self.trial.as_ref().is_some_and(|trial| trial.closed)
    }

    // Crossing and saving both leave unclaimed prizes in an unfinished trial.
    pub(super) fn keeps_drop(&self, drop: &Drop) -> bool {
        !drop.prize || !self.cleared_trial()
    }

    // The player can start another attempt after taking or handing in the
    // side item. No separate permanent pickup flag is needed.
    pub(super) fn prepare_deliveries(
        &mut self,
        journey: &Journey,
        bag: &Inventory,
        catalog: &Catalog,
        data: &PipData,
    ) {
        if self.trial.is_none() {
            return;
        }
        for object in &mut self.objects {
            object.contents.retain(|slot| {
                if !matches!(slot.origin, LootOrigin::TrialDelivery) {
                    return true;
                }
                let id = catalog
                    .find(slot.kind, &slot.id, slot.variant)
                    .expect("validated delivery");
                bag.quantity(id) == 0
                    && !data.quests.iter().flat_map(|q| &q.stages).any(|s| {
                        s.pay.is_some()
                            && s.collection_item() == Some(&slot.id)
                            && s.done(&journey.campaign.read())
                    })
            });
        }
    }
}

#[cfg(test)]
pub(super) fn trial_world(game: &crate::content::Pack, room: Room, journey: Journey) -> World {
    let mut world = World::new();
    // Powered rooms can queue a circuit notice before spawning the player.
    world.init_resource::<Messages<Trigger>>();
    spawn_environment(&mut world.commands(), &room, &journey, default());
    events::init_switch_world(&mut world, game, room, Vec2::ZERO);
    world.init_resource::<Messages<RemoteUnlock>>();
    world.init_resource::<Messages<Cue>>();
    world.insert_resource(journey);
    world.flush();
    world
}

#[cfg(test)]
fn defeat(world: &mut World, index: usize, killed: impl Fn(usize) -> bool) {
    use bevy::ecs::system::RunSystemOnce;
    for (prop, mut hp) in world.query::<(&Prop, &mut Health)>().iter_mut(world) {
        if killed(prop.0) {
            hp.0 = 0.;
        }
    }
    world.write_message(Trigger::Destroy(index, PlayerId::HOST));
    world.run_system_once(events::resolve).unwrap();
}

#[test]
#[ignore = "requires compiled expedition libraries and vendor quests"]
fn first_clear_recovers_only_outstanding_trial_deliveries() {
    use bevy::ecs::system::RunSystemOnce;
    let game = crate::content::test_game();
    let (land, trial, id) = ("random_stable", "tech", "tool_oscilloscope");
    let template = &crate::content::LIBRARIES[land]
        .templates
        .iter()
        .find(|t| t.name == trial)
        .unwrap()
        .room;
    let side = template
        .objects
        .iter()
        .position(|o| o.contents.iter().any(|i| i.id == id))
        .unwrap();
    for (open, taken) in [(false, false), (true, false), (true, true)] {
        let mut room = template.clone();
        prepare(&mut room, &default());
        let goals = &room.trial.as_ref().unwrap().goals;
        let last = *goals.last().unwrap();
        for &goal in goals {
            room.objects[goal].opened = goal != last || room.objects[goal].kind != Kind::Button;
        }
        let mut world = trial_world(game, room, Journey::default());
        let item = world
            .resource::<Catalog>()
            .find(GoodKind::Item, id, 0)
            .unwrap();
        if open {
            world.resource_mut::<Room>().objects[side].clear_security();
            interaction::activate_trial_object(&mut world, side);
            if taken {
                interaction::take_trial_drop(&mut world, id);
                world.resource_mut::<Messages<ItemTaken>>().clear();
            }
        }
        world.write_message(Trigger::Use(last, PlayerId::HOST));
        world.run_system_once(events::resolve).unwrap();
        assert_eq!(
            world
                .query::<&Inventory>()
                .single(&world)
                .unwrap()
                .quantity(item),
            u32::from(taken)
        );
        world
            .run_system_once(
                |mut journey: ResMut<Journey>,
                 room: Res<Room>,
                 drops: Query<&Drop>,
                 catalog: Res<Catalog>,
                 data: Res<PipData>,
                 mut rolls: ResMut<LootRolls>,
                 mut player: crate::LocalActor<(&mut Inventory, &Vitals)>,
                 mut commands: Commands| {
                    let (bag, stats) = &mut *player;
                    journey.claim_trial(
                        &room,
                        drops.iter(),
                        (&catalog, &data, &mut rolls),
                        (crate::play::PlayerId::HOST, bag, stats),
                        default(),
                        &mut commands,
                        Vec2::ONE,
                    );
                },
            )
            .unwrap();
        let events = world.resource::<Messages<ItemTaken>>();
        let mut cursor = events.get_cursor();
        let mut deliveries = cursor.read(events).filter(|event| event.id == item);
        if !taken {
            assert_eq!(deliveries.next().unwrap().feet, Some(Vec2::ONE));
        }
        assert!(deliveries.next().is_none());
        assert_eq!(
            world
                .query::<&Inventory>()
                .single(&world)
                .unwrap()
                .quantity(item),
            1
        );
        let mut replay = template.clone();
        prepare(
            &mut replay,
            &world.resource::<Journey>().campaign.read().triggers,
        );
        assert!(replay.objects[side].pool.is_some());
        assert!(replay.objects[side].contents.iter().all(|i| i.id != id));
    }
}

#[test]
#[ignore = "requires compiled expedition libraries"]
fn trial_group_waits_for_last_resident_and_releases_rewards_once() {
    let game = crate::content::test_game();
    let base = crate::content::test_land("rbl");
    let pilots = base
        .rooms
        .values()
        .find(|r| r.trial.as_ref().is_some_and(|t| t.id == "bossencl"))
        .unwrap();
    let mut room = pilots.clone();
    prepare(&mut room, &default());
    let rule = room.trial.as_ref().unwrap();
    let flag = format!("prob_{}", rule.id);
    let goals = rule.goals.clone();
    let reward = room.objects.iter().position(|o| o.prize).unwrap();
    let exit = room
        .objects
        .iter()
        .position(|o| o.kind == Kind::Backtrack && !o.enabled)
        .unwrap();
    let mut world = trial_world(game, room, Journey::default());
    let last = *goals.last().unwrap();
    defeat(&mut world, goals[0], |i| goals.contains(&i) && i != last);
    assert!(!world.resource::<Room>().objects[reward].interactive);
    assert!(!world.resource::<Room>().objects[exit].enabled);
    defeat(&mut world, last, |i| i == last);
    assert!(
        world
            .resource::<Journey>()
            .campaign
            .read()
            .triggers
            .contains(&flag)
    );
    assert!(world.resource::<Room>().objects[exit].enabled);
    let safe = &world.resource::<Room>().objects[reward];
    assert!(safe.interactive && !safe.opened);
    interaction::activate_trial_object(&mut world, reward);
    defeat(&mut world, last, |i| i == last);
    assert!(!world.resource::<Room>().objects[reward].has_loot());
    assert!(world.query::<&Drop>().iter(&world).any(|drop| drop.prize));
}

#[test]
#[ignore = "requires the compiled camp and encounter prototypes"]
fn bloat_king_descendants_keep_the_trial_open_until_the_last_death() {
    use crate::creature::nest;

    let game = crate::content::test_game();
    let camp = crate::content::test_land("rbl");
    let (mut run, _) = Journey::enter(camp, None).unwrap();
    let key = run
        .land
        .region
        .rooms
        .iter()
        .find_map(|(key, room)| {
            room.trial
                .as_ref()
                .is_some_and(|t| t.id == "bloatking")
                .then_some(*key)
        })
        .unwrap();
    let mut arena = run.land.region.rooms.remove(&key).unwrap();
    let mut generation = arena.trial.as_ref().unwrap().goals.clone();
    assert_eq!(generation.len(), 1);
    let mut births = World::new();
    for form in ["bloat9", "bloat8", "bloat7"] {
        let first = arena.objects.len();
        for &parent in &generation {
            arena.objects[parent].hp = 0.;
            nest::divide(&mut arena, &run, &mut births.commands(), parent, || None);
        }
        let added = &arena.objects[first..];
        assert_eq!(added.len(), 2 * generation.len());
        assert!(
            added
                .iter()
                .all(|o| o.id == form && o.actor.as_ref().unwrap().guide.is_none())
        );
        generation = (first..arena.objects.len()).collect();
    }
    births.flush();
    assert_eq!(births.query::<&Health>().iter(&births).count(), 14);
    // The remaining seven descendants still belong to the original group.
    arena.objects[generation[0]].hp = 0.;
    let living: Vec<_> = arena
        .trial
        .as_ref()
        .unwrap()
        .goals
        .iter()
        .copied()
        .filter(|&i| arena.objects[i].hp > 0.)
        .collect();
    assert_eq!(living.len(), 7);
    let mut world = trial_world(game, arena, run);
    for (n, &i) in living.iter().enumerate() {
        defeat(&mut world, i, |slot| slot == i);
        assert_eq!(
            world.resource::<Room>().trial.as_ref().unwrap().closed,
            n + 1 == living.len()
        );
    }
}
