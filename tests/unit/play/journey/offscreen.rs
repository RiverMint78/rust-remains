use super::*;

use crate::creature::Death;

#[test]
#[ignore = "requires compiled creature projectiles"]
fn resident_gas_and_acid_keep_their_source_and_only_acid_residue_requires_ground() {
    let data = &crate::content::CREATURES;
    let room = crate::creature::tests::arena();
    let at = vec2(3.5, 1.5);
    let key = [1, 0, 0];
    for (id, model, acid) in [
        ("zombie3", "zombivenom", false),
        ("zombie6", "zombiacid", true),
        ("zombie8", "zombipink", false),
    ] {
        let species = &data.entries[id];
        let spec = species
            .projectiles
            .iter()
            .find(|p| p.model == model)
            .unwrap();
        let faction = species.stats.faction;
        let mut effects = HitEffects::secretion(spec, default());
        let shooter = crate::creature::Offender::Resident(7, 12);
        effects.resident_attacker = Some(shooter);
        let mut journey = Journey::default();
        journey.land.rooms.entry(key).or_default();
        journey
            .land
            .resident_explosion(key, at, spec, spec.splash, faction, effects);
        let after = &journey.land.rooms[&key].after;
        let ([onset], [tail]) = (after.next.as_slice(), after.tails.as_slice()) else {
            panic!("expected one onset and one pulse train for {model}");
        };
        assert_eq!(onset.hit.cloud(), !acid);
        assert!(tail.burst.cloud());
        assert_eq!(tail.burst.force, spec.destroy);
        assert_eq!(tail.burst.strength(&room, at, Vec2::ONE, false) == 0., acid);
        assert_eq!(tail.burst.strength(&room, at, Vec2::ONE, true), 1.);
        let residue = tail.burst.hit_effects();
        assert!(residue.periodic == Some(Periodic::CreatureCloud(faction)));
        assert_eq!(residue.resident_attacker, Some(shooter));
        assert!(!residue.credits_player());
    }
}

#[test]
#[ignore = "requires the compiled workshop and turret profiles"]
fn the_first_piercing_hit_in_an_unvisited_room_wears_turret_armor_once() {
    let (mut world, ..) = strike::mortal_target();
    let workshop = crate::content::test_land("workshop");
    let mut gun = workshop
        .rooms
        .values()
        .flat_map(|r| &r.objects)
        .find(|o| o.id == "turret3")
        .unwrap()
        .clone();
    gun.enabled = true;
    gun.center = [3.5, 2.];
    gun.actor.as_mut().unwrap().facing = 1;
    let mut room = crate::creature::tests::arena();
    let actors = world.resource::<CreatureData>();
    let spec = &actors.turrets[&gun.id];
    let hp = gun.hp;
    let mut mounted = Turret::mounted(&gun, spec, &room.name, hp);
    let front = mounted.defend(spec, 100., 0, Vec2::NEG_X, 1., 0.);
    let armor = mounted.armor_health(spec);
    room.objects.push(gun);
    let key = [-1, 0, 0];
    let mut journey = Journey::default();
    journey.land.region.rooms.insert(key, room);
    journey.land.accept_round(key);
    let round = crate::creature::ResidentRound {
        wound: None,
        damage: 100.,
        kind: 0,
        direction: Vec2::NEG_X,
        knock: 0.,
        effects: HitEffects::plain().rival(),
    };
    let pen = Penetration {
        power: round.damage,
        pierce: 1.,
        stats: &Vitals::new(default()),
        data: world.resource(),
        catalog: world.resource(),
        actors,
    };
    let left = journey.land.resident_impact(key, 0, round, Some(pen));
    assert_eq!(left, round.damage - front.armor);
    world.insert_resource(journey);
    test_schedule(&mut world).run(&mut world);
    let journey = world.resource::<Journey>();
    let gun = &journey.land.region.rooms[&key].objects[0];
    let spec = &world.resource::<CreatureData>().turrets[&gun.id];
    let mount = &journey.land.rooms[&key].turrets[&0].mount;
    assert_eq!(mount.armor_health(spec), armor);
    assert_eq!(gun.hp, hp - front.amount);
}

#[test]
#[ignore = "requires the compiled sensor and turret profiles"]
fn a_scheduled_beam_rearms_on_exit_and_alerts_only_powered_mounts() {
    let (mut world, _, _, _) = adjoining_rooms();
    let region: Region = crate::content::test_game().decode("region").unwrap();
    let key = [-1, 0, 0];
    let mut room = crate::creature::tests::arena();
    let mut beam = region.encounters["triglaser"].clone();
    beam.center = [3.5, 1. + beam.size[1] * 0.5];
    room.tiles[3 * 8 + 3].solid = true;
    room.objects.push(beam);
    room.prepare_fixed_placements(key, &region.encounters);
    let mut offline = room.objects[1].clone();
    offline.power_down_turret();
    offline.center[0] += 1.;
    room.objects.push(offline);
    let mut ally = region.encounters["turret0"].clone();
    ally.actor.as_mut().unwrap().ai = "ally".into();
    ally.center = [3.5, 1. + 25. / TILE];
    room.objects.push(ally);
    let mut journey = Journey::default();
    journey.land.region.rooms.insert(key, room);
    journey.land.wake_room(key);
    world.insert_resource(journey);
    let mut schedule = test_schedule(&mut world);
    let sample = (crate::SIMULATION_HZ as f32 * 5. / REFERENCE_HZ).ceil() as usize;
    for _ in 0..sample - 1 {
        schedule.run(&mut world);
    }
    let state = |world: &World| {
        let journey = world.resource::<Journey>();
        let objects = &journey.land.region.rooms[&key].objects;
        let guns = &journey.land.rooms[&key].turrets;
        let hidden = |i: usize| guns[&i].mount.retracted(&objects[i]);
        (objects[0].interactive, hidden(1), hidden(2))
    };
    assert_eq!(state(&world), (true, true, true));
    world.resource_mut::<Journey>().land.schedule.sleep(key);
    for _ in 0..sample {
        schedule.run(&mut world);
    }
    assert_eq!(state(&world), (true, true, true));
    world.resource_mut::<Journey>().land.wake_room(key);
    schedule.run(&mut world);
    assert_eq!(state(&world), (false, false, true));
    let mut journey = world.resource_mut::<Journey>();
    let cache = journey.land.rooms.get_mut(&key).unwrap();
    cache.turrets.get_mut(&3).unwrap().position.0.x += 2.;
    for _ in 0..sample {
        schedule.run(&mut world);
    }
    assert!(state(&world).0);
}

