use super::*;

use crate::content::LIBRARIES;
use crate::play::{Health, Prop, spawn_environment};
use avian2d::prelude::Position;

fn staged_land(id: &str) -> (impl Fn() -> Region, &'static Catalog, &'static PipData) {
    let (catalog, pip) = crate::content::inventory_tables();
    (move || crate::content::test_land(id), catalog, pip)
}

fn tutorial_region() -> Region {
    crate::content::test_game().decode("region").unwrap()
}

#[track_caller]
fn find_object(region: &Region, matches: impl Fn(&Object) -> bool) -> (RoomKey, usize) {
    region
        .rooms
        .iter()
        .find_map(|(&key, room)| room.objects.iter().position(&matches).map(|i| (key, i)))
        .expect("missing object in test region")
}

#[track_caller]
fn entry_save(base: &Region, journey: &Journey, room: &Room) -> JourneySave {
    JourneySave::snapshot_on_entry(base, journey, room, &Vision::default()).unwrap()
}

#[track_caller]
fn disk_copy<T: serde::Serialize + serde::de::DeserializeOwned>(save: &T) -> T {
    postcard::from_bytes(&postcard::to_allocvec(save).unwrap()).unwrap()
}

#[test]
#[ignore = "requires the compiled artillery base"]
fn nest_progress_survives_room_healing_and_a_save_roundtrip() {
    let region = crate::content::test_land("art");
    for id in ["eant", "ebloat"] {
        let (at, index) = find_object(&region, |obj| obj.id == id);
        let room = &region.rooms[&at];
        let base = &room.objects[index];
        let mut active = base.clone();
        let brood = Brood {
            spawned: 12,
            thresholds: 3,
            wait: Some(49),
        };
        active.actor.as_mut().unwrap().brood = brood;
        active.leave_alive(base.hp * 0.4, false);
        assert_eq!(active.hp, base.hp);
        let delta = ObjectChange::between(base, &active, PropState::from(&active)).unwrap();
        let mut loaded = room.clone();
        disk_copy(&delta).apply(&mut loaded, index).unwrap();
        assert_eq!(
            ObjectChange::brood(&loaded.objects[index]),
            Some(Brood {
                wait: None,
                ..brood
            })
        );
    }
}

#[test]
#[ignore = "requires the compiled camp challenges"]
fn camp_keeps_doors_and_claims_but_rebuilds_trial_interiors() {
    let (camp, catalog, pip) = staged_land("rbl");
    let mut base = camp();
    base.scale_land(16);
    let lobby = *base.trial_origins.values().next().unwrap();
    let mut initial = camp();
    initial.scale_land(16);
    let (mut journey, mut room) = Journey::enter(initial, None).unwrap();
    let mut floor = journey.take_floor();
    let door = room
        .objects
        .iter()
        .position(|o| o.kind == Kind::Door && o.hp > 0.)
        .unwrap();
    room.objects[door].broken = true;
    room.objects[door].hp = 0.;
    let station = room
        .objects
        .iter()
        .position(|o| o.kind == Kind::Station && o.body && o.interactive)
        .unwrap();
    let authored = room.objects[station].center;
    room.objects[station].center[0] += 1.;
    room.objects[station].angle = 0.25;
    room.objects[station].interactive = false;
    journey.arrive_at(lobby, &mut room, &mut floor).unwrap();
    let training = room
        .objects
        .iter()
        .position(|o| o.kind == Kind::Training && o.body)
        .unwrap();
    let start = room.objects[training].center;
    room.objects[training].angle = 0.75;
    room.objects[training].center[0] += 2.;
    // Leave one challenge claimed and save while its arena is active.
    journey
        .campaign
        .write()
        .triggers
        .insert("prob_w_raiders".into());
    let arena = journey
        .land
        .region
        .trial_destination(lobby, "w_raiders")
        .unwrap();
    journey.arrive_at(arena, &mut room, &mut floor).unwrap();
    room.trial.as_mut().unwrap().closed = true;
    journey.land.loot_level = 3;
    let snapshot = JourneySave::snapshot(&base, &journey, &room, None, [], []).unwrap();
    let (restored, active, ..) = disk_copy(&snapshot).restore(camp(), catalog, pip).unwrap();
    assert_eq!(restored.scene.at, base.start);
    assert!(!active.objects[door].broken && active.objects[door].hp > 0.);
    let furniture = &active.objects[station];
    assert_eq!(furniture.center, authored);
    assert_eq!(furniture.angle, 0.);
    assert!(furniture.raised_rank.is_none() && !furniture.interactive);
    let dummy = &restored.land.region.rooms[&lobby].objects[training];
    assert_eq!((dummy.center, dummy.angle), (start, 0.));
    assert_eq!(restored.land.region.scaled_level, Some(16));
    assert_eq!(restored.land.loot_level, 3);
    assert!(restored.campaign.read().triggers.contains("prob_w_raiders"));
    let challenge = &restored.land.region.rooms[&arena];
    assert!(!challenge.trial.as_ref().unwrap().closed);
    assert!(challenge.objects.iter().any(|o| o.prize));
    assert!(
        challenge
            .objects
            .iter()
            .filter(|o| o.prize)
            .all(|o| !o.has_loot())
    );
}

#[test]
#[ignore = "requires the compiled camp and floor item definitions"]
fn surface_pickup_on_entry_is_a_single_saved_display_at_base() {
    let (camp, catalog, pip) = staged_land("rbl");
    let (mut journey, room) = Journey::enter(camp(), None).unwrap();
    let original = camp();
    let save = entry_save(&original, &journey, &room);
    let initial = journey.take_floor();
    assert!(journey.take_floor().is_empty());
    let (mut loaded, _, _, restored) = save.restore(original, catalog, pip).unwrap();
    assert!(loaded.take_floor().is_empty());
    for items in [&initial, &restored] {
        let [fan] = items.as_slice() else {
            panic!("expected one display fan")
        };
        assert_eq!(fan.id, "fan");
        assert!(!fan.selectable() && !fan.available_for_lift());
        assert_eq!(fan.velocity, Vec2::ZERO);
    }
}

#[test]
fn rolled_locks_keep_their_challenge_after_unlocking() {
    let base = Lock {
        kind: 1,
        level: 1,
        initial: 1,
        mastery: 0,
        base: 1.5,
        chance: 0.85,
        low: 0.4,
        difficulty: 0.,
        boost: false,
        health: 10.,
        attempts: -100,
        failures: FailedAttempts::default(),
        no_block: false,
        no_bypass: false,
    };
    let mut rng = fastrand::Rng::with_seed(15);
    let stats = crate::play::Vitals::new(Default::default());
    let mut outcomes = BTreeSet::new();
    for _ in 0..128 {
        let mut rolled = base.clone();
        rolled.generate(&mut rng);
        if !outcomes.insert(rolled.level) {
            continue;
        }
        let challenge = rolled.challenge();
        rolled.failures.record();
        let mut retry = base.clone();
        retry.restore(rolled.snapshot()).unwrap();
        if retry.level > 0 && retry.mastery == 0 {
            assert_eq!(retry.success_chance(&stats, retry.level), 0.55);
            retry.mastery = 1;
            assert_eq!(retry.success_chance(&stats, retry.level), 0.);
        }
        rolled.level = 0;
        let mut loaded = base.clone();
        loaded.restore(rolled.snapshot()).unwrap();
        assert_eq!((loaded.level, loaded.challenge()), (0, challenge));
    }
    assert_eq!(outcomes, BTreeSet::from([0, 1, 2]));
    let mut invalid = base.snapshot();
    invalid.initial = 9;
    assert!(base.clone().restore(invalid).is_err());
    let mut jammed = base.clone();
    jammed.level = 100;
    let mut restored = base;
    restored.restore(jammed.snapshot()).unwrap();
    assert_eq!(restored.level, 100);
}

#[test]
#[ignore = "requires the compiled terminal placements"]
fn terminal_alarm_replaces_lock_and_clears_to_normal_access() {
    let (room, index) = LIBRARIES["random_stable"]
        .templates
        .iter()
        .find_map(|template| {
            let i = template.room.objects.iter().position(|o| {
                o.kind == Kind::Terminal && o.lock.level > 0 && o.trap.is_some_and(|t| t.fixed)
            })?;
            Some((&template.room, i))
        })
        .unwrap();
    let original = &room.objects[index];
    let mut guarded = original.clone();
    guarded
        .trap
        .as_mut()
        .unwrap()
        .generate(&mut fastrand::Rng::with_seed(0));
    let alarm = guarded.active_trap().unwrap();
    assert!(alarm.alarm);
    let conflict = ObjectChange::between(original, &guarded, PropState::from(&guarded)).unwrap();
    assert!(conflict.apply(&mut room.clone(), index).is_err());
    guarded.select_terminal_security();
    let change = ObjectChange::between(original, &guarded, PropState::from(&guarded)).unwrap();
    let mut restored = room.clone();
    change.clone().apply(&mut restored, index).unwrap();
    assert_eq!(restored.objects[index].lock.level, 0);
    assert_eq!(
        restored.objects[index].active_trap().unwrap().level,
        alarm.level
    );
    assert_eq!(guarded.lock.level, 0);
    assert_eq!(guarded.challenge(), 2 * u32::from(alarm.initial));
    guarded.trap.as_mut().unwrap().level = 0;
    let cleared = ObjectChange::between(original, &guarded, PropState::from(&guarded)).unwrap();
    let mut restored = room.clone();
    cleared.apply(&mut restored, index).unwrap();
    let loaded = &restored.objects[index];
    assert!(loaded.active_trap().is_none() && loaded.lock.level == 0);
    let mut gated = room.clone();
    gated.objects[index].lock_key = "key_encl".into();
    assert!(change.apply(&mut gated, index).is_err());
    guarded.lock.clone_from(&original.lock);
    guarded.lock_key = "key_encl".into();
    guarded.select_terminal_security();
    gated.objects[index] = guarded;
    let keyed = &mut gated.objects[index];
    assert_eq!(keyed.lock_key, "key_encl");
    assert!(keyed.active_trap().is_none() && keyed.lock.level > 0);
}

#[test]
#[ignore = "requires the compiled tutorial and inventory"]
fn guarded_containers_keep_both_stages() {
    let (catalog, pip) = crate::content::inventory_tables();
    let base = tutorial_region();
    let (mut journey, home) = Journey::enter(tutorial_region(), None).unwrap();
    let mut expected = Vec::new();
    for (&key, room) in &mut journey.land.region.rooms {
        for (i, obj) in room.objects.iter_mut().enumerate() {
            let Some(t) = obj.trap.as_mut().filter(|t| t.fixed && t.active()) else {
                continue;
            };
            if expected.is_empty() {
                t.level = 0;
            } else {
                t.failures.record();
            }
            expected.push((key, i, t.flags(), t.failures, obj.lock.snapshot()));
        }
    }
    assert!(expected.len() >= 2);
    let save = entry_save(&base, &journey, &home);
    let saved = disk_copy(&save);
    let (loaded, ..) = saved.restore(base, catalog, pip).unwrap();
    for (key, i, flags, failures, lock) in expected {
        let obj = &loaded.land.region.rooms[&key].objects[i];
        assert_eq!(obj.trap.unwrap().flags(), flags);
        assert_eq!(obj.trap.unwrap().failures, failures);
        assert_eq!(obj.lock.snapshot(), lock);
    }
}