#[test]
#[ignore = "requires the compiled headquarters and weapon profiles"]
fn scheduled_racks_pause_between_rounds_and_linked_charges_fire_once() {
    let (mut world, _, _, _) = strike::mortal_target();
    let mut region = crate::content::test_land("hql");
    let mut room = region.rooms.remove(&[3, 0, 0]).unwrap();
    let mut journey = Journey::default();
    let key = [-1, 0, 0];
    let mut targets = Vec::new();
    for (i, obj) in room.objects.iter_mut().enumerate() {
        // Keep authored indices: the demolition also reaches a door.
        if obj.kind == Kind::Creature {
            obj.enabled = false;
        }
        if obj.id == "trigplate" || obj.id == "trigridge" {
            targets.push(RemoteHit::Environment(i, 1000., 0));
        }
        if obj.id == "damshot" {
            let actor = obj.actor.as_mut().unwrap();
            actor.equipped = Some(
                actor
                    .gear
                    .iter()
                    .find(|g| g.item.id == "assr")
                    .unwrap()
                    .item
                    .clone(),
            );
        }
    }
    assert_eq!(targets.len(), 3);
    journey.land.region.encounters = region.encounters;
    journey.land.region.rooms.insert(key, room);
    journey.land.wake_room(key).1.after.impacts = targets;
    let mut schedule = arena_schedule(&mut world, journey);
    schedule.run(&mut world);
    let cache = |world: &World| {
        let journey = world.resource::<Journey>();
        let obj = &journey.land.region.rooms[&key].objects;
        let gun = obj.iter().find(|o| o.id == "damshot").unwrap();
        let remaining: usize = obj
            .iter()
            .filter(|o| o.id == "damgren")
            .map(|o| o.contents.len())
            .sum();
        (gun.device.as_ref().unwrap().fired, remaining)
    };
    assert_eq!(
        world.resource::<Journey>().land.rooms[&key]
            .after
            .next
            .len(),
        2
    );
    assert_eq!(cache(&world), (0, 6));
    schedule.run(&mut world);
    assert_eq!(cache(&world), (1, 4));
    world.resource_mut::<Journey>().land.schedule.sleep(key);
    for _ in 0..crate::SIMULATION_HZ {
        schedule.run(&mut world);
    }
    assert_eq!(cache(&world), (1, 4));
    world.resource_mut::<Journey>().land.wake_room(key);
    schedule.run(&mut world);
    assert_eq!(cache(&world), (1, 4));
    for _ in 0..crate::SIMULATION_HZ * 2 {
        schedule.run(&mut world);
    }
    assert_eq!(cache(&world), (6, 0));
    let journey = world.resource::<Journey>();
    let room = &journey.land.region.rooms[&key];
    assert!(journey.land.rooms[&key].motion.pending.iter().all(
        |event| !matches!(event, Trigger::Destroy(i, _) if room.objects[*i].terrain.is_some())
    ));
    assert!(
        world
            .resource::<Messages<crate::pulse::PulseFx>>()
            .is_empty()
    );
}

#[test]
#[ignore = "uses the compiled mount and terrain profiles"]
fn suspended_devices_lose_their_ceiling_then_the_floor_beneath_them() {
    for (id, half) in [("msp", 15. / TILE), ("transmitter", 10. / TILE)] {
        let (mut world, _, _, _) = strike::mortal_target();
        let mut room = crate::creature::tests::arena();
        let ceiling = 4 * 8 + 3;
        let floor = 8 + 3;
        room.tiles[ceiling].solid = true;
        room.tiles[floor].solid = true;
        // An immersed mount has no velocity, but the water is not a support.
        room.tiles[3 * 8 + 3].water = id == "msp";
        let mut obj = world.resource::<Room>().objects[0].clone();
        obj.id = id.into();
        obj.enabled = true;
        obj.size = [30. / TILE, half * 2.];
        obj.center = [3.5, 3. + half + 1. / TILE];
        let device = SleepingCreature::new(&room, &obj, world.resource::<CreatureData>(), false);
        if id == "transmitter" {
            assert!(!device.resistance.available_for_lift());
        }
        let start = device.position.0.y;
        let key = [-1, 0, 0];
        room.objects.push(obj);
        let mut old = ResidentsAtRest::default();
        old.creatures.insert(0, device);
        let mut journey = Journey::default();
        journey.land.rooms.insert(key, old);
        journey.land.region.rooms.insert(key, room);
        journey.land.schedule.touch(key);
        let mut schedule = arena_schedule(&mut world, journey);
        let height = |world: &World| {
            world.resource::<Journey>().land.rooms[&key].creatures[&0]
                .position
                .0
                .y
        };
        for _ in 0..10 {
            schedule.run(&mut world);
        }
        assert_eq!(height(&world), start);
        for (support, landing) in [(ceiling, 2.), (floor, 1.)] {
            world
                .resource_mut::<Journey>()
                .land
                .region
                .rooms
                .get_mut(&key)
                .unwrap()
                .open_breach(support);
            for _ in 0..crate::SIMULATION_HZ {
                schedule.run(&mut world);
            }
            assert_eq!(height(&world), landing + half, "{id}");
        }
        assert!(
            world.resource::<Journey>().land.rooms[&key].creatures[&0]
                .resistance
                .available_for_lift()
        );
    }
}

#[test]
#[ignore = "uses the compiled mines and shot profiles"]
fn missed_shot_brings_a_listener_to_the_exit_without_spotting_the_player() {
    let (mut world, _, _, _) = strike::mortal_target();
    let mut room = crate::creature::tests::arena();
    let mut listener = world.resource::<Room>().objects[0].clone();
    listener.center = [4.5, 1.5];
    listener.size = [1., 1.];
    listener.hp = 50.;
    listener.enabled = true;
    let mut guard = listener.clone();
    guard.actor.as_mut().unwrap().player_guard = true;
    let actors = world.resource::<CreatureData>();
    let noise = 5. * TILE / actors.entries[&listener.id].stats.hearing;
    room.objects = vec![listener, guard];
    let key = [-1, 0, 0];
    let mut journey = Journey::default();
    journey.scene.at = [0; 3];
    journey.land.region.rooms.insert(key, room);
    let route = Pursuit::through([0; 3], vec2(7.99, 1.5));
    let mut schedule = arena_schedule(&mut world, journey);
    // Three and a half tiles away, between the easy and normal hearing ranges.
    let mut player = world.query::<&mut Vitals>();
    for (difficulty, audible) in [(1, false), (2, true)] {
        player.single_mut(&mut world).unwrap().difficulty = difficulty;
        let mut j = world.resource_mut::<Journey>();
        j.land.wake_room(key).1.after.report_shot(route, noise);
        schedule.run(&mut world);
        let j = world.resource::<Journey>();
        let cache = &j.land.rooms[&key];
        assert!(cache.after.reports.is_empty());
        assert!(cache.creatures[&1].brain.following().is_none());
        let heard = &cache.creatures[&0];
        assert_eq!(heard.brain.following().is_some(), audible);
        assert_eq!(heard.health.0, 50.);
        assert!(!j.in_battle());
    }
}

#[cfg(feature = "coop")]
#[test]
#[ignore = "requires the compiled inventory"]
fn guest_in_another_room_keeps_shot_ownership_and_requested_pit_loot() {
    let (mut main, ..) = strike::mortal_target();
    let host = main
        .query_filtered::<Entity, With<Player>>()
        .single(&main)
        .unwrap();
    main.entity_mut(host)
        .insert(crate::creature::Senses::with_socks());
    let key = [3, 0, 0];
    let owner = PlayerId(1);
    let mut other = World::new();
    let guest = other
        .spawn((
            owner,
            Player::new(Vec2::X),
            Vitals::new(main.resource::<PipData>().physiology),
            Inventory::default(),
        ))
        .id();
    other.init_resource::<coop::Session>();
    other.resource_mut::<coop::Session>().seats = vec![None, Some(guest)];
    main.init_resource::<active::Rooms>();
    main.resource_mut::<active::Rooms>().live.insert(key, other);
    let mut state = bevy::ecs::system::SystemState::<Effects>::new(&mut main);
    let fx = &mut state.get_mut(&mut main).unwrap();
    let (at, shooter) = fx.players.participant(owner);
    assert_eq!((at, shooter.actor.feet), (Some(key), Vec2::X));
    let route = Neighbour {
        key,
        offset: Vec2::ZERO,
        main: false,
    };
    assert!(!fx.pacified(Some(&route), None));
    assert!(!fx.pacified(None, None));
    let mut drop = Drop::discarded(
        crate::room::LootSpec::test_item("potion_rat", [0.5; 2]),
        Vec2::ZERO,
        &mut fx.rolls.rng(),
    );
    drop.take(owner);
    let drop = drop.retire(false, false);
    let id = drop.item(&fx.catalog);
    let (mut collector, recipient) = fx.players.recover_at(
        None,
        |id| drop.requested(id),
        (&mut fx.rolls, &fx.data, &fx.catalog),
    );
    fx.receipts.recover_drop(&drop, &mut collector, recipient);
    assert_eq!(main.get::<Inventory>(host).unwrap().quantity(id), 0);
    let world = &main.resource::<active::Rooms>().live[&key];
    assert_eq!(world.get::<Inventory>(guest).unwrap().quantity(id), 1);
}

#[test]
#[ignore = "requires the compiled creature tables"]
fn exposure_reaches_its_next_tick_across_a_live_to_scheduled_crossing() {
    use bevy::ecs::system::RunSystemOnce;

    let (mut world, _, target, _) = strike::mortal_target();
    world.despawn(target);
    let mut obj = world.resource::<Room>().objects[0].clone();
    obj.id = "raider1".into();
    obj.enabled = true;
    obj.hp = 100.;
    obj.center = [3.5, 1.5];
    obj.size = [1., 1.];
    let mut room = crate::creature::tests::arena();
    room.radiation.air = REFERENCE_HZ;
    let mut unit = SleepingCreature::new(&room, &obj, world.resource::<CreatureData>(), false);
    let mut field = health::ExposureField::default();
    field.refresh(&room, std::iter::empty());
    let at = unit.position.0;
    let subject = unit.exposure.as_mut().unwrap();
    for _ in 0..15 {
        subject.expose(
            &room,
            &field,
            (at, Vec2::ONE),
            (100., 100.),
            |_, _| unreachable!(),
        );
    }
    let to = [-1, 0, 0];
    world
        .resource_mut::<Journey>()
        .land
        .region
        .rooms
        .insert(to, room.clone());
    room.objects.push(obj);
    world.insert_resource(room);
    unit.spawn(&mut world.commands(), Prop(0));
    world.flush();
    let entity = world
        .query_filtered::<Entity, With<health::Susceptible>>()
        .single(&world)
        .unwrap();
    depart_creature(
        &mut world.commands(),
        crate::creature::Departing {
            entity,
            to,
            center: at,
            corpse: false,
        },
    );
    world.flush();
    world.run_system_once(transfer::creatures).unwrap();
    let mut schedule = test_schedule(&mut world);
    // Neither side reached the 31-frame dose interval on its own.
    for _ in 0..crate::SIMULATION_HZ * 3 / 5 {
        schedule.run(&mut world);
    }
    let journey = world.resource::<Journey>();
    assert_eq!(journey.land.rooms[&to].creatures[&0].health.0, 70.);
    assert!(!journey.in_battle());
}

#[test]
#[ignore = "requires the compiled creature tables"]
fn offscreen_slime_provokes_a_neutral_animal_on_the_first_acid_loss() {
    let (mut world, ..) = strike::mortal_target();
    let mut room = crate::creature::tests::arena();
    let mut animal = world.resource::<Room>().objects[0].clone();
    animal.enabled = true;
    animal.center = [3.5, 1.5];
    animal.size = [1., 1.];
    animal.hp = 100.;
    // Armor absorbs the splash. Only its lingering wound can start a fight.
    let mut data = world.resource_mut::<CreatureData>();
    data.entries.get_mut(&animal.id).unwrap().stats.skin = 100.;
    let mut slime = animal.clone();
    slime.id = "slime".into();
    let source = slime.offender(1);
    room.objects = vec![animal, slime];
    let key = [-1, 0, 0];
    let mut journey = Journey::default();
    journey.land.region.rooms.insert(key, room);
    journey.land.wake_room(key);
    let mut schedule = arena_schedule(&mut world, journey);
    for _ in 0..crate::SIMULATION_HZ * 2 {
        schedule.run(&mut world);
        let journey = world.resource::<Journey>();
        let animal = &journey.land.rooms[&key].creatures[&0];
        assert!(!journey.in_battle() && !animal.brain.hostility.player(PlayerId::HOST));
        let injured = animal.health.0 < 100.;
        assert_eq!(animal.brain.hostility.hostile_to(source), injured);
        if injured {
            return;
        }
    }
    panic!("slime never damaged the animal");
}

#[test]
#[ignore = "requires the compiled creature tables"]
fn a_remote_hit_provokes_witnesses_but_only_survivors_relay_the_attacker() {
    let (mut world, ..) = strike::mortal_target();
    let mut room = crate::creature::tests::arena();
    room.region = "random_plant".into();
    let mut rat = world.resource::<Room>().objects[0].clone();
    rat.enabled = true;
    rat.hp = 1.;
    rat.size = [1., 1.];
    let mut data = world.resource_mut::<CreatureData>();
    let stats = &mut data.entries.get_mut(&rat.id).unwrap().stats;
    stats.overlook = true;
    stats.vision = 1.;
    stats.hearing = 1.;
    for x in [3.5, 5.5, 1.5] {
        rat.center = [x, 1.5];
        room.objects.push(rat.clone());
    }
    for row in room.tiles.chunks_exact_mut(room.columns as usize) {
        row[2].solid = true;
        row[2].opacity = 1.;
    }
    let key = [-1, 0, 0];
    let nearby = [-2, 0, 0];
    let mut journey = Journey::default();
    journey.land.region.rooms.insert(key, room.clone());
    room.objects[0].hp = 500.;
    let actor = room.objects[0].actor.as_mut().unwrap();
    actor.spawn_hp = Some(500.);
    actor.alarm = "first_sighting".into();
    journey.land.region.rooms.insert(nearby, room);
    let mut hit = traps::explosion(vec2(3.5, 1.5), 1., 100., 0., Periodic::Discharge);
    hit.effects = HitEffects::plain();
    for at in [key, nearby] {
        journey
            .land
            .wake_room(at)
            .1
            .after
            .next
            .push(Blast::local(hit));
    }
    let mut schedule = arena_schedule(&mut world, journey);
    for _ in 0..6 {
        schedule.run(&mut world);
    }
    let journey = world.resource::<Journey>();
    let residents = &journey.land.rooms[&key].creatures;
    assert!(!residents.contains_key(&0));
    assert!(residents[&1].brain.hostility.player(PlayerId::HOST));
    assert!(!residents[&2].brain.hostility.player(PlayerId::HOST));
    assert!(!residents[&1].brain.tracks_player() && !journey.in_battle());
    let survivors = &journey.land.rooms[&nearby].creatures;
    assert!(journey.campaign.read().triggers.contains("first_sighting"));
    assert!(survivors[&0].brain.hostility.player(PlayerId::HOST));
    assert!(survivors[&2].brain.hostility.player(PlayerId::HOST));
    assert!(!survivors[&2].brain.tracks_player());
}