#[test]
#[ignore = "requires the compiled tutorial"]
fn only_loading_restores_the_pit_crate_and_closes_the_timed_door() {
    let (catalog, pip) = crate::content::inventory_tables();
    let mut base = tutorial_region();
    let (mut journey, home) = Journey::enter(tutorial_region(), None).unwrap();
    let (key, door, cargo) = journey
        .land
        .region
        .rooms
        .iter()
        .find_map(|(&key, room)| {
            let door = room
                .objects
                .iter()
                .position(|o| o.kind == Kind::Door && o.enabled && !o.broken && !o.opened)?;
            let cargo = room
                .objects
                .iter()
                .position(|o| o.kind != Kind::Container && o.has_body() && o.spawns_entity())?;
            Some((key, door, cargo))
        })
        .unwrap();
    base.rooms.get_mut(&key).unwrap().objects[door].auto_close = 1.;
    let cargo_interactive = !base.rooms[&key].objects[cargo].interactive;
    let room = journey.land.region.rooms.get_mut(&key).unwrap();
    room.objects[door].auto_close = 1.;
    room.set_door(door, true);
    let center = room.objects[door].center;
    room.objects[cargo].remember_position(center);
    room.objects[cargo].interactive = cargo_interactive;
    room.objects[cargo].fall_in_pit();
    assert!(!room.objects[cargo].spawns_entity());
    let save = entry_save(&base, &journey, &home);
    let mut visit = tutorial_region();
    visit.rooms.get_mut(&key).unwrap().objects[door].auto_close = 1.;
    let (revisited, ..) = save.clone().resume_visit(visit, catalog, pip).unwrap();
    assert!(!revisited.land.region.rooms[&key].objects[cargo].spawns_entity());
    let saved = disk_copy(&save);
    assert!(saved.pits.is_empty());
    let authored = base.rooms[&key].objects[cargo].center;
    let (loaded, _, _, _) = saved.restore(base, catalog, pip).unwrap();
    let room = &loaded.land.region.rooms[&key];
    assert_eq!(room.objects[cargo].center, authored);
    assert!(room.objects[cargo].spawns_entity());
    assert_eq!(room.objects[cargo].interactive, cargo_interactive);
    assert!(!room.objects[door].opened);
}

#[test]
#[ignore = "requires the compiled tutorial and inventory"]
fn fixed_map_rebuilds_terrain_and_both_spent_and_disarmed_charges() {
    let (catalog, pip) = crate::content::inventory_tables();
    let base = tutorial_region();
    let (mut journey, home) = Journey::enter(tutorial_region(), None).unwrap();
    let (site, source) = find_object(&base, |o| o.terrain.is_some());
    let room = journey.land.region.rooms.get_mut(&site).unwrap();
    assert!(room.objects[source].hp > 0.);
    let salvaged = room
        .objects
        .iter()
        .enumerate()
        .find(|(i, o)| *i != source && o.terrain.is_some())
        .unwrap()
        .0;
    for i in [source, salvaged] {
        let charge = &mut room.objects[i];
        charge.broken = true;
        charge.enabled = false;
        charge.interactive = false;
        charge.sign = false;
    }
    let hole = room
        .tiles
        .iter()
        .position(|t| t.solid && t.hp > 0. && t.door.is_none())
        .unwrap();
    room.open_breach(hole);

    // The tutorial includes a living unit with reduced HP at its placement.
    let (at, index) = find_object(&base, |o| {
        o.kind == Kind::Creature && o.hp < base.encounters[&o.id].hp
    });
    let resident = &mut journey.land.region.rooms.get_mut(&at).unwrap().objects[index];
    let full = resident.hp;
    resident.hp *= 0.5;
    let mut sight = Vision::default();
    sight.enter(
        &journey.land.region.rooms[&site],
        site,
        &Player::new(Vec2::ONE),
    );
    sight.enter(
        &home,
        journey.scene.at,
        &Player::new(home.spawn_point().unwrap()),
    );
    let save = JourneySave::snapshot_on_entry(&base, &journey, &home, &sight).unwrap();
    let (visiting, _, sight, _) = save
        .clone()
        .resume_visit(tutorial_region(), catalog, pip)
        .unwrap();
    let same_session = &visiting.land.region.rooms[&site];
    assert!(!same_session.tiles[hole].solid && same_session.tiles[hole].broken);
    assert!(same_session.objects[source].broken && same_session.objects[salvaged].broken);
    assert!(sight.snapshot(site).is_some());

    // An inactive land read from disk also goes through resume_visit when
    // approached from the map. Its old visibility must not survive the wall.
    let saved = disk_copy(&save);
    let (returned, _, sight, _) = saved
        .clone()
        .resume_visit(tutorial_region(), catalog, pip)
        .unwrap();
    assert!(returned.land.region.rooms[&site].tiles[hole].solid);
    assert!(!returned.land.region.rooms[&site].objects[source].broken);
    assert!(sight.snapshot(site).is_none());
    let (mut loaded, home, vision, _) = saved.restore(tutorial_region(), catalog, pip).unwrap();
    for i in [source, salvaged] {
        let charge = &loaded.land.region.rooms[&site].objects[i];
        assert!(!charge.broken && charge.enabled && charge.interactive);
    }
    assert!(loaded.land.region.rooms[&site].tiles[hole].solid);
    assert_eq!(loaded.scene.at, base.start);
    let resident = &mut loaded.land.region.rooms.get_mut(&at).unwrap().objects[index];

    assert_eq!(resident.hp, full);
    JourneySave::snapshot_on_entry(&base, &loaded, &home, &vision).unwrap();
}

#[test]
#[ignore = "requires the compiled tutorial"]
fn a_hint_target_is_a_partition_not_a_remotely_opened_door() {
    let (catalog, pip) = crate::content::inventory_tables();
    let (mut journey, home) = Journey::enter(tutorial_region(), None).unwrap();
    let key = [1, 0, 0];
    let room = journey.land.region.rooms.get_mut(&key).unwrap();
    let index = room
        .objects
        .iter()
        .position(|o| o.uid == "trSign2")
        .unwrap();
    let cell = room.objects[index].door_bounds().min;
    let hit = crate::breakable::WallHit {
        cell,
        damage: 100.,
        impulse: Vec2::ZERO,
        decal: 0,
        point: None,
        audible: false,
    };
    assert!(crate::breakable::apply_hit(room, &hit));
    let original = tutorial_region();
    let save = entry_save(&original, &journey, &home);
    let (visiting, ..) = save
        .clone()
        .resume_visit(tutorial_region(), catalog, pip)
        .unwrap();
    let room = &visiting.land.region.rooms[&key];
    assert!(room.objects[index].broken && !room.tile(cell.x, cell.y).solid);

    let saved = disk_copy(&save);
    let (mut loaded, ..) = saved.restore(original, catalog, pip).unwrap();
    let room = loaded.land.region.rooms.get_mut(&key).unwrap();
    let board = &room.objects[index];
    assert!(!board.broken && !board.opened && board.hp > 0.);
    assert!(room.tile(cell.x, cell.y).solid);
    assert!(crate::breakable::apply_hit(room, &hit));
}

#[test]
#[ignore = "requires the compiled raiders land"]
fn breached_doors_reopen_but_partitions_are_rebuilt_on_load() {
    let (base, catalog, pip) = staged_land("raiders");
    let (mut journey, mut home) = Journey::enter(base(), None).unwrap();
    let mut doors = BTreeSet::new();
    for room in journey.land.region.rooms.values_mut().chain([&mut home]) {
        for i in 0..room.objects.len() {
            let o = &mut room.objects[i];
            if o.kind == Kind::Door && o.hp > 0. && o.enabled && o.auto_close == 0. {
                doors.insert(o.code.clone());
                o.hp = 0.;
                o.broken = true;
                o.interactive = false;
                room.set_door(i, true);
            }
        }
    }
    assert!(!doors.is_empty());
    let original = base();
    let save = entry_save(&original, &journey, &home);
    let (loaded, home, ..) = save.restore(original, catalog, pip).unwrap();
    for room in loaded.land.region.rooms.values().chain([&home]) {
        for (i, o) in room.objects.iter().enumerate() {
            if !doors.remove(&o.code) {
                continue;
            }
            assert!(!o.broken && o.hp > 0., "{}", o.code);
            if o.interactive {
                assert!(o.opened && o.lock.level == 0, "{}", o.code);
            }
            if matches!(o.id.as_str(), "window1" | "septum") {
                assert!(!o.opened);
                let cell = o.door_bounds().min;
                assert_eq!(room.tile(cell.x, cell.y).door_index(), Some(i));
            }
        }
    }
    assert!(doors.is_empty());
}

#[test]
#[ignore = "requires the compiled tutorial and inventory"]
fn room_edges_and_fallen_boxes_keep_a_valid_checkpoint() {
    use crate::physics::Layer;
    use crate::play::{Depth, Focus, boxes};
    use avian2d::prelude::LinearVelocity;
    use bevy::ecs::system::RunSystemOnce;

    let (catalog, pip) = crate::content::test_game().test_inventory();
    let base = tutorial_region();
    let (mut journey, home) = Journey::enter(tutorial_region(), None).unwrap();
    journey.land.region.rooms.insert(journey.scene.at, home);
    let at = [2, 1, 0];
    journey.scene.at = at;
    assert!(journey.land.region.shafts.contains(&journey.scene.at));
    let mut room = journey.land.region.rooms.remove(&at).unwrap();
    let index = room.objects.iter().position(|o| o.body).unwrap();
    let object = &mut room.objects[index];
    let below = [2, 2, 0];
    object.remember_position([24., 3.]);
    object.raised_rank = Some(0);
    let mut world = World::new();
    spawn_environment(&mut world.commands(), &room, &journey, Default::default());
    world.flush();
    let entity = world
        .query::<ActiveProp>()
        .iter(&world)
        .find(|a| a.prop.0 == index)
        .unwrap()
        .entity;
    assert_eq!(world.get::<Depth>(entity).unwrap().0, 0);
    world.spawn((
        crate::play::Vitals::new(pip.physiology),
        crate::inventory::Inventory::default(),
        crate::motor::Player::new(Vec2::ZERO),
    ));
    world.init_resource::<crate::play::LootRolls>();
    world.init_resource::<bevy::prelude::Messages<crate::play::ItemTaken>>();
    world.init_resource::<bevy::prelude::Messages<crate::play::Trigger>>();
    world.insert_resource(catalog);
    world.insert_resource(pip);
    world.insert_resource(journey);
    world.insert_resource(room);
    *crate::local_mut::<Focus>(&mut world) = Focus {
        carried: Some(entity),
        ..Default::default()
    };
    world.entity_mut(entity).insert((
        Position::from_xy(24., 0.),
        LinearVelocity(Vec2::NEG_Y),
        Layer::carried(),
    ));
    world.run_system_once(boxes::room_edges).unwrap();
    assert!(world.get::<Position>(entity).unwrap().y > 0.);
    assert_eq!(world.get::<LinearVelocity>(entity).unwrap().y, 0.);
    assert_eq!(crate::local::<Focus>(&world).carried, Some(entity));
    crate::local_mut::<Focus>(&mut world).carried = None;
    world.entity_mut(entity).insert(Layer::Movable.layers());
    world.run_system_once(boxes::room_edges).unwrap();
    assert!(world.get::<Prop>(entity).is_some());
    world.entity_mut(entity).insert(LinearVelocity(Vec2::NEG_Y));
    world.run_system_once(boxes::room_edges).unwrap();
    assert!(world.get::<Prop>(entity).is_none());
    world.resource_scope(|world, mut journey: bevy::prelude::Mut<Journey>| {
        world.resource_scope(|world, mut current: bevy::prelude::Mut<Room>| {
            journey.deliver(Some(&mut current), &mut world.commands());
        });
    });
    world.flush();
    let mut props = world.query::<ActiveProp>();
    let room = world.resource::<Room>();
    assert!(!room.objects[index].spawns_entity());
    assert_eq!(room.objects[index].raised_rank, None);
    let save = JourneySave::snapshot(
        &base,
        world.resource::<Journey>(),
        room,
        Some(&Vision::default()),
        props.iter(&world),
        [],
    )
    .unwrap();
    let (loaded, current, vision, _) = save
        .restore(
            tutorial_region(),
            world.resource::<Catalog>(),
            world.resource::<PipData>(),
        )
        .unwrap();
    let restored = &loaded.land.region.rooms[&at].objects[index];
    assert!(restored.spawns_entity());
    assert_eq!(restored.center, base.rooms[&at].objects[index].center);
    assert_eq!(restored.raised_rank, None);
    assert!(loaded.land.traffic.origins.is_empty());
    assert_eq!(
        loaded.land.region.rooms[&below].objects.len(),
        base.rooms[&below].objects.len()
    );
    JourneySave::snapshot_on_entry(&base, &loaded, &current, &vision).unwrap();
}

#[test]
#[ignore = "requires compiled expedition libraries and inventory"]
fn trial_visit_keeps_latched_goals_and_power_but_expires_timed_switches() {
    let (catalog, pip) = crate::content::inventory_tables();
    let book = &LIBRARIES["random_plant"];
    let mut run = book.start(12, 2);
    run.seed = 17;
    for name in ["buttons1", "generator", "tower2"] {
        let plan = BTreeMap::from([([1, 0], name.to_owned())]);
        let build = || book.build_with_trials(&run, &plan).unwrap();
        let (mut journey, current) = Journey::enter(build(), None).unwrap();
        let key = [1, 0, 3];
        let room = journey.land.region.rooms.get_mut(&key).unwrap();
        let mut expected = Vec::new();
        for (i, o) in room.objects.iter_mut().enumerate() {
            if (o.kind == Kind::Button
                && (o.uid == "buttons1F1" || o.auto_close > 0. || o.id == "generat"))
                || o.kind == Kind::Platform
            {
                o.opened = true;
                expected.push((i, name != "tower2" && o.auto_close == 0.));
            }
            if o.uid == "genA1" {
                o.enabled = true;
            }
        }
        assert!(expected.len() >= 2);
        if name == "generator" {
            room.set_power(GridPower::On);
        }
        let original = build();
        let snapshot = entry_save(&original, &journey, &current);
        let (loaded, ..) = snapshot.resume_visit(original, catalog, pip).unwrap();
        let room = &loaded.land.region.rooms[&key];
        assert!(!room.trial.as_ref().unwrap().closed);
        for (index, pressed) in expected {
            assert_eq!(room.objects[index].opened, pressed, "{name} {index}");
        }
        if name == "generator" {
            assert_eq!(room.power(), Some(GridPower::On));
            assert!(room.objects.iter().any(|o| o.uid == "genA1" && o.enabled));
        }
    }
}

#[test]
#[ignore = "requires the compiled laser trial"]
fn a_destroyed_laser_can_still_send_its_door_command_after_a_map_visit() {
    let (catalog, pip) = crate::content::inventory_tables();
    let book = &LIBRARIES["random_stable"];
    let mut run = book.start(12, 2);
    run.seed = 17;
    let plan = BTreeMap::from([([0, 1], "lasertag".into())]);
    let build = || book.build_with_trials(&run, &plan).unwrap();
    let (mut journey, current) = Journey::enter(build(), None).unwrap();
    let key = [0, 1, 3];
    let room = journey.land.region.rooms.get_mut(&key).unwrap();
    let laser = room
        .objects
        .iter()
        .position(|o| o.device.is_some() && o.all_action == "open" && o.group == "d1")
        .unwrap();
    let origin = room.objects[laser].center.into();
    crate::play::devices::spent_device(
        &mut room.objects[laser],
        origin,
        pip,
        &mut fastrand::Rng::with_seed(17),
    );
    let pending = &mut journey.land.rooms.entry(key).or_default().motion.pending;
    crate::play::devices::activate_group(room, laser, |event| pending.push(event));
    assert!(matches!(pending[..], [Trigger::Use(i, _)] if i == laser));

    let original = build();
    let snapshot = entry_save(&original, &journey, &current);
    let (mut loaded, ..) = snapshot.resume_visit(original, catalog, pip).unwrap();
    let pending = loaded.take_residents(key).motion.pending;
    assert!(matches!(pending[..], [Trigger::Use(i, _)] if i == laser));
}

#[test]
#[ignore = "requires compiled expedition libraries and inventory"]
fn expedition_keeps_wall_damage_and_openings_during_a_live_visit() {
    use crate::breakable::{WallHit, apply_hit};

    let (catalog, pip) = crate::content::inventory_tables();
    let book = &LIBRARIES["random_plant"];
    let mut run = book.start(12, 2);
    run.seed = 17;
    let base = book.build(&run).unwrap();
    let (mut journey, mut here) = Journey::enter(book.build(&run).unwrap(), None).unwrap();
    let strike = |room: &mut Room, i: usize, damage| {
        let i = i as i32;
        let cell = bevy::prelude::ivec2(i % room.columns, i / room.columns);
        apply_hit(
            room,
            &WallHit {
                cell,
                damage,
                impulse: Vec2::ZERO,
                decal: 0,
                audible: false,
                point: None,
            },
        )
    };
    let mut wall = here
        .tiles
        .iter()
        .enumerate()
        .filter(|(_, t)| t.solid && t.door.is_none() && t.hp > t.threshold.ceil().max(1.))
        .map(|(i, _)| i);
    let hole = wall.next().unwrap();
    let crack = wall.next().unwrap();
    let hit = here.tiles[crack].threshold.ceil().max(1.);
    assert!(!strike(&mut here, crack, hit));
    let hp = here.tiles[crack].hp;
    assert_eq!(hp, base.rooms[&journey.scene.at].tiles[crack].hp - hit);
    assert!(strike(&mut here, hole, 1e6));

    // A door can be opened with one of its cells already weakened.
    let (&at, i) = journey
        .land
        .region
        .rooms
        .iter()
        .filter(|(_, room)| room.trial.is_none())
        .find_map(|(at, room)| {
            room.tiles
                .iter()
                .position(|t| t.door.is_some() && t.solid && t.hp > t.threshold.ceil().max(1.))
                .map(|i| (at, i))
        })
        .unwrap();
    let room = journey.land.region.rooms.get_mut(&at).unwrap();
    let door = room.tiles[i].door_index().unwrap();
    let hit = room.tiles[i].threshold.ceil().max(1.);
    assert!(!strike(room, i, hit));
    let door_hp = room.tiles[i].hp;
    assert_eq!(door_hp, base.rooms[&at].tiles[i].hp - hit);
    room.set_door(door, true);
    let saved = entry_save(&base, &journey, &here);
    let check = |map: &Journey, room: &Room| {
        let tile = room.tiles[hole];
        assert!(tile.broken && !tile.solid && tile.opacity == 0. && tile.hp == 0.);
        assert!(room.tiles[crack].solid && room.tiles[crack].hp == hp);
        assert_eq!(map.land.region.rooms[&at].tiles[i].hp, door_hp);
    };
    let (map, room, ..) = saved
        .resume_visit(book.build(&run).unwrap(), catalog, pip)
        .unwrap();
    check(&map, &room);
    let saved = entry_save(&base, &map, &room);
    let (map, room, ..) = saved.resume_visit(base, catalog, pip).unwrap();
    check(&map, &room);
}

#[test]
#[ignore = "requires compiled expedition libraries and inventory"]
fn unfinished_trial_restores_the_original_floor_and_water() {
    use crate::{
        breakable::{WallHit, apply_hit},
        play::events,
    };
    use bevy::ecs::system::RunSystemOnce;
    let game = crate::content::test_game();
    let (catalog, pip) = crate::content::inventory_tables();
    let book = &LIBRARIES["random_plant"];
    let mut run = book.start(12, 2);
    run.seed = 17;
    let plan = BTreeMap::from([([1, 0], "sliv".to_owned())]);
    let base = book.build_with_trials(&run, &plan).unwrap();
    let (mut journey, current) =
        Journey::enter(book.build_with_trials(&run, &plan).unwrap(), None).unwrap();
    let at = [1, 0, 3];
    let count = |room: &Room| room.tiles.iter().filter(|t| t.water).count();
    let vision = Vision::default();
    let room = journey.land.region.rooms.get_mut(&at).unwrap();
    let initial_water = count(room);
    assert!(initial_water > 0);
    let button = room
        .objects
        .iter()
        .position(|o| o.id == "detonator")
        .unwrap();
    let charge = room.objects.iter().position(|o| o.uid == "slivA2").unwrap();
    let rank = room.objects[charge].device.as_ref().unwrap().rank;
    let detonate = |room: &mut Room| {
        let control = &room.objects[button];
        assert!(control.interactive && control.enabled && !control.opened);
        assert_eq!(room.objects[charge].device.as_ref().unwrap().rank, rank);
        let mut world = events::switch_world(game, room.clone(), Vec2::ZERO);
        world.write_message(events::Trigger::Use(button, PlayerId::HOST));
        world.run_system_once(events::resolve).unwrap();
        *room = world.remove_resource::<Room>().unwrap();
        assert!(room.objects[charge].broken);
    };
    detonate(room);
    let breach = |room: &mut Room, x| {
        let cell = bevy::prelude::ivec2(x, room.rows - 1 - 22);
        assert!(apply_hit(
            room,
            &WallHit {
                impulse: bevy::prelude::Vec2::ZERO,
                decal: 9,
                audible: true,
                cell,
                point: None,
                damage: 1000.,
            }
        ));
    };
    breach(room, 7);
    room.advance_water(24.);
    assert!((1..initial_water).contains(&count(room)));
    room.set_power(GridPower::On);
    room.set_power(GridPower::Off);
    let saved = JourneySave::snapshot_on_entry(&base, &journey, &current, &vision).unwrap();
    let (mut loaded, home, sight, _) = saved
        .resume_visit(book.build_with_trials(&run, &plan).unwrap(), catalog, pip)
        .unwrap();
    let room = loaded.land.region.rooms.get_mut(&at).unwrap();
    assert!(!room.trial.as_ref().unwrap().closed);
    assert!(room.port_off && room.levit_off && room.pet_off);
    assert_eq!(room.power(), Some(GridPower::Off));
    assert_eq!(count(room), initial_water);
    detonate(room);
    breach(room, 7);
    for x in 23..=25 {
        breach(room, x);
    }
    room.advance_water(26.);
    assert_eq!(count(room), 0);
    room.trial.as_mut().unwrap().closed = true;
    let completed = JourneySave::snapshot_on_entry(&base, &loaded, &home, &sight).unwrap();
    let (again, ..) = completed.resume_visit(base, catalog, pip).unwrap();
    let finished = &again.land.region.rooms[&at];
    assert!(!finished.port_off && !finished.levit_off && !finished.pet_off);
    assert!(finished.objects[charge].broken);
    assert_eq!(count(finished), 0);
}