#[test]
#[ignore = "requires staged actor, weapon and muzzle data"]
fn scheduled_gunfire_is_audible_and_hits_only_the_local_target() {
    use crate::creature::tests::arena;
    let pack = crate::content::test_game();
    let region: Region = pack.decode("region").unwrap();
    let mut room = arena();
    room.region = "random_plant".into();
    let mut rat = region.encounters["molerat"].clone();
    rat.enabled = true;
    rat.hp = 1.;
    rat.size = [2., 2.];
    rat.center = [5.5, 2.];
    let mut shooter = rat.clone();
    rat.actor.as_mut().unwrap().no_agro = true;
    shooter.id = "raider1".into();
    shooter.hp = 100.;
    shooter.size = [1., 2.];
    shooter.center = [1.5, 2.];
    shooter.summoned = true;
    let actor = shooter.actor.as_mut().unwrap();
    actor.facing = 1;
    actor.equipped = Some(crate::room::LootSpec {
        origin: Default::default(),
        kind: GoodKind::Weapon,
        id: "rail".into(),
        variant: 0,
        quantity: crate::room::Quantity::Pristine,
        fall_sound: String::new(),
        size: [1., 1.],
    });
    room.objects = vec![shooter, rat];
    let key = [-1, 0, 0];
    let mut journey = Journey::default();
    journey.land.region.rooms.insert(key, room);
    let mut fade = Emergence::default();
    fade.finished(0.5);
    journey
        .land
        .rooms
        .entry(key)
        .or_default()
        .arrivals
        .insert(0, fade.for_return());
    let (mut app, avatar, hp) = gunfire_world(journey);
    let world = app.world_mut();
    // The half-second still due at departure elapses only while scheduled.
    for _ in 0..crate::SIMULATION_HZ {
        world.run_schedule(FixedPostUpdate);
    }
    world.resource_mut::<Journey>().land.wake_room(key);
    for _ in 1..crate::SIMULATION_HZ / 2 {
        world.run_schedule(FixedPostUpdate);
    }
    assert!(
        !world.resource::<Journey>().land.rooms[&key]
            .arrivals
            .is_empty()
    );
    assert!(world.resource::<Messages<SpatialCue>>().is_empty());
    world.run_schedule(FixedPostUpdate);
    assert!(
        world.resource::<Journey>().land.rooms[&key]
            .arrivals
            .is_empty()
    );
    for _ in 0..crate::SIMULATION_HZ * 8 {
        world.run_schedule(FixedPostUpdate);
        if world.resource::<Journey>().land.region.rooms[&key].objects[1].hp == 0. {
            break;
        }
    }
    let journey = world.resource::<Journey>();
    assert_eq!(journey.land.region.rooms[&key].objects[1].hp, 0.);
    assert!(!journey.in_battle());
    assert_eq!(world.get::<Vitals>(avatar).unwrap().health, hp);
    assert!(
        world
            .resource::<Messages<SpatialCue>>()
            .iter_current_update_messages()
            .any(|SpatialCue(Cue(_, gain), at)| at.x < 0. && (0.0..1.0).contains(gain))
    );
    assert!(
        world
            .resource::<Messages<crate::pulse::PulseFx>>()
            .is_empty()
    );
}

#[test]
#[ignore = "requires compiled creature and expedition tables"]
fn broken_security_fires_once_in_the_room_of_the_breach() {
    let (mut world, _, target, _) = strike::mortal_target();
    world.despawn(target);
    let mut gate = world.resource::<Room>().objects[0].clone();
    gate.kind = Kind::Door;
    gate.actor = None;
    gate.enabled = true;
    gate.center = [2.5, 2.];
    gate.size = [1., 2.];
    gate.hp = 60.;
    gate.threshold = 10.;
    let mut alarm = crate::room::Trap::mine(5);
    alarm.alarm = true;
    gate.trap = Some(alarm);
    let mut safe = gate.clone();
    safe.kind = Kind::Container;
    safe.sticky_target = true;
    safe.center = [5.5, 2.];
    let mut charge = crate::room::Trap::mine(2);
    charge.damage = 100.;
    safe.trap = Some(charge);
    let mut room = crate::creature::tests::arena();
    room.region = "random_plant".into();
    room.objects = vec![gate, safe];
    // The middle pod was shut down by hand before the alarm.
    for (i, opened) in [false, true, false].into_iter().enumerate() {
        let mut cell = room.objects[1].clone();
        cell.code = format!("cell{i}");
        cell.all_action = "robocell".into();
        cell.center = [1. + i as f32, 2.];
        cell.trap = None;
        cell.opened = opened;
        room.objects.push(cell);
    }
    room.set_door(0, false);
    let key = [-1, 0, 0];
    let mut journey = Journey::default();
    journey.land.region.encounters = crate::content::LIBRARIES["random_plant"].encounters.clone();
    journey.land.region.rooms.insert(key, room);
    let (_, cache) = journey.land.wake_room(key);
    let mut blast = traps::explosion(vec2(5.5, 2.), 1., 0., 100., Periodic::Discharge);
    blast.attached = Some(1);
    cache.after.next.push(Blast::local(blast));
    // The last shots have hit the door when the room's lease expires.
    // A queued blast in the same room has not yet hit the safe.
    for _ in 0..20 * crate::SIMULATION_HZ {
        journey.land.schedule.begin(journey.scene.at);
    }
    for y in 1..=2 {
        journey.land.resident_wall(
            key,
            crate::breakable::WallHit {
                cell: ivec2(2, y),
                damage: 60.,
                point: None,
                impulse: Vec2::ZERO,
                decal: 0,
                audible: false,
            },
        );
    }
    let mut schedule = arena_schedule(&mut world, journey);
    schedule.run(&mut world);
    {
        let mut journey = world.resource_mut::<Journey>();
        assert!(!journey.simulating(key));
        let objects = &journey.land.region.rooms[&key].objects;
        assert!(objects[0].broken && !objects[1].broken);
        assert_eq!(journey.land.rooms[&key].after.bells.len(), 1);
        assert_eq!(
            journey.land.rooms[&key]
                .arrivals
                .keys()
                .map(|&i| objects[i].code.as_str())
                .collect::<Vec<_>>(),
            ["cell0/robobrain", "cell2/robobrain"]
        );
        journey.land.wake_room(key);
    }
    schedule.run(&mut world);
    let journey = world.resource::<Journey>();
    let after = &journey.land.rooms[&key].after;
    assert!(after.alert.active() && !journey.scene.alert.active());
    assert_eq!(after.bells.len(), 1);
    assert!(
        journey.land.region.rooms[&key].objects[..2]
            .iter()
            .all(|o| o.broken && o.active_trap().is_none())
    );
    schedule.run(&mut world);
    let after = &world.resource::<Journey>().land.rooms[&key].after;
    assert!(after.next.is_empty());
    assert_eq!(after.bells.len(), 1);
}