#[test]
#[ignore = "requires the compiled expedition library and inventory"]
fn factory_return_keeps_checkpoint_and_defeated_residents() {
    let (catalog, pip) = crate::content::inventory_tables();
    let book = &LIBRARIES["random_plant"];
    let mut run = book.start(100, 2);
    run.seed = 17;
    let base = || book.build(&run).unwrap();
    let (mut journey, mut room) = Journey::enter(base(), None).unwrap();
    let shoe = room
        .objects
        .iter_mut()
        .find(|o| o.kind == Kind::Bonus)
        .unwrap();
    shoe.opened = true;
    let collected = shoe.code.clone();
    journey.spotted(PlayerId::HOST, None);
    let checkpoint = journey.land.checkpoint.unwrap();
    let (at, index) = find_object(&journey.land.region, |o| {
        o.kind == Kind::Creature && o.hp > 0.
    });
    let mut floor = journey.take_floor();
    journey.arrive_at(at, &mut room, &mut floor).unwrap();
    let mut world = World::new();
    spawn_environment(&mut world.commands(), &room, &journey, Default::default());
    world.flush();
    let target = world
        .query::<ActiveProp>()
        .iter(&world)
        .find(|p| p.prop.0 == index)
        .unwrap()
        .entity;
    let full = world.get::<Health>(target).unwrap().0;
    for (health, expected) in [(full / 3., full), (0., 0.)] {
        world.get_mut::<Health>(target).unwrap().0 = health;
        let save = JourneySave::snapshot(
            &base(),
            &journey,
            &room,
            Some(&Vision::default()),
            world.query::<ActiveProp>().iter(&world),
            [],
        )
        .unwrap();
        let (returned, start, ..) = save.resume_visit(base(), catalog, pip).unwrap();
        assert_eq!(returned.land.checkpoint, Some(checkpoint));
        assert!(returned.discovered(&start.region));
        assert!(
            start
                .objects
                .iter()
                .any(|o| o.code == collected && o.opened)
        );
        let resident = &returned.land.region.rooms[&at].objects[index];
        assert_eq!(resident.code, room.objects[index].code);
        assert_eq!(resident.hp, expected);
    }
}

#[test]
#[ignore = "requires the compiled artillery base and inventory"]
fn wall_turrets_keep_detachment_power_and_death_across_native_saves() {
    use avian2d::dynamics::joints::joint_graph::JointGraph;
    use avian2d::prelude::Rotation;
    let (base, catalog, pip) = staged_land("art");
    let (mut journey, home) = Journey::enter(base(), None).unwrap();
    let key = [7, 0, 0];
    journey.land.region.rooms.insert(journey.scene.at, home);
    journey.scene.at = key;
    let mut room = journey.land.region.rooms.remove(&key).unwrap();
    let slots = |id: &str| -> [usize; 3] {
        room.objects
            .iter()
            .enumerate()
            .filter(|(_, obj)| obj.id == id)
            .map(|(i, _)| i)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap()
    };
    let [loose, offline, killed] = slots("turret2");
    let [pit, destroyed, ally] = slots("turret4");
    let rail = room.objects[loose].clone();
    let stop = Vec2::from(rail.center) + Vec2::from(rail.path.unwrap().delta);
    for i in [loose, pit, destroyed] {
        room.objects[i].detach_turret();
    }
    room.objects[pit].fall_in_pit();
    room.objects[offline].power_down_turret();
    for i in [loose, ally] {
        room.objects[i].actor.as_mut().unwrap().ai = "ally".into();
    }
    let mut world = World::new();
    world.init_resource::<JointGraph>();
    spawn_environment(&mut world.commands(), &room, &journey, Default::default());
    world.flush();
    let mut props = world.query::<ActiveProp>();
    let entities: BTreeMap<_, _> = props.iter(&world).map(|p| (p.prop.0, p.entity)).collect();
    for i in [killed, destroyed] {
        world.get_mut::<Health>(entities[&i]).unwrap().0 = 0.;
    }
    let off = &room.objects[offline];
    let end = Vec2::from(off.center) + Vec2::from(off.path.unwrap().delta);
    world.get_mut::<Position>(entities[&offline]).unwrap().0 = end;
    // Detaching exactly over a rail's stop must not require the removed rail.
    room.objects[loose].set_barrel_angle(0.);
    let obj = &room.objects[loose];
    let pose = PropState {
        center: stop.into(),
        ..PropState::from(obj)
    };
    let change = ObjectChange::between(&rail, obj, pose).unwrap();
    assert!(!change.at_stop);
    let mut original = base().rooms.remove(&key).unwrap();
    for (center, angle, barrel_angle) in [([-1., 1.], 0., 0.), (stop.into(), 0., f32::NAN)] {
        let mut bad = change.clone();
        bad.outcome = Outcome::Detached {
            center,
            angle,
            barrel_angle,
        };
        let mut recovered = original.clone();
        bad.apply(&mut recovered, loose).unwrap();
        let turret = &recovered.objects[loose];
        assert!(turret.severed() && turret.turret_sleeping());
        assert_eq!(turret.center, original.objects[loose].center);
    }
    change.apply(&mut original, loose).unwrap();
    assert_eq!(original.objects[loose].center, stop.to_array());
    // Restored masonry can intersect just the extended barrel.
    let cell = stop.y.floor() as i32 * original.columns + stop.x.floor() as i32 + 1;
    original.tiles[cell as usize].solid = true;
    assert!(original.turret_in_wall(&original.objects[loose]));
    original.settle_detached_turrets();
    let gun = &original.objects[loose];
    assert!(gun.severed() && gun.turret_sleeping() && gun.path.is_none());
    let position = Position::from_xy(16., 5.);
    let rotation = Rotation::radians(0.75);
    room.objects[loose].set_barrel_angle(-0.75);
    world
        .entity_mut(entities[&loose])
        .insert((position, rotation));
    let mut saved = JourneySave::snapshot(
        &base(),
        &journey,
        &room,
        Some(&Vision::default()),
        props.iter(&world),
        [],
    )
    .unwrap();
    // First load the active land, then save from the entrance and return
    // through the map. Neither path can rely on a cached combat controller.
    for revisit in [false, true] {
        let disk = disk_copy(&saved);
        let (loaded, here, vision, _) = if revisit {
            disk.resume_visit(base(), catalog, pip)
        } else {
            disk.restore(base(), catalog, pip)
        }
        .unwrap();
        let room = &loaded.land.region.rooms[&key];
        let gun = &room.objects[loose];
        assert!(gun.severed() && gun.turret_sleeping() && gun.reprogrammed());
        assert!(gun.path.is_none() && gun.has_body() && gun.turret_xp_claimed());
        assert_eq!(gun.center, position.0.to_array());
        assert_eq!(gun.angle, rotation.as_radians());
        assert_eq!(gun.barrel_angle(), -0.75);
        let off = &room.objects[offline];
        assert!(off.turret_sleeping() && !off.severed());
        assert!(off.path.is_some_and(|path| path.shuttle));
        assert!(room.objects[ally].reprogrammed() && !room.objects[ally].turret_sleeping());
        for i in [killed, destroyed, pit] {
            assert!(!room.objects[i].spawns_entity());
        }
        saved = JourneySave::snapshot_on_entry(&base(), &loaded, &here, &vision).unwrap();
    }
}

#[test]
#[ignore = "requires the compiled Enclave checkpoint"]
fn checkpoint_sentries_keep_their_switched_allegiance() {
    let mut post = crate::content::test_land("post");
    let room = post.rooms.get_mut(&[1, 0, 0]).unwrap();
    for uid in ["postE1", "postE2"] {
        let index = room.objects.iter().position(|obj| obj.uid == uid).unwrap();
        let base = &room.objects[index];
        assert!(base.actor.as_ref().unwrap().player_guard);
        let mut hostile = base.clone();
        hostile.actor.as_mut().unwrap().player_guard = false;
        let delta = ObjectChange::between(base, &hostile, PropState::from(&hostile)).unwrap();
        delta.apply(room, index).unwrap();
        assert!(!room.objects[index].actor.as_ref().unwrap().player_guard);
    }
}

#[test]
#[ignore = "requires the compiled Enclave expedition"]
fn checkpoint_security_and_return_vial_share_no_active_state() {
    let book = &LIBRARIES["random_encl"];
    let mut run = book.start(27, 0);
    run.seed = 17;
    let mut region = book.build(&run).unwrap();
    let room = region.rooms.get_mut(&region.start).unwrap();
    let index = room
        .objects
        .iter()
        .position(|o| o.kind == Kind::Checkpoint)
        .unwrap();
    let plain = room.objects[index].clone();
    assert!(plain.trap.is_none() && plain.lock.level == 0);
    for n in 1..=5 {
        let profile = &book.encounters[&format!("checkpoint{n}")];
        let mut base = plain.clone();
        base.lock.clone_from(&profile.lock);
        base.trap = profile.trap;
        if let Some(trap) = &mut base.trap {
            trap.difficulty = run.difficulty;
            let mut armed = base.clone();
            let guard = armed.trap.as_mut().unwrap();
            // A rank of four occupies the same bit as a used return vial.
            guard.initial = 4;
            guard.level = 4;
            guard.alarm = guard.alarm_chance == 1.;
            room.objects[index] = base.clone();
            ObjectChange::between(&base, &armed, PropState::from(&armed))
                .unwrap()
                .apply(room, index)
                .unwrap();
            assert!(!room.objects[index].triggered);
            assert_eq!(room.objects[index].active_trap().unwrap().level, 4);
        }
        let mut open = base.clone();
        open.lock.level = 0;
        open.trap = None;
        open.opened = true;
        open.interactive = false;
        for used in [false, true] {
            open.triggered = used;
            room.objects[index] = base.clone();
            ObjectChange::between(&base, &open, PropState::from(&open))
                .unwrap()
                .apply(room, index)
                .unwrap();
            let loaded = &room.objects[index];
            assert!(loaded.opened && loaded.trap.is_none() && loaded.lock.level == 0);
            assert_eq!(loaded.triggered, used);
        }
    }
}