#[test]
#[ignore = "requires compiled creature and explosive data"]
fn late_blast_stays_in_its_room_and_runs_once_on_either_side_of_a_return() {
    use bevy::ecs::system::RunSystemOnce;
    for immediate in [false, true] {
        let (mut world, avatar, _, east) = adjoining_rooms();
        world.init_resource::<crate::breakable::WallChanges>();
        world.init_resource::<Messages<TrapEffect>>();
        world.init_resource::<Messages<ItemTaken>>();
        world.init_resource::<Messages<CameraImpulse>>();
        world
            .resource_mut::<Time<Fixed>>()
            .advance_by(std::time::Duration::from_secs(1) / crate::SIMULATION_HZ);
        let cell = 2 * 8 + 3;
        world.resource_mut::<Room>().tiles[cell] = crate::room::Tile {
            solid: true,
            hp: 100.,
            threshold: 1.,
            ..default()
        };
        let blast = traps::explosion(vec2(3.5, 2.5), 0.9, 1., 20., Periodic::Discharge);
        // The first blast was resolved. Only the second, emitted by a
        // later trap or device, belongs to the departure queue.
        world.write_message(blast);
        world.run_system_once(burst::resolve).unwrap();
        assert_eq!(world.resource::<Room>().tiles[cell].hp, 80.);
        assert!(world.resource::<Messages<Burst>>().is_empty());
        world.write_message(blast);
        let mut actor = Player::new(vec2(7., 1.));
        actor.outward = Vec2::X;
        world.entity_mut(avatar).insert(actor);
        world.run_system_once(cross).unwrap();
        assert_eq!(world.resource::<Journey>().scene.at, east);
        assert!(world.resource::<Messages<Burst>>().is_empty());
        assert_eq!(
            world.resource::<Journey>().land.rooms[&[0; 3]]
                .after
                .next
                .len(),
            1
        );
        if !immediate {
            let hp = world.get::<Vitals>(avatar).unwrap().health;
            world.run_system_once(step).unwrap();
            assert_eq!(world.get::<Vitals>(avatar).unwrap().health, hp);
            assert!(world.resource::<Messages<Burst>>().is_empty());
        }
        let mut back = Player::new(vec2(1., 1.));
        back.outward = Vec2::NEG_X;
        world.entity_mut(avatar).insert(back);
        world.run_system_once(cross).unwrap();
        assert_eq!(world.resource::<Journey>().scene.at, [0; 3]);
        assert_eq!(
            world.resource::<Messages<Burst>>().len(),
            usize::from(immediate)
        );
        world.run_system_once(burst::resolve).unwrap();
        assert_eq!(world.resource::<Room>().tiles[cell].hp, 60.);
        assert!(world.resource::<Messages<Burst>>().is_empty());
    }
}

#[test]
#[ignore = "uses the compiled turret and explosive data"]
fn offscreen_player_mines_trigger_on_hostile_but_not_reprogrammed_turrets() {
    let (mut world, avatar, _, _) = adjoining_rooms();
    let tutorial: crate::room::Region = crate::content::test_game().decode("region").unwrap();
    let gun = tutorial
        .rooms
        .values()
        .flat_map(|r| &r.objects)
        .find(|o| o.is_turret() && o.id == "turret0")
        .unwrap();
    let spec = &world.resource::<PipData>().toss["mine"];
    let at = vec2(3.5, 1.5);
    let mine = toss::Toss::new(
        world
            .resource::<Catalog>()
            .find(GoodKind::Weapon, &spec.id, 0)
            .unwrap(),
        spec,
        world.get::<Vitals>(avatar).unwrap(),
        &strike::WeaponStats::support(1.),
        at,
        at,
        false,
    );
    let mut journey = Journey::default();
    for x in [-1, 1] {
        let mut room = crate::creature::tests::arena();
        let mut gun = gun.clone();
        gun.center = [4.5, 2.];
        if x == 1 {
            gun.actor.as_mut().unwrap().ai = "ally".into();
        }
        room.objects.push(gun);
        let key = [x, 0, 0];
        journey.land.region.rooms.insert(key, room);
        let (_, cache) = journey.land.wake_room(key);
        cache
            .motion
            .add_projectile(mine.clone(), Some(Health(10.)), None);
    }
    world.insert_resource(journey);
    let mut schedule = test_schedule(&mut world);
    for _ in 0..4 * crate::SIMULATION_HZ {
        schedule.run(&mut world);
    }
    let rooms = &world.resource::<Journey>().land.rooms;
    assert!(rooms[&[-1, 0, 0]].motion.projectiles.is_empty());
    assert_eq!(rooms[&[1, 0, 0]].motion.projectiles.len(), 1);
}

#[test]
#[ignore = "uses the compiled throw and inventory tables"]
fn falling_charges_remain_targets_and_attached_c4_joins_them_offscreen() {
    let (mut world, avatar, _, upper) = adjoining_rooms();
    let lower = [upper[0], upper[1] + 1, upper[2]];
    let mut journey = Journey::default();
    let mut source = crate::creature::tests::arena();
    for tile in &mut source.tiles[..6] {
        tile.hp = 10.;
    }
    source.tiles[6] = default();
    journey.land.region.rooms.insert(upper, source);
    journey
        .land
        .region
        .rooms
        .insert(lower, crate::creature::tests::arena());
    let (_, cache) = journey.land.wake_room(upper);
    let catalog = world.resource::<Catalog>();
    let data = world.resource::<PipData>();
    for (id, at) in [
        ("mine", vec2(1.5, 1.5)),
        ("mine", vec2(1.5, 2.8)),
        ("x37", vec2(4.5, 1.5)),
        ("exc4", vec2(6.5, 1.5)),
    ] {
        let mut item = toss::Toss::new(
            catalog.find(GoodKind::Weapon, id, 0).unwrap(),
            &data.toss[id],
            world.get::<Vitals>(avatar).unwrap(),
            &strike::WeaponStats::support(1.),
            at,
            at,
            false,
        );
        if id == "x37" {
            item.trigger();
        }
        let health = item.placed().then_some(Health(3.));
        cache.motion.add_projectile(item, health, None);
    }
    world.insert_resource(journey);
    let mut schedule = test_schedule(&mut world);
    for _ in 0..crate::SIMULATION_HZ / 2 {
        schedule.run(&mut world);
    }
    // Remove the terrain under already settled mines. C4 is sticky, so it
    // starts above an open shaft instead.
    {
        let mut journey = world.resource_mut::<Journey>();
        let charges = &journey.land.rooms[&upper].motion.projectiles;
        assert_eq!(charges.len(), 3);
        assert!(charges[1].item.foot().y > charges[0].item.foot().y);
        let source = journey.land.region.rooms.get_mut(&upper).unwrap();
        for i in 0..6 {
            source.open_breach(i);
        }
    }
    for _ in 0..crate::SIMULATION_HZ {
        schedule.run(&mut world);
    }
    let journey = world.resource::<Journey>();
    assert!(journey.land.rooms[&upper].motion.projectiles.is_empty());
    let landed = &journey.land.rooms[&lower].motion.projectiles;
    assert_eq!(landed.len(), 4);
    let mut stack = landed.iter().filter(|p| p.item.center().x < 2.);
    let bottom = stack.next().unwrap().item.foot().y;
    let top = stack.next().unwrap().item.foot().y;
    assert!(top > bottom);
    for p in landed {
        let hp = p.hp.expect("each casing can be shot after landing");
        let armed = p.item.mechanism(Some(&hp)).is_none();
        let name = &world.resource::<Catalog>().get(p.item.gear).name;
        assert_eq!(armed, name.as_ref() == "x37");
        assert_eq!(hp.0, if p.item.placed() { 3. } else { 10. });
    }
    assert_eq!(journey.land.resident_devices(lower, 100, 1).count(), 0);
    assert_eq!(journey.land.resident_devices(lower, 2, 1).count(), 4);
}