#[test]
#[ignore = "requires the compiled room doors"]
fn initially_open_doors_disarm_after_rolling_security() {
    let mut region = tutorial_region();
    let (key, index) = find_object(&region, |o| {
        o.kind == Kind::Door && o.lock.kind == 1 && o.enabled
    });
    let room = region.rooms.get_mut(&key).unwrap();
    room.set_door(index, true);
    let door = &mut room.objects[index];
    door.lock.base = 1.;
    door.lock.chance = 1.;
    door.lock.low = 0.;
    door.trap = Some(Trap::mine(3));
    let (journey, entry) = Journey::enter(region, None).unwrap();
    let room = journey.land.region.rooms.get(&key).unwrap_or(&entry);
    let door = &room.objects[index];
    assert!(door.opened && door.lock.initial > 0);
    assert_eq!(door.lock.level, 0);
    assert!(door.active_trap().is_none());
}

#[test]
#[ignore = "requires the compiled room doors"]
fn a_pushed_door_changes_the_passage_without_saving_an_unlock() {
    use crate::play::{SpatialCue, interaction::push_door};
    use bevy::{ecs::system::RunSystemOnce, prelude::*};

    let mut region = tutorial_region();
    let (key, index) = find_object(&region, |o| {
        o.kind == Kind::Door && o.enabled && o.interactive && !o.broken && !o.opened
    });
    let mut room = region.rooms.remove(&key).unwrap();
    let door = &mut room.objects[index];
    door.lock.level = 1;
    door.trap = Some(Trap::mine(3));
    let at = door.door_bounds().min;
    let mut world = World::new();
    world.init_resource::<Messages<SpatialCue>>();
    world.insert_resource(room);
    let entity = world.spawn_empty().id();
    let push = move |mut room: ResMut<Room>,
                     mut commands: Commands,
                     mut spatial: MessageWriter<SpatialCue>| {
        push_door(&mut room, index, entity, &mut commands, &mut spatial);
    };
    world.run_system_once(push).unwrap();
    assert!(!world.resource::<Room>().objects[index].opened);
    world.resource_mut::<Room>().objects[index].lock.level = 0;
    let base = world.resource::<Room>().objects[index].clone();
    world.run_system_once(push).unwrap();
    let room = world.resource::<Room>();
    assert!(room.objects[index].pushed_open);
    assert!(
        world
            .get::<avian2d::prelude::ColliderDisabled>(entity)
            .is_some()
    );
    assert!(!room.tile(at.x, at.y).solid);
    let current = &room.objects[index];
    assert!(current.opened);
    assert_eq!(current.trap.as_ref().unwrap().level, 3);
    assert!(ObjectChange::between(&base, current, PropState::from(current)).is_none());
    let mut room = world.resource_mut::<Room>();
    crate::play::events::clear_transient_switches(&mut room);
    assert!(room.objects[index].opened);
    room.set_door(index, true);
    assert!(!room.objects[index].pushed_open);
    assert_eq!(room.objects[index].trap.as_ref().unwrap().level, 0);
}

#[test]
#[ignore = "requires compiled raider prototypes"]
fn summoned_elites_keep_their_name_and_unique_weapon_outline() {
    let prototypes = crate::content::test_land("raiders").encounters;
    let mut room = crate::creature::tests::arena();
    room.template = Some(room.name.clone());
    let arrival = |slot| {
        let mut unit = prototypes["slaver2"].clone();
        unit.code = format!("gate/slaver2/{slot}");
        unit.summoned = true;
        room.prepare_arrival(&mut unit, 10.);
        unit
    };
    let (slot, mut unit) = (0..2048)
        .map(|slot| (slot, arrival(slot)))
        .find(|(_, obj)| obj.hero_type() == 1)
        .unwrap();
    let actor = unit.actor.as_mut().unwrap();
    let mut rng = fastrand::Rng::with_seed(6);
    for _ in 0..256 {
        actor.choose_gear(&mut rng);
        if actor
            .equipped
            .as_ref()
            .is_some_and(|g| g.id == "spear" && g.variant == 1)
        {
            break;
        }
    }
    let id = actor.gear_code().unwrap();
    assert_eq!(id, "spear^1");
    let mut restored = arrival(slot);
    assert_eq!(unit.label, restored.label);
    assert!(unit.label.starts_with("elite_"));
    assert_eq!(unit.hp, restored.hp);
    let actor = restored.actor.as_mut().unwrap();
    let unique = actor.saved_gear(&id).unwrap().unwrap();
    let plain = actor.saved_gear("spear").unwrap().unwrap();
    assert_eq!(unique.variant, 1);
    assert_ne!(unique.size, plain.size);
    assert!(actor.saved_gear("spear^2").is_err());
    actor.hero = 0;
    assert!(actor.saved_gear(&id).is_err());
    actor.equipped = None;
    assert_eq!(actor.gear_code().as_deref(), Some(""));
    actor.gear.clear();
    assert_eq!(actor.gear_code(), None);
}

#[test]
#[ignore = "requires the compiled Falls Springs region and inventory"]
fn raiders_devices_and_rolled_equipment_survive_reload() {
    let (base, catalog, pip) = staged_land("raiders");
    let (mut journey, mut home) = Journey::enter(base(), None).unwrap();
    for room in journey.land.region.rooms.values_mut().chain([&mut home]) {
        for obj in &mut room.objects {
            if let Some(device) = &obj.device {
                obj.revealed = true;
                obj.interactive = false;
                if device.kind == crate::room::DeviceKind::Burst {
                    obj.enabled = false;
                    obj.take_loot();
                }
            }
        }
    }
    // Leave an unlocked, reclosed door and a living reinforcement behind.
    // The gate's level also limits the equipment choices on reload.
    let at = [1, 1, 0];
    let mut unit = journey.land.region.encounters["slaver2"].clone();
    let room = journey.land.region.rooms.get_mut(&at).unwrap();
    let door = room
        .objects
        .iter()
        .position(|o| o.kind == Kind::Door && o.lock.level > 0)
        .unwrap();
    room.set_door(door, true);
    room.set_door(door, false);
    let (gate, rule) = room
        .objects
        .iter()
        .find_map(|o| Some((o, o.reinforcement.as_deref()?)))
        .unwrap();
    let difficulty = rule.difficulty;
    rule.spawn(room, gate, 0, &mut unit, &mut fastrand::Rng::with_seed(17));
    assert!(unit.actor.as_ref().unwrap().equipped.is_some());
    // The reinforcement crossed into the current room. Reload should bring
    // it back alive with its rolled weapon and leave no copy in this room.
    let origin = (at, room.objects.len());
    room.objects.push(unit.clone());
    room.objects[origin.1].placement = BodyPlacement::Fallen;
    room.objects[origin.1].enabled = false;
    let visitor = journey
        .land
        .traffic
        .install(&mut home, journey.scene.at, origin, unit);
    let original = base();
    let save = entry_save(&original, &journey, &home);
    let save = disk_copy(&save);
    let (loaded, returned, ..) = save.restore(original, catalog, pip).unwrap();
    let restored_room = &loaded.land.region.rooms[&at];
    assert!(!restored_room.objects[door].opened);
    assert_eq!(restored_room.objects[door].lock.level, 0);
    let reinforcement = &restored_room.objects[origin.1];
    assert!(reinforcement.spawns_entity());
    let actor = reinforcement.actor.as_ref().unwrap();
    assert_eq!(actor.difficulty, difficulty);
    assert!(
        actor
            .gear
            .iter()
            .all(|choice| choice.difficulty <= actor.difficulty)
    );
    let from = journey
        .land
        .region
        .rooms
        .values()
        .map(|r| r.objects.as_slice())
        .chain([&home.objects[..visitor]]);
    let to = loaded.land.region.rooms.values().chain([&returned]);
    for (a, b) in from.zip(to) {
        assert_eq!(a.len(), b.objects.len());
        for (original, restored) in a.iter().zip(&b.objects) {
            let gear = |o: &Object| {
                o.actor
                    .as_ref()?
                    .equipped
                    .as_ref()
                    .map(|g| (g.id.clone(), g.variant))
            };
            assert_eq!(original.id, restored.id);
            assert_eq!(original.code, restored.code);
            assert_eq!(gear(original), gear(restored));
            if original.device.is_some() {
                assert_eq!(Interaction::from(original), Interaction::from(restored));
            }
        }
    }
}

#[test]
#[ignore = "requires the compiled ministry, creatures and inventory"]
fn checkpoint_keeps_reforming_ghouls_pending_in_their_original_slots() {
    use crate::creature::{Brain, Death, tests::arena};

    let (catalog, pip) = crate::content::inventory_tables();
    let ministry = crate::content::test_land("minst");
    let data = &crate::content::CREATURES;
    let mut spawn = ministry.rooms[&ministry.start]
        .objects
        .iter()
        .find(|o| o.kind == Kind::Spawn)
        .unwrap()
        .clone();
    spawn.center = [2., 1.];
    let mut ghoul = ministry.encounters["zombie9"].clone();
    ghoul.enabled = true;
    ghoul.code = "ghoul".into();
    ghoul.center = [4., 2.];
    let mut dead = ghoul.clone();
    dead.code = "defeated".into();
    let mut room = arena();
    room.name = "home".into();
    room.region = "minst".into();
    room.objects = vec![spawn, ghoul, dead];
    let mut source = room.clone();
    source.name = "source".into();
    let (here, away) = ([0, 0, 0], [1, 0, 0]);
    let base = || Region {
        start: here,
        rooms: [(here, room.clone()), (away, source.clone())].into(),
        ..Default::default()
    };
    let (mut journey, current) = Journey::enter(base(), None).unwrap();
    journey.land.region.rooms.insert(here, current);
    let mut world = World::new();
    for key in [here, away] {
        let mut brain = Brain::default();
        let (body, position, resistance) = Death::Physical
            .body_parts(Vec2::new(4., 1.), &data.entries["zombie9"], &mut brain, 0.)
            .unwrap();
        assert!(body.reforming());
        let room = journey.land.region.rooms.get_mut(&key).unwrap();
        room.objects[2].remember_health(0.);
        if key == here {
            room.objects[1].remember_corpse();
            journey
                .land
                .rooms
                .entry(here)
                .or_default()
                .motion
                .keep_body(Prop(1), position, brain, resistance, body);
        } else {
            let unit = crate::play::journey::SleepingCreature {
                position,
                health: Health(0.),
                brain,
                resistance,
                exposure: None,
            };
            journey
                .land
                .traffic
                .send(room, (away, 1), here, position.0, unit, Some(body));
        }
    }
    journey.deliver(None, &mut world.commands());
    let vision = Vision::default();
    let cached = JourneySave::snapshot_dormant(&base(), &journey, &vision).unwrap();
    let current = journey.land.region.rooms.remove(&here).unwrap();
    let mut cache = journey.land.rooms.remove(&here).unwrap();
    cache.motion.restore_bodies(&mut world.commands(), &current);
    world.flush();
    assert_eq!(world.query::<ActiveProp>().iter(&world).count(), 2);
    let live = JourneySave::snapshot(
        &base(),
        &journey,
        &current,
        Some(&vision),
        world.query::<ActiveProp>().iter(&world),
        [],
    )
    .unwrap();
    for save in [cached, live] {
        let saved = disk_copy(&save);
        let (loaded, home, ..) = saved.restore(base(), catalog, pip).unwrap();
        for room in [&home, &loaded.land.region.rooms[&away]] {
            assert_eq!(room.objects.len(), 3);
            assert!(room.objects[1].spawns_entity());
            assert!(!room.objects[2].spawns_entity());
        }
    }
}

#[test]
#[ignore = "requires the compiled ministry and inventory"]
fn ministry_fixed_residents_keep_their_bodies_and_scaled_health_on_reload() {
    let (base, catalog, pip) = staged_land("minst");
    let (mut journey, home) = Journey::enter(base(), None).unwrap();
    let prototype = &journey.land.region.encounters["zombie9"];
    let (at, index) = find_object(&journey.land.region, |obj| {
        obj.actor
            .as_ref()
            .is_some_and(|actor| actor.ai == "ambush" && actor.variants.contains(&prototype.id))
    });
    // Exercise the rare form regardless of this run's other draws.
    let resident = &mut journey.land.region.rooms.get_mut(&at).unwrap().objects[index];
    resident.use_species(prototype);
    resident.initialize_unit(None);
    let full = resident.hp;
    assert!(full > prototype.hp);
    resident.remember_health(full * 0.5);
    let original = base();
    let snapshot = entry_save(&original, &journey, &home);
    let (restored, ..) = snapshot.restore(original, catalog, pip).unwrap();
    let loaded = &restored.land.region.rooms[&at].objects[index];
    assert_eq!(loaded.id, prototype.id);
    assert_eq!(loaded.hp, full);
    assert_eq!(loaded.full_health(), full);
    // Check both faces of a horizontal and a vertical seam in the Ministry.
    // Each has a solid stretch next to a passage present in the source map.
    for (key, [x, y], [open_x, open_y]) in [
        ([1, 0, 0], [47, 15], [47, 8]),
        ([2, 0, 0], [0, 15], [0, 8]),
        ([1, 1, 0], [20, 0], [5, 0]),
        ([1, 2, 0], [20, 24], [5, 24]),
    ] {
        let room = &restored.land.region.rooms[&key];
        let wall = room.tile(x, y);
        assert!(wall.solid && wall.hp == 0.);
        assert!(!room.tile(open_x, open_y).solid);
    }
}

#[test]
#[ignore = "requires the compiled military base and inventory"]
fn completed_encounter_stays_absent_on_regeneration_and_reload() {
    let (catalog, pip) = crate::content::inventory_tables();
    let book = &LIBRARIES["random_mbase"];
    let mut run = book.start(22, 1);
    run.seed = 17;
    let build = || book.build(&run).unwrap();
    let base = build();
    let (at, index) = find_object(&base, |obj| {
        obj.actor
            .as_ref()
            .is_some_and(|a| a.exclude_trigger.as_deref() == Some("cold_death"))
    });
    assert!(base.rooms[&at].objects[index].spawns_entity());
    let flags = ["cold_death".to_owned(), "mbase_visited".to_owned()].into();
    let (mut journey, home) = Journey::enter_with_triggers(build(), None, &flags).unwrap();
    journey.campaign.write().triggers = flags;
    assert!(!journey.land.region.rooms[&at].objects[index].spawns_entity());
    let save = entry_save(&base, &journey, &home);
    let (loaded, ..) = save.restore(base, catalog, pip).unwrap();
    assert!(!loaded.land.region.rooms[&at].objects[index].spawns_entity());
}

#[test]
#[ignore = "requires the compiled research department, inventory and loot"]
fn nio_boss_loot_and_key_survive_reload() {
    use crate::{
        inventory::Inventory,
        play::{LootRolls, Vitals},
    };

    let (base, catalog, pip) = staged_land("nio");
    let (mut journey, home) = Journey::enter(base(), None).unwrap();
    let (at, index) = find_object(&journey.land.region, |o| o.id == "bossraider");
    let mut arena = journey.land.region.rooms.remove(&at).unwrap();
    arena.objects[index].hp = 0.;
    let mut world = World::new();
    LootRolls::with_seed(1).actor(
        &mut world.commands(),
        (&arena, pip),
        index,
        arena.objects[index].center.into(),
        &Vitals::new(pip.physiology),
        &mut journey,
    );
    world.flush();
    let drops = world.query::<&Drop>().iter(&world).cloned().collect();
    journey.land.drops.insert(at, drops);
    journey.land.region.rooms.insert(at, arena);
    let reload = |j: &Journey, room: &Room| {
        let original = base();
        let save = entry_save(&original, j, room);
        let saved = disk_copy(&save);
        saved.restore(original, catalog, pip).unwrap()
    };
    let (mut loaded, mut home, ..) = reload(&journey, &home);
    assert_eq!(loaded.land.region.rooms[&at].objects[index].hp, 0.);
    let floor = loaded.land.drops.get_mut(&at).unwrap();
    assert!(floor.iter().any(|d| d.art_name() == "flamer^1"));
    let key = floor.remove(floor.iter().position(|d| d.id == "key_sewer").unwrap());
    let id = catalog.find(key.kind, &key.id, key.variant).unwrap();
    let mut bag = Inventory::new_game(catalog, false);
    let door = home
        .objects
        .iter_mut()
        .find(|o| o.lock_key == key.id && o.lock.level > 0)
        .unwrap();
    assert!(!door.unlock_with_key(&bag, catalog, &loaded));
    bag.take_drop(
        catalog,
        id,
        key.count,
        key.condition,
        std::time::Duration::ZERO,
        Default::default(),
    )
    .unwrap();
    assert!(door.unlock_with_key(&bag, catalog, &loaded));
    let code = door.code.clone();
    assert_eq!(bag.quantity(id), 1);
    let objective = pip
        .quests
        .iter()
        .find(|q| q.id == "storyMain")
        .unwrap()
        .stages
        .iter()
        .find(|s| s.id == 3)
        .unwrap();
    assert_eq!(
        objective.progress(&loaded.campaign.read(), catalog, &bag),
        Some((1, 1))
    );
    let (returned, home, ..) = reload(&loaded, &home);
    assert!(
        home.objects
            .iter()
            .any(|o| o.code == code && o.lock.level == 0)
    );
    assert!(returned.land.drops[&at].iter().all(|d| d.id != key.id));
}

#[test]
#[ignore = "requires the compiled region and inventory"]
fn checkpoint_keeps_the_room_left_behind() {
    use crate::play::Depth;
    use avian2d::prelude::Rotation;

    let (catalog, pip) = crate::content::inventory_tables();
    let base = tutorial_region();
    let (at, cp) = ([3, 0, 0], [2, 0, 0]);
    let (mut journey, mut room) = Journey::enter(tutorial_region(), Some(at)).unwrap();
    let checkpoint = journey
        .land
        .region
        .rooms
        .get_mut(&cp)
        .unwrap()
        .objects
        .iter_mut()
        .find(|o| o.kind == Kind::Checkpoint)
        .unwrap();
    checkpoint.opened = true;
    checkpoint.interactive = false;
    journey.land.checkpoint = Some((cp, checkpoint.checkpoint_feet()));
    let mut vision = Vision::default();
    vision.enter(&room, at, &Player::new(room.spawn_point().unwrap()));
    let i = room
        .objects
        .iter()
        .position(|o| o.body && !o.contents.is_empty())
        .unwrap();
    let chest = &mut room.objects[i];
    chest.opened = true;
    let angle = std::f32::consts::FRAC_PI_2;
    let pos = Position::from_xy(chest.size[1] * 0.5, chest.center[1]);
    let spec = chest.take_loot().0.remove(0);
    let mut drop = Drop::spill(spec, pos.0, &mut fastrand::Rng::with_seed(1));
    drop.rotation = avian2d::prelude::Rotation::radians(0.75);
    drop.angular_velocity = -1.5;
    drop.grounded = false;
    let mut world = World::new();
    spawn_environment(&mut world.commands(), &room, &journey, Default::default());
    world.flush();
    let mut props = world.query::<ActiveProp>();
    let chest = props.iter(&world).find(|p| p.prop.0 == i).unwrap().entity;
    world
        .entity_mut(chest)
        .insert((Depth(0), pos, Rotation::radians(angle)));
    let save = JourneySave::snapshot(
        &base,
        &journey,
        &room,
        Some(&vision),
        props.iter(&world),
        [&drop],
    )
    .unwrap();
    let (visiting, _, sight, _) = save
        .clone()
        .resume_visit(tutorial_region(), catalog, pip)
        .unwrap();
    let chest = &visiting.land.region.rooms[&at].objects[i];
    assert_eq!(chest.center, pos.0.to_array());
    assert!((chest.angle - angle).abs() < 1e-5);
    assert_eq!(chest.raised_rank, Some(0));
    assert!(chest.opened && !chest.has_loot());
    assert!(sight.snapshot(at).is_some());
    let mut missing = save.clone();
    missing.checkpoint.as_mut().unwrap().1 = "unavailable".into();
    let entrance = base.start;
    let recovered = missing.restore(tutorial_region(), catalog, pip).unwrap().0;
    assert_eq!(recovered.scene.at, entrance);
    assert!(recovered.land.checkpoint.is_none());
    assert!(
        JourneySave::snapshot(
            &base,
            &journey,
            &room,
            Some(&vision),
            props.iter(&world).filter(|p| p.prop.0 != i),
            [&drop]
        )
        .is_err()
    );
    let saved = disk_copy(&save);
    let (loaded, _, vision, here) = saved.restore(base, catalog, pip).unwrap();
    assert_eq!(loaded.scene.at, cp);
    assert_eq!(loaded.land.checkpoint, journey.land.checkpoint);
    assert!(here.is_empty() && vision.snapshot(at).is_none());
    let objects = &loaded.land.region.rooms[&at].objects;
    assert_eq!(objects[i].center, room.objects[i].center);
    assert_eq!(objects[i].angle, 0.);
    assert_eq!(objects[i].raised_rank, None);
    assert!(objects[i].opened && !objects[i].has_loot());
    let restored = &loaded.land.drops[&at][0];
    assert_eq!(restored.art_name(), drop.art_name());
    assert_eq!(restored.rotation, Rotation::IDENTITY);
    assert_eq!(restored.angular_velocity, 0.);
    assert!(!restored.grounded);
    assert_eq!(restored.velocity, Vec2::ZERO);
}