#[test]
#[ignore = "uses the compiled explosive data"]
fn return_before_the_next_fuse_tick_releases_only_the_destroyed_charge() {
    let (mut world, avatar, _, _) = adjoining_rooms();
    let data = world.resource::<PipData>();
    let catalog = world.resource::<Catalog>();
    let spec = &data.toss["x37"];
    let at = vec2(3.5, 2.);
    let mine = toss::Toss::new(
        catalog.find(GoodKind::Weapon, &spec.id, 0).unwrap(),
        spec,
        world.get::<Vitals>(avatar).unwrap(),
        &strike::WeaponStats::support(1.),
        at,
        at,
        false,
    );
    let mut motion = RoomMotion::default();
    for hp in [0., 1.] {
        motion.add_projectile(mine.for_departure().unwrap(), Some(Health(hp)), None);
    }
    let mut window = Window::default();
    window.finish_charges(&mut motion, data, catalog);
    window.finish_charges(&mut motion, data, catalog);
    assert_eq!(motion.projectiles.len(), 1);
    assert!(motion.projectiles[0].hp.unwrap().alive());
    assert_eq!(window.next.len(), 1);
    window.resume(&mut world.commands());
    window.resume(&mut world.commands());
    world.flush();
    assert_eq!(world.resource::<Messages<Burst>>().len(), 1);
}

#[test]
#[ignore = "uses the compiled grenade and creature tables"]
fn a_grenade_left_in_the_departure_room_hits_residents_and_switches_once() {
    let (mut world, _, _, _) = strike::mortal_target();
    let mut room = crate::creature::tests::arena();
    room.region = "random_plant".into();
    let mut enemy = world.resource::<Room>().objects[0].clone();
    let center = vec2(3.5, 1.5);
    enemy.enabled = true;
    enemy.center = center.into();
    enemy.hp = 1.;
    let stats = world.query::<&Vitals>().single(&world).unwrap();
    let frag = &world.resource::<PipData>().toss["grenade"];
    let ticks = frag.ticks;
    let gear = world
        .resource::<Catalog>()
        .find(GoodKind::Weapon, &frag.id, 0)
        .unwrap();
    let mut modifiers = strike::WeaponStats::support(1.);
    modifiers.effects.owner = PlayerId(1);
    let grenade = toss::Toss::new(gear, frag, stats, &modifiers, center, center, false);
    let mut switch = enemy.clone();
    switch.kind = Kind::Button;
    switch.actor = None;
    switch.hp = 0.;
    switch.impact = Some(crate::room::ImpactSwitch {
        damage_type: Some(frag.kind),
    });
    room.objects = vec![enemy, switch];
    let key = [-1, 0, 0];
    let mut journey = Journey::default();
    journey.land.region.rooms.insert(key, room);
    let (_, cache) = journey.land.wake_room(key);
    cache
        .motion
        .add_projectile(grenade.for_departure().unwrap(), None, None);
    let mut schedule = arena_schedule(&mut world, journey);
    for _ in 0..u32::from(ticks) * crate::SIMULATION_HZ / REFERENCE_HZ as u32 {
        schedule.run(&mut world);
    }
    let journey = world.resource::<Journey>();
    let cache = &journey.land.rooms[&key];
    assert!(cache.motion.projectiles.is_empty());
    assert_eq!(journey.land.region.rooms[&key].objects[0].hp, 0.);
    let kills = world.resource::<Messages<quests::Change>>();
    assert_eq!(
        kills
            .iter_current_update_messages()
            .filter(|change| { matches!(change, quests::Change::Defeat(id) if *id == gear) })
            .count(),
        1
    );
    assert_eq!(
        cache
            .motion
            .pending
            .iter()
            .filter(|t| matches!(t, Trigger::Use(1, PlayerId(1))))
            .count(),
        1
    );
    assert!(world.resource::<Messages<Trigger>>().is_empty());
    // No return trip or room-local script should be needed for the journal.
    let guide = journey.land.region.rooms[&key].objects[0]
        .actor
        .as_ref()
        .unwrap()
        .guide
        .unwrap();
    let id = world.resource::<PipData>().bestiary[guide].id.clone();
    world.init_resource::<Messages<Cue>>();
    world.init_resource::<Time<Real>>();
    let mut journal = Schedule::default();
    journal.add_systems(quests::resolve);
    journal.run(&mut world);
    assert_eq!(
        world.resource::<Journey>().campaign.read().defeats.get(&id),
        Some(&1)
    );
}

#[test]
#[ignore = "uses the compiled mines and shot profiles"]
fn previous_room_keeps_a_local_chain_and_never_hits_the_player() {
    let game = crate::content::test_game();
    let region: crate::room::Region = game.decode("region").unwrap();
    let mut mine = region
        .encounters
        .into_values()
        .find(|o| o.kind == Kind::Mine)
        .unwrap();
    let (mut world, _, _, _) = strike::mortal_target();
    let mut room = crate::creature::tests::arena();
    room.region = "random_plant".into();
    mine.center = [3.5, 1.5];
    mine.enabled = true;
    mine.opened = false;
    mine.hp = 1.;
    let charge = mine.hazard.as_mut().unwrap();
    charge.damage_type = 4;
    charge.damage = 1000.;
    charge.delay = 1.;
    let mut first = mine.clone();
    first.arm_countdown();
    mine.center[0] += 1.;
    let mut enemy = world.resource::<Room>().objects[0].clone();
    enemy.enabled = true;
    enemy.hp = 1.;
    enemy.center = first.center;
    let xp = enemy.defeat_xp();
    let mut guard = enemy.clone();
    guard.actor.as_mut().unwrap().player_guard = true;
    room.objects = vec![first, mine, enemy, guard];
    let at = [-1, 0, 0];
    {
        let mut journey = world.resource_mut::<Journey>();
        journey.land.region.rooms.insert(at, room);
        let (_, cache) = journey.land.wake_room(at);
        cache.motion.sensors.insert(0, default());
        cache.motion.sensors.insert(1, default());
    }
    let mut schedule = test_schedule(&mut world);
    let hp = world.query::<&Vitals>().single(&world).unwrap().health;
    let current_hp = world.resource::<Room>().objects[0].hp;
    // A one-frame fuse expires on the fifth 128 Hz tick. Using 1/30 s
    // as a Duration would truncate it just short of a reference frame.
    for _ in 0..crate::SIMULATION_HZ / REFERENCE_HZ as u32 {
        schedule.run(&mut world);
        let journey = world.resource_mut::<Journey>().into_inner();
        let room = &journey.land.region.rooms[&at];
        assert!(!room.objects[0].broken && room.objects[1].hp > 0.);
        assert!(
            !journey
                .land
                .rooms
                .get_mut(&at)
                .unwrap()
                .prepare_step(room, &[], None)
        );
    }
    schedule.run(&mut world);
    let pair = &world.resource::<Journey>().land.region.rooms[&at].objects;
    assert!(pair[0].broken);
    assert!(!pair[1].broken);
    assert_eq!(pair[1].hp, 0.);
    assert_eq!((pair[2].hp, pair[3].hp), (0., 0.));
    schedule.run(&mut world);
    assert!(world.resource::<Journey>().land.region.rooms[&at].objects[1].broken);
    assert_eq!(world.query::<&Vitals>().single(&world).unwrap().health, hp);
    assert_eq!(world.resource::<Room>().objects[0].hp, current_hp);
    assert_eq!(world.resource::<Messages<Trigger>>().len(), 0);
    let sounds = world.resource::<Messages<SpatialCue>>();
    assert!(
        sounds
            .iter_current_update_messages()
            .any(|SpatialCue(Cue(_, gain), point)| point.x < 0. && (0.0..1.0).contains(gain))
    );
    let rewards = world.resource::<Messages<Experience>>();
    assert_eq!(rewards.len(), 1);
    let reward = rewards.iter_current_update_messages().next().unwrap();
    assert_eq!(reward.amount, xp);
    assert!(reward.center.is_none());
}

#[test]
#[ignore = "uses the compiled creature tables"]
fn adjacent_deaths_chain_once_from_spider_to_plasma_to_pink_cloud() {
    let region: crate::room::Region = crate::content::test_game().decode("region").unwrap();
    let (mut world, ..) = strike::mortal_target();
    let mut room = crate::creature::tests::arena();
    room.region = "random_plant".into();
    for (id, x) in [("msp", 1.), ("roller2", 3.5), ("zombie8", 6.75)] {
        let mut obj = region.encounters[id].clone();
        obj.enabled = true;
        obj.center = [x, 1. + 0.5 * obj.size[1]];
        obj.hp = 1.;
        room.objects.push(obj);
    }
    let key = [-1, 0, 0];
    let mut journey = world.resource_mut::<Journey>();
    journey.land.region.rooms.insert(key, room);
    // A local hit kills only the spider. The roller must rupture to reach
    // the ghoul, whose plasma death leaves no body that could rise again.
    let (_, cache) = journey.land.wake_room(key);
    cache
        .after
        .impacts
        .push(RemoteHit::Environment(0, 1000., 4));
    let mut schedule = test_schedule(&mut world);
    for kind in [4, 6, 19] {
        schedule.run(&mut world);
        let after = &world.resource::<Journey>().land.rooms[&key].after;
        assert_eq!(after.next.len(), 1, "expected blast type {kind}");
        assert_eq!(after.next[0].hit.kind, kind);
    }
    schedule.run(&mut world);
    let after = &world.resource::<Journey>().land.rooms[&key].after;
    assert!(after.next.is_empty());
    assert!(matches!(after.tails.as_slice(), [tail] if tail.left == 14));
}

#[test]
#[ignore = "uses the compiled creature tables"]
fn sleeping_pauses_ghoul_revival_and_a_hot_room_waits_for_headroom() {
    let (mut world, _, _, _) = strike::mortal_target();
    let mut obj = world.resource::<Room>().objects[0].clone();
    let (id, species) = world
        .resource::<CreatureData>()
        .entries
        .iter()
        .find(|(_, s)| s.stats.corpse && s.stats.resurrects)
        .unwrap();
    obj.id.clone_from(id);
    obj.enabled = true;
    obj.hp = 120.;
    obj.initialize_unit(Some(0.));
    obj.size = [1., 3.];
    let hp = obj.full_health();
    let feet = vec2(3.5, 1.);
    let mut brain = Brain::default();
    let (mut body, pos, resistance) = Death::Physical
        .body_parts(feet, species, &mut brain, 0.)
        .unwrap();
    for _ in 0..274 {
        body.step_revival(|_| unreachable!());
    }
    let mut rest = ResidentsAtRest::default();
    obj.remember_corpse();
    rest.motion.keep_body(Prop(0), pos, brain, resistance, body);
    let mut room = crate::creature::tests::arena();
    room.objects.push(obj);
    let ceiling = 3 * room.columns as usize + 3;
    room.tiles[ceiling].solid = true;
    let key = [-1, 0, 0];
    {
        let mut journey = world.resource_mut::<Journey>();
        journey.land.rooms.insert(key, rest);
        journey.land.region.rooms.insert(key, room);
    }
    world.insert_resource(crate::creature::tests::arena());
    let mut schedule = test_schedule(&mut world);
    let mut second = |world: &mut World| {
        for _ in 0..crate::SIMULATION_HZ {
            schedule.run(world);
        }
    };
    second(&mut world);
    assert!(world.resource::<Messages<SpatialCue>>().is_empty());
    world.resource_scope(|world, mut journey: Mut<Journey>| {
        journey
            .land
            .rescale_rooms(2, world.resource::<CreatureData>());
    });
    world.resource_mut::<Journey>().land.schedule.touch(key);
    second(&mut world);
    assert!(
        world.resource::<Journey>().land.rooms[&key]
            .creatures
            .is_empty()
    );
    assert_eq!(
        world
            .resource::<Messages<SpatialCue>>()
            .iter_current_update_messages()
            .filter(|SpatialCue(Cue(name, _), _)| name == "zombie_res")
            .count(),
        1,
    );
    world
        .resource_mut::<Journey>()
        .land
        .region
        .rooms
        .get_mut(&key)
        .unwrap()
        .tiles[ceiling]
        .hp = 10.;
    second(&mut world);
    let journey = world.resource::<Journey>();
    let cache = &journey.land.rooms[&key];
    assert!(!journey.land.region.rooms[&key].tiles[ceiling].solid);
    assert!(cache.motion.corpses.is_empty());
    let risen = &journey.land.region.rooms[&key].objects[0];
    assert!(risen.hp > hp);
    assert_eq!(cache.creatures[&0].health.0, risen.hp);
    assert_eq!(
        cache.creatures[&0].brain.combat_level(),
        risen.encounter_level()
    );
    assert_eq!(cache.creatures[&0].position.0, feet + Vec2::Y * 1.5);
    assert!(cache.motion.pending.is_empty());
    assert!(world.resource::<Messages<Experience>>().is_empty());
}