#[test]
fn only_transient_hatchlings_can_be_discarded_without_their_owner() {
    let mut child = ObjectChange {
        code: "~1:-2:0:4/bloat0/1".into(),
        outcome: Outcome::Intact,
        at_stop: false,
        brood: None,
        state: None,
        lock: None,
    };
    assert!(child.orphaned_hatchling());
    let aliases = BTreeMap::from([
        ("~1:-2:0:4", ([1, -2, 0], "~0:0:0:7/bloat3")),
        ("~0:0:0:7", ([0, 0, 0], "fridge")),
    ]);
    assert_eq!(child.follow_owner(&aliases), Ok(Some([0, 0, 0])));
    assert_eq!(child.code, "fridge/bloat3/bloat0/1");
    for invalid in ["~bad/bloat0/0", "~1:2:0:4/vortex/0", "nest/bloat0/0"] {
        child.code = invalid.into();
        assert!(!child.orphaned_hatchling());
    }
    child.code = "~1:2:0:4/bloat0/0".into();
    child.outcome = Outcome::Destroyed;
    assert!(!child.orphaned_hatchling());
}

#[test]
#[ignore = "requires the compiled camp and split-form encounter prototypes"]
fn trial_revisit_resolves_each_split_from_its_dead_parent_once() {
    let (camp, catalog, pip) = staged_land("rbl");
    let (mut journey, home) = Journey::enter(camp(), None).unwrap();
    let lobby = *journey.land.region.trial_origins.values().next().unwrap();
    let key = journey
        .land
        .region
        .trial_destination(lobby, "bloatking")
        .unwrap();
    let mut arena = journey.land.region.rooms.remove(&key).unwrap();
    let mut births = World::new();
    let mut parent = arena.trial.as_ref().unwrap().goals[0];
    for _ in 0..2 {
        arena.objects[parent].hp = 0.;
        let child = arena.objects.len();
        crate::creature::nest::divide(&mut arena, &journey, &mut births.commands(), parent, || {
            None
        });
        parent = child;
    }
    let goals = arena.trial.as_ref().unwrap().goals.clone();
    journey.land.region.rooms.insert(key, arena);
    journey.land.region.rooms.insert(journey.scene.at, home);
    let save = JourneySave::snapshot_dormant(&camp(), &journey, &Vision::default()).unwrap();
    let (loaded, ..) = save.resume_visit(camp(), catalog, pip).unwrap();
    let arena = &loaded.land.region.rooms[&key];
    assert_eq!(arena.trial.as_ref().unwrap().goals, goals);
    assert_eq!(arena.objects[parent].id, "bloat8");
}

#[test]
#[ignore = "requires the compiled Surface and creature packs"]
fn an_elite_brood_follows_its_spent_container_after_the_mother_crosses_rooms() {
    let (surface, catalog, pip) = staged_land("surf");
    let (mut journey, mut away) = Journey::enter(surface(), None).unwrap();
    let home = [2, 1, 0];
    let house = journey.land.region.rooms.get_mut(&home).unwrap();
    let fridge = house
        .objects
        .iter_mut()
        .find(|obj| matches!(obj.pool, Some(crate::room::ContainerPool::Fridge)))
        .unwrap();
    fridge.opened = true;
    let _ = fridge.take_loot();
    let container = fridge.code.clone();
    let mut mother = journey.land.region.encounters["bloat3"].clone();
    let actor = mother.actor.as_mut().unwrap();
    assert!(actor.elite_names.is_some());
    actor.hero = 1;
    mother.summoned = true;
    mother.code = format!("{}/bloat3", fridge.code);
    let expected = format!("{}/bloat0/3", mother.code);
    let origin = (home, house.objects.len());
    house.objects.push(mother.clone());
    house.objects[origin.1].placement = BodyPlacement::Fallen;
    house.objects[origin.1].enabled = false;
    mother.hp = 0.;
    let at = journey.scene.at;
    let visitor = journey.land.traffic.install(&mut away, at, origin, mother);
    let mut child = journey.land.region.encounters["bloat0"].clone();
    child.code = format!("{}/bloat0/3", away.objects[visitor].code);
    child.summoned = true;
    away.objects.push(child);
    journey.land.region.rooms.insert(at, away);

    let save = JourneySave::snapshot_dormant(&surface(), &journey, &Vision::default()).unwrap();
    let mut duplicate = save.clone();
    let objects = &mut duplicate
        .rooms
        .iter_mut()
        .find(|room| room.name == journey.land.region.rooms[&home].name)
        .unwrap()
        .objects;
    let parent = objects.iter().find(|o| o.code == container).unwrap();
    objects.push(parent.clone());
    assert_eq!(
        duplicate.restore(surface(), catalog, pip).err(),
        Some("unknown or duplicate saved object")
    );
    let mut orphan = save.clone();
    let child = orphan
        .rooms
        .iter_mut()
        .flat_map(|room| &mut room.objects)
        .find(|obj| obj.code == expected)
        .unwrap();
    child.code = "missing/bloat3/bloat0/3".into();
    assert!(orphan.clone().restore(surface(), catalog, pip).is_err());
    orphan.flash_objects(surface(), pip).unwrap();
    let (restored, start, ..) = save.restore(surface(), catalog, pip).unwrap();
    assert_eq!(start.objects.len(), visitor);
    let brood = &restored.land.region.rooms[&home].objects[origin.1..];
    assert_eq!(brood.len(), 1);
    assert_eq!(brood[0].code, expected);
}

#[test]
#[ignore = "requires the compiled Surface, inventory and creature packs"]
fn fridge_ambush_survives_reload_only_until_its_drop() {
    use crate::{creature, play, room::ContainerPool};
    use bevy::prelude::{App, Commands, Fixed, IntoScheduleConfigs, ResMut, Time, Update};

    let (catalog, pip) = crate::content::test_game().test_inventory();
    let surface = || crate::content::test_land("surf");
    let at = [2, 1, 0];
    let (mut journey, start) = Journey::enter(surface(), None).unwrap();
    journey.land.region.rooms.insert(journey.scene.at, start);
    journey.scene.at = at;
    let room = journey.land.region.rooms.remove(&at).unwrap();
    let authored = room.objects.len();
    let fridge = room
        .objects
        .iter()
        .position(|o| matches!(o.pool, Some(ContainerPool::Fridge)))
        .unwrap();
    let code = format!("{}/bloat0", room.objects[fridge].code);

    // Exercise the actual pool and Ambush system. This roll yields a young
    // bloatsprite without any cans, so the later floor drop is unambiguous.
    let open = move |mut commands: Commands,
                     mut room: ResMut<Room>,
                     mut journey: ResMut<Journey>,
                     catalog: bevy::prelude::Res<Catalog>,
                     mut tick: play::loot::LootContext| {
        assert!(room.objects[fridge].offers_action(&journey));
        room.objects[fridge].opened = true;
        let center = room.objects[fridge].center.into();
        let stats = play::Vitals::new(tick.data.physiology);
        play::loot::empty(
            &mut room,
            fridge,
            center,
            &mut commands,
            play::loot::Opener {
                stats: &stats,
                bag: &Default::default(),
                catalog: &catalog,
            },
            (&mut tick, &mut play::Focus::default()),
            &mut journey,
        );
    };
    let mut app = App::new();
    spawn_environment(
        &mut app.world_mut().commands(),
        &room,
        &journey,
        Default::default(),
    );
    app.world_mut().flush();
    app.insert_resource(journey)
        .insert_resource(room)
        .insert_resource(pip)
        .insert_resource(catalog)
        .insert_resource(play::LootRolls::with_seed(394))
        .init_resource::<Time<Fixed>>()
        .add_message::<play::SpatialCue>()
        .add_message::<creature::Alarm>()
        .add_message::<play::Trigger>()
        .add_message::<play::Ambush>()
        .add_systems(Update, (open, play::encounters::spawn).chain());
    app.update();
    let world = app.world_mut();
    let journey = world.remove_resource::<Journey>().unwrap();
    let room = world.remove_resource::<Room>().unwrap();
    let pip = world.remove_resource::<PipData>().unwrap();
    let catalog = world.remove_resource::<Catalog>().unwrap();
    let reload = |save: JourneySave| {
        let saved = disk_copy(&save);
        saved.restore(surface(), &catalog, &pip).unwrap()
    };
    let mut props = world.query::<(&Prop, &mut Position, &mut Health)>();
    let (_, mut position, mut health) = props
        .iter_mut(world)
        .find(|(prop, ..)| prop.0 == authored)
        .unwrap();
    position.0 += Vec2::Y;
    let center = position.0;
    health.hurt(1.);
    let remaining = health.0;
    let save = JourneySave::snapshot(
        &surface(),
        &journey,
        &room,
        Some(&Vision::default()),
        world.query::<ActiveProp>().iter(world),
        [],
    )
    .unwrap();
    let (mut loaded, start, vision, floor) = reload(save);
    assert!(floor.is_empty());
    assert!(!loaded.land.region.rooms[&at].objects[fridge].offers_action(&loaded));
    let house = loaded.land.region.rooms.get_mut(&at).unwrap();
    let enemy = &mut house.objects[authored];
    assert_eq!(enemy.code, code);
    assert_ne!(enemy.center, center.to_array());
    assert_eq!(enemy.hp, remaining + 1.);

    // The return point is outside the house. Save the now inactive room
    // with the rolled floor item and the dead dynamic object still present.
    enemy.hp = 0.;
    let crate::pip_data::DropSource::Item { id, .. } = &pip.resident_loot[&enemy.id][0].source
    else {
        panic!("the first bloat drop is a named ingredient");
    };
    let kind = crate::catalog::Kind::Item;
    let spec = crate::room::LootSpec {
        origin: Default::default(),
        kind,
        id: id.clone(),
        variant: 0,
        quantity: crate::room::Quantity::Fixed(pip.resident_items.fixed[id].0),
        fall_sound: pip.entries[&kind][id].fall.clone(),
        size: pip.pickup_sizes[id],
    };
    let drop = Drop::spill(spec, center, &mut fastrand::Rng::with_seed(1));
    loaded.land.drops.insert(at, vec![drop]);
    let save = JourneySave::snapshot_on_entry(&surface(), &loaded, &start, &vision).unwrap();
    let (loaded, _, _, _) = reload(save);
    let house = &loaded.land.region.rooms[&at];
    assert_eq!(house.objects.len(), authored);
    assert!(!house.objects[fridge].offers_action(&loaded));
    assert!(house.objects[fridge].opened && !house.objects[fridge].has_loot());
    assert_eq!(loaded.land.drops[&at].len(), 1);
    assert_eq!(loaded.land.drops[&at][0].id, *id);
}