#[test]
#[ignore = "uses the compiled creature tables"]
fn contact_immunity_expires_after_a_body_comes_to_rest() {
    let (mut world, ..) = strike::mortal_target();
    let mut room = crate::creature::tests::arena();
    let mut obj = world.resource::<Room>().objects[0].clone();
    obj.enabled = true;
    let mut brain = Brain::default();
    let species = &world.resource::<CreatureData>().entries[&obj.id];
    // Spend part of the same immunity window falling and the rest grounded.
    let (body, pos, resistance) = Death::Physical
        .body_parts(vec2(3.5, 2.), species, &mut brain, 0.)
        .unwrap();
    assert!(brain.try_ram());
    let key = [-1, 0, 0];
    let mut journey = Journey::default();
    obj.remember_corpse();
    journey.land.rooms.entry(key).or_default().motion.keep_body(
        Prop(0),
        pos,
        brain,
        resistance,
        body,
    );
    room.objects.push(obj);
    let region: Region = crate::content::test_game().decode("region").unwrap();
    let mut chest = region
        .rooms
        .into_values()
        .flat_map(|r| r.objects)
        .find(|o| o.kind == Kind::Container && o.has_body() && !o.broken)
        .unwrap();
    chest.enabled = true;
    chest.size = [1.5, 0.75];
    chest.center = [3.5, 1.375];
    chest.angle = 0.;
    room.objects.push(chest);
    journey.land.region.rooms.insert(key, room);
    journey.land.schedule.touch(key);
    let mut schedule = arena_schedule(&mut world, journey);
    let expiry = (20 * crate::SIMULATION_HZ).div_ceil(REFERENCE_HZ as u32);
    for tick in 1..=expiry {
        schedule.run(&mut world);
        let motion = &world.resource::<Journey>().land.rooms[&key].motion;
        let brain = &motion.corpses[0].1.brain;
        assert!(motion.scene.is_none());
        if tick == expiry {
            assert!(brain.standing() && brain.rides(1));
        }
        assert_eq!(brain.accepts_box(), tick == expiry);
    }
    let mut journey = world.resource_mut::<Journey>();
    journey
        .land
        .region
        .rooms
        .get_mut(&key)
        .unwrap()
        .objects
        .pop();
    let motion = &mut journey.land.rooms.get_mut(&key).unwrap().motion;
    let supported = motion.corpses[0].1.position.0.y;
    motion.remove_body(1);
    schedule.run(&mut world);
    let fallen = &world.resource::<Journey>().land.rooms[&key].motion.corpses[0].1;
    assert!(!fallen.brain.rides(1) && fallen.position.0.y < supported);
}

#[test]
#[ignore = "uses the compiled creature and affliction tables"]
fn quiet_residents_soak_without_waking_physics() {
    let (world, ..) = strike::mortal_target();
    let data = world.resource::<PipData>();
    let species = world.resource::<CreatureData>();
    let mut room = crate::creature::tests::arena();
    let mut obj = world.resource::<Room>().objects[0].clone();
    obj.enabled = true;
    obj.size = [1., 2.];
    obj.center = [2.5, 2.25];
    let mut residents = ResidentsAtRest::default();
    residents
        .creatures
        .insert(0, SleepingCreature::new(&room, &obj, species, false));
    room.objects.push(obj);
    room.tiles[8 + 2].water = true;
    let pulse = Some((species, data));
    let fire = |r: &ResidentsAtRest| r.creatures[&0].brain.ailments.damage_taken(None, 10., 3);
    // The feet are above the floor. Ankle contact conducts, but does not
    // suspend gravity, and drains the partial soaking clock.
    for (swimming, frames) in [(true, 80), (false, 10), (true, 29)] {
        room.tiles[16 + 2].water = swimming;
        for _ in 0..frames {
            assert_eq!(residents.prepare_step(&room, &[], pulse), !swimming);
            assert_eq!(residents.prepare_step(&room, &[], None), !swimming);
        }
        assert!(!residents.creatures[&0].brain.airborne());
        assert_eq!(fire(&residents), 10.);
    }
    assert!(!residents.prepare_step(&room, &[], pulse));
    assert_eq!(fire(&residents), 7.5);
    room.tiles[8 + 2].water = false;
    room.tiles[16 + 2].water = false;
    assert!(residents.prepare_step(&room, &[], pulse));
    assert!(residents.creatures[&0].brain.airborne());
    assert_eq!(fire(&residents), 7.5);
}

#[test]
#[ignore = "uses the compiled creature and affliction tables"]
fn previous_room_resolves_fire_on_cached_bodies_and_respects_blast_target_scope() {
    let (mut world, _, _, _) = strike::mortal_target();
    let mut room = crate::creature::tests::arena();
    let center = vec2(3.5, 1.5);
    let mut enemy = world.resource::<Room>().objects[0].clone();
    enemy.enabled = true;
    enemy.hp = 100.;
    enemy.center = vec2(6., 1.5).into();
    let data = world.resource::<CreatureData>();
    let mut old = ResidentsAtRest::default();
    let mut living = SleepingCreature::new(&room, &enemy, data, false);
    living.brain.ailments.weapon_effect(
        crate::pip_data::Affliction::Burning,
        10.,
        None,
        world.resource::<PipData>(),
    );
    old.creatures.insert(1, living);
    let mut dead = enemy.clone();
    let mut brain = Brain::default();
    let (body, _, resistance) = Death::Physical
        .body_parts(
            center,
            &data.entries[&dead.id],
            &mut brain,
            1.2 * dead.full_health(),
        )
        .unwrap();
    assert!(!body.reforming());
    // The body is no longer at the authored spawn point.
    dead.remember_corpse();
    old.motion
        .keep_body(Prop(0), Position(center), brain, resistance, body);
    let mut switch = enemy.clone();
    switch.kind = Kind::Button;
    switch.actor = None;
    switch.hp = 0.;
    switch.center = center.into();
    switch.impact = Some(crate::room::ImpactSwitch {
        damage_type: Some(3),
    });
    room.objects = vec![dead, enemy, switch];
    let mut fire = traps::explosion(center, 1., 5., 0., Periodic::Discharge);
    fire.kind = 3;
    old.after.next.push(Blast::local(Burst {
        center: vec2(0., 4.),
        ..fire
    }));
    let key = [-1, 0, 0];
    {
        let mut journey = world.resource_mut::<Journey>();
        journey.land.rooms.insert(key, old);
        journey.land.schedule.touch(key);
        journey.land.region.rooms.insert(key, room);
    }
    world.insert_resource(crate::creature::tests::arena());
    let mut schedule = test_schedule(&mut world);
    schedule.run(&mut world);
    {
        let mut journey = world.resource_mut::<Journey>();
        let cache = journey.land.rooms.get_mut(&key).unwrap();
        assert_eq!(cache.motion.corpses.len(), 1);
        assert!(cache.motion.pending.is_empty());
        cache.after.next.push(Blast::local(fire));
    }
    for _ in 0..crate::SIMULATION_HZ / REFERENCE_HZ as u32 {
        schedule.run(&mut world);
    }
    let cache = &world.resource::<Journey>().land.rooms[&key];
    assert!(cache.motion.corpses.is_empty());
    assert!(matches!(
        cache.motion.pending.as_slice(),
        [Trigger::Use(2, _)]
    ));
    assert!(cache.creatures[&1].health.alive() && cache.creatures[&1].health.0 < 100.);
    assert!(world.resource::<Messages<Experience>>().is_empty());
    assert!(world.resource::<Messages<Trigger>>().is_empty());
}