#[test]
#[ignore = "requires the compiled Legion headquarters"]
fn offscreen_death_keeps_its_story_until_the_first_return() {
    use bevy::prelude::Messages;

    let (base, catalog, pip) = staged_land("hql");
    let (mut journey, home) = Journey::enter(base(), None).unwrap();
    let key = [7, 1, 0];
    let room = journey.land.region.rooms.get_mut(&key).unwrap();
    let i = room
        .objects
        .iter()
        .position(|o| o.script == "zebraKill")
        .unwrap();
    room.objects[i].remember_corpse();
    journey
        .land
        .rooms
        .entry(key)
        .or_default()
        .motion
        .pending
        .push(Trigger::Destroy(i, PlayerId::HOST));
    let save = entry_save(&base(), &journey, &home);

    for (mut loaded, ..) in [
        save.clone().resume_visit(base(), catalog, pip).unwrap(),
        disk_copy(&save).restore(base(), catalog, pip).unwrap(),
    ] {
        let mut world = World::new();
        world.init_resource::<Messages<Trigger>>();
        let mut cache = loaded.take_residents(key);
        cache.resume_signals(&mut world.commands());
        cache.resume_signals(&mut world.commands());
        world.flush();
        let mut events = world.resource_mut::<Messages<Trigger>>();
        let mut fired = events.drain();
        let Some(Trigger::Destroy(index, _)) = fired.next() else {
            panic!("missing defeat")
        };
        let target = &loaded.land.region.rooms[&key].objects[index];
        assert_eq!(target.script, "zebraKill");
        assert_eq!(target.hp, 0.);
        assert!(fired.next().is_none());
    }
}

#[test]
#[ignore = "requires the compiled headquarters traps"]
fn checkpoint_remembers_sprung_disarmed_and_lost_traps() {
    use crate::play::hazards;

    let (base, catalog, pip) = staged_land("hql");
    let (mut journey, mut room) = Journey::enter(base(), None).unwrap();
    let at = [3, 0, 0];
    journey.arrive_at(at, &mut room, &mut Vec::new()).unwrap();
    let indices = |kind| {
        room.objects
            .iter()
            .enumerate()
            .filter_map(|(i, obj)| (obj.kind == kind).then_some(i))
            .collect::<Vec<_>>()
    };
    let snares = indices(Kind::Snare);
    let mines = indices(Kind::Mine);
    let jaws = &mut room.objects[snares[0]];
    jaws.opened = true;
    jaws.revealed = true;
    let broken = &mut room.objects[snares[1]];
    hazards::retire(broken, broken.center.into());
    room.objects[mines[0]].arm_countdown();
    let spent = &mut room.objects[mines[1]];
    spent.retire_mine(spent.center.into());
    room.objects[mines[2]].finish_recovery(false, pip).unwrap();
    room.objects[mines[3]].fall_in_pit();
    let pit = [2, 0, 0];
    let other = journey.land.region.rooms.get_mut(&pit).unwrap();
    let lost = other
        .objects
        .iter()
        .position(|o| o.kind == Kind::Snare)
        .unwrap();
    other.objects[lost].fall_in_pit();

    // Load at the entrance, then save again with the trap room dormant.
    let reload = |journey, room| {
        let original = base();
        let save = entry_save(&original, journey, room);
        let saved = disk_copy(&save);
        saved.restore(original, catalog, pip).unwrap()
    };
    let (mut loaded, start, ..) = reload(&journey, &room);
    let objects = &mut loaded.land.region.rooms.get_mut(&at).unwrap().objects;
    let jaws = &mut objects[snares[0]];
    assert!(jaws.opened && jaws.revealed && jaws.interactive && jaws.spawns_entity());
    jaws.opened = false;
    jaws.rearmed = true;
    assert!(!objects[snares[1]].spawns_entity());
    let lit = &objects[mines[0]];
    assert!(lit.opened && lit.enabled && !lit.interactive && lit.active_trap().is_none());
    for &index in &mines[1..=2] {
        let spent = &mut objects[index];
        assert!(spent.broken && !spent.enabled && !spent.has_health());
        assert!(spent.finish_recovery(false, pip).is_none());
    }
    let (loaded, ..) = reload(&loaded, &start);
    let objects = &loaded.land.region.rooms[&at].objects;
    let friendly = &objects[snares[0]];
    assert!(friendly.rearmed && friendly.revealed && !friendly.opened);
    assert!(!objects[mines[3]].spawns_entity());
    assert!(!loaded.land.region.rooms[&pit].objects[lost].spawns_entity());
    assert!(objects[mines[4]].active_trap().is_some());
}

#[test]
#[ignore = "requires the compiled headquarters weapon traps"]
fn triggered_weapon_traps_reload_only_unspent_rounds() {
    use crate::play::devices;

    let (base, catalog, pip) = staged_land("hql");
    let (mut journey, room) = Journey::enter(base(), None).unwrap();
    let at = [3, 0, 0];
    let objects = &mut journey.land.region.rooms.get_mut(&at).unwrap().objects;
    let gun = objects.iter().position(|o| o.id == "damshot").unwrap();
    let rack = objects.iter().position(|o| o.id == "damgren").unwrap();
    assert!(devices::trigger_payload(&mut objects[gun]));
    objects[gun].device.as_mut().unwrap().fired = 1;
    assert!(devices::trigger_payload(&mut objects[rack]));
    objects[rack].contents.pop().unwrap();
    let save = entry_save(&base(), &journey, &room);
    let mut saved = disk_copy(&save);
    let (loaded, ..) = saved.clone().restore(base(), catalog, pip).unwrap();
    let objects = &loaded.land.region.rooms[&at].objects;
    assert!(objects[gun].opened && !objects[gun].interactive);
    assert_eq!(objects[gun].device.as_ref().unwrap().fired, 1);
    assert!(objects[rack].opened && !objects[rack].interactive);
    assert_eq!(objects[rack].contents.len(), 2);
    let change = saved
        .rooms
        .iter_mut()
        .flat_map(|r| &mut r.objects)
        .find(|c| c.outcome == Outcome::Fired(1))
        .unwrap();
    change.outcome = Outcome::Fired(u32::MAX);
    assert!(saved.restore(base(), catalog, pip).is_err());
}

#[test]
#[ignore = "requires the compiled snare prototype and surface rooms"]
fn snare_restores_the_current_difficulty_limit() {
    let (catalog, pip) = crate::content::inventory_tables();
    let surface = || {
        let mut region = crate::content::test_land("surf");
        for obj in region.rooms.values_mut().flat_map(|room| &mut room.objects) {
            if let Some(actor) = &mut obj.actor {
                actor.campaign = -2;
            }
        }
        region
    };
    let (mut journey, entry) = Journey::enter(surface(), None).unwrap();
    let (at, index) = find_object(&journey.land.region, |o| o.kind == Kind::Snare && o.enabled);
    let trap = &mut journey.land.region.rooms.get_mut(&at).unwrap().objects[index];
    let cap = trap.hp;
    let original = journey.land.region.encounters[&trap.id].hp;
    assert!(cap < original * 0.75);
    trap.hp = cap * 0.5;
    let original = surface();
    let saved = entry_save(&original, &journey, &entry);
    let (loaded, ..) = saved.restore(original, catalog, pip).unwrap();
    assert_eq!(loaded.land.region.rooms[&at].objects[index].hp, cap);
}

#[test]
#[ignore = "requires compiled room, item and floor art definitions"]
fn recovered_pickup_and_spent_prop_survive_reload_together() {
    let (catalog, pip) = crate::content::inventory_tables();
    let mut region = tutorial_region();
    let source = region
        .encounters
        .values()
        .find(|obj| obj.kind == Kind::Mine)
        .unwrap()
        .clone();
    let mut room = region.rooms.remove(&region.start).unwrap();
    let mut tutorial = source.clone();
    let feedback = tutorial.finish_recovery(true, pip).unwrap();
    assert!(feedback.item.is_none());
    assert!(tutorial.finish_recovery(true, pip).is_none());

    let feet = room.spawn_point().unwrap();
    let mut placed = source.clone();
    placed.hazard.as_mut().unwrap().robot_mine = true;
    placed.use_species(&source);
    placed.initialize_unit(Some(30.));
    placed.revealed = true;
    placed.trap = Some(Trap::mine(4));
    let live = ObjectChange::between(
        &source,
        &placed,
        PropState {
            hp: placed.hp - 1.,
            ..PropState::from(&placed)
        },
    )
    .unwrap();
    let index = room.objects.len();
    room.objects.push(source.clone());
    room.objects[index].initialize_unit(Some(30.));
    live.apply(&mut room, index).unwrap();
    assert_eq!(room.objects[index].hp, placed.hp);
    assert_eq!(room.objects[index].active_trap().unwrap().level, 4);
    assert!(room.objects[index].revealed);
    let reward = placed.finish_recovery(false, pip).unwrap();
    let item = Drop::spill(
        reward.item.unwrap(),
        feet,
        &mut fastrand::Rng::with_seed(54),
    );
    let change = ObjectChange::between(&source, &placed, PropState::from(&placed)).unwrap();
    let (change, drop) = disk_copy(&(change, DropSave::snapshot(&item)));
    room.objects[index] = source;
    change.apply(&mut room, index).unwrap();
    let item = drop.restore(&room, catalog, pip).unwrap();
    let spent = &mut room.objects[index];
    assert_eq!(item.id, spent.id);
    assert_eq!(item.count, 1);
    assert!(spent.broken && !spent.enabled && !spent.interactive);
    assert!(spent.active_trap().is_none() && spent.hp == 0.);
    assert!(spent.finish_recovery(false, pip).is_none());
}

#[test]
#[ignore = "requires the compiled Mane trial library"]
fn scripted_track_restores_only_the_authored_stop_without_opening_the_container() {
    let base = &LIBRARIES["random_mane"]
        .templates
        .iter()
        .find(|r| r.name == "away")
        .unwrap()
        .room;
    let index = base
        .objects
        .iter()
        .position(|obj| obj.script_on_touch)
        .unwrap();
    let original = &base.objects[index];
    assert_eq!(original.kind, Kind::Container);
    let target = Vec2::from(original.center) + Vec2::from(original.path.unwrap().delta);
    let mut room = base.clone();
    let delta = ObjectChange::between(
        original,
        original,
        PropState {
            center: target.to_array(),
            ..PropState::from(original)
        },
    )
    .unwrap();
    delta.clone().apply(&mut room, index).unwrap();
    let saved = &room.objects[index];
    assert_eq!(saved.center, target.to_array());
    assert!(saved.path.is_none() && !saved.opened);
    assert!(delta.apply(&mut room, index).is_err());
}
