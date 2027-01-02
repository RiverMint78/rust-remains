use super::*;

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled creatures and character rules"]
fn returning_corpse_keeps_its_pose_and_can_break_without_another_kill() {
    let (mut world, mut hit, target, pos) = strike::mortal_target();
    let body = strike::kill_target(&mut world, &mut hit, target, pos);

    let mut room = world.remove_resource::<Room>().unwrap();
    let obj = &mut room.objects[0];
    obj.enabled = true;
    let full = obj.full_health();
    let moved = Position(pos + Vec2::X);
    let mut motion = RoomMotion::default();
    let (brain, resistance) = world
        .entity_mut(target)
        .take::<(Brain, Resistance)>()
        .unwrap();
    let movable = resistance.available_for_lift();
    obj.remember_corpse();
    motion.keep_body(Prop(0), moved, brain, resistance, body);
    assert_eq!(motion.corpses.len(), 1);
    assert!(!obj.spawns_entity());
    assert_eq!(obj.full_health(), full);
    world.despawn(target);
    motion.restore_bodies(&mut world.commands(), &room);
    world.insert_resource(room);
    world.flush();
    assert!(motion.corpses.is_empty());
    let (entity, position, hp, restored, lift) = world
        .query::<(Entity, &Position, &Health, &Remains, &Resistance)>()
        .single(&world)
        .unwrap();
    assert!(!hp.alive());
    assert_eq!(position.0, moved.0);
    assert_eq!(restored.selection, body.selection);
    assert_eq!(lift.available_for_lift(), movable);
    support_hit(&mut world.commands(), entity, moved.0, 1000., 2);
    world.flush();
    hit.run(&mut world);
    assert!(world.get::<Remains>(entity).is_none());
    assert_eq!(world.resource::<Messages<Experience>>().len(), 1);
    assert_eq!(world.resource::<Messages<Trigger>>().len(), 1);
}

#[test]
fn combat_music_requires_a_scored_sighting_and_resumes_after_the_tail() {
    use crate::creature::CombatTrack;
    let mut journey = Journey::default();
    let ordinary = CombatTrack {
        name: "combat_1".into(),
        priority: 1,
        boss: false,
    };
    let boss = CombatTrack {
        name: "boss_1".into(),
        priority: 1,
        boss: true,
    };
    journey.spotted(PlayerId::HOST, None);
    assert!(journey.in_battle());
    assert_eq!(journey.scene.score.track(false), None);
    journey.spotted(PlayerId::HOST, Some(&ordinary));
    assert_eq!(journey.scene.score.track(true), None);
    assert_eq!(journey.scene.score.track(false), Some("combat_1"));
    journey.scene.score.advance(209.);
    journey.spotted(PlayerId::HOST, Some(&ordinary));
    journey.scene.score.advance(209.);
    assert_eq!(journey.scene.score.track(false), Some("combat_1"));
    journey.scene.score.advance(1.);
    assert_eq!(journey.scene.score.track(false), None);
    journey.spotted(PlayerId::HOST, Some(&boss));
    journey.spotted(PlayerId::HOST, Some(&ordinary));
    journey.scene.score.advance(300.);
    assert_eq!(journey.scene.score.track(false), Some("boss_1"));
    journey.scene.score.boss_defeated(&boss);
    journey.scene.score.advance(89.);
    assert_eq!(journey.scene.score.track(false), Some("boss_1"));
    journey.scene.score.advance(1.);
    assert_eq!(journey.scene.score.track(false), None);
}

#[test]
fn a_pursuit_carries_only_the_target_players_remaining_combat_time() {
    let mut source = Journey::default();
    let mut destination = Journey::default();
    let guest = PlayerId(7);
    source.spotted(guest, None);
    source.spotted(PlayerId::HOST, None);
    source.enemy_died(guest);
    let left = source.scene.take_combat(guest);
    assert_eq!(left, 30.);
    assert!(source.in_battle() && !source.in_combat(guest));
    destination.scene.resume_combat(guest, left);
    assert!(destination.in_combat(guest) && !destination.in_combat(PlayerId::HOST));
    assert_eq!(source.scene.take_combat(PlayerId::HOST), 120.);
    assert!(!source.in_battle());
}

#[test]
fn cliff_rescue_avoids_an_airborne_teammates_pit() {
    let mut room = crate::creature::tests::arena();
    room.tiles[..6].fill(default());
    let anchor = vec2(2., 2.);
    let size = vec2(1.25, 1.75);
    assert_eq!(room.safe_feet(anchor, size), Some(anchor));
    assert_eq!(room.rescue_feet(anchor, size), Some(vec2(6., 1.)));

    // The nearest floor is behind a wall. Use the visible side of the pit.
    room.tiles[0].solid = true;
    for tile in room.tiles.iter_mut().skip(5).step_by(8) {
        tile.solid = true;
    }
    assert_eq!(room.rescue_feet(vec2(4.25, 1.), size), Some(vec2(1., 1.)));
}

#[test]
fn narrow_entry_seats_the_whole_body_without_crossing_a_wall() {
    let mut room = crate::creature::tests::arena();
    room.tiles[room.columns as usize + 2].solid = true;
    let size = vec2(30. / TILE, 17. / TILE);
    for (edge, side) in [(2., -1.), (3., 1.)] {
        let flush = vec2(edge + side * size.x * 0.5, 1.);
        let entry =
            |px: f32| Journey::entry_feet(&room, flush - Vec2::X * (side * px / TILE), size);
        assert_eq!(entry(0.), Some(flush));
        assert_eq!(entry(1.), Some(flush));
        assert_eq!(entry(2.), Some(flush));
        assert_eq!(entry(3.), None);
    }
}

#[test]
fn shared_entry_fits_different_bodies_and_stops_at_walls_and_pits() {
    let mut room = crate::creature::tests::arena();
    let feet = vec2(4., 1.);
    let size = Player::new(feet).size(&room);
    let mut rat = Player::new(feet);
    rat.reshape(feet, true);
    let mut occupied = vec![(feet, size)];
    for body in [rat.size(&room), size, size] {
        let at = room.beside_entry(feet, body, &occupied);
        assert!(room.clear_for(at, body));
        for &(other, bounds) in &occupied {
            assert!((other.x - at.x).abs() >= (bounds.x + body.x) * 0.5);
        }
        occupied.push((at, body));
    }

    let ledge = vec2(4.5, 1.);
    room.tiles[8 + 3].solid = true;
    room.tiles[5].solid = false;
    assert_eq!(
        room.beside_entry(ledge, Vec2::ONE, &[(ledge, Vec2::ONE)]),
        ledge
    );
}

#[test]
fn a_blocked_side_exit_does_not_catch_a_fall_at_the_corner() {
    let mut room = crate::creature::tests::arena();
    room.tiles.fill(default());
    let mut journey = Journey::default();
    let mut actor = Player::new(vec2(room.player.width * 0.5, 0.));
    actor.outward = -Vec2::ONE;
    let focus = Focus::default();
    assert!(matches!(
        journey.exit(&room, &actor, &focus),
        Some(Boundary::Fall)
    ));
    let neighbors = &mut journey.land.region.rooms;
    neighbors.insert([0, 1, 0], room.clone());
    neighbors.insert([-1, 0, 0], crate::creature::tests::arena());
    assert!(matches!(
        journey.exit(&room, &actor, &focus),
        Some(Boundary::Passage([0, 1, 0], _))
    ));
    journey.land.region.rooms.insert([-1, 0, 0], room.clone());
    assert!(matches!(
        journey.exit(&room, &actor, &focus),
        Some(Boundary::Passage([-1, 0, 0], _))
    ));
    actor.feet = vec2(
        room.columns as f32 - room.player.width * 0.5,
        room.rows as f32 - actor.height(&room),
    );
    actor.outward = Vec2::ONE;
    journey.land.region.rooms.insert([0, -1, 0], room.clone());
    assert!(matches!(
        journey.exit(&room, &actor, &focus),
        Some(Boundary::Passage([0, -1, 0], _))
    ));
}

#[test]
fn unfinished_actions_stop_at_a_passage_but_not_a_cliff() {
    use crate::motor::{HoofStroke, Strike};
    let mut room = crate::creature::tests::arena();
    room.tiles.fill(default());
    let mut journey = Journey::default();
    journey.land.region.rooms.insert([1, 0, 0], room.clone());
    let mut actor = Player::new(vec2(7., 1.));
    actor.outward = Vec2::X;
    let mut focus = Focus::default();
    actor.strike = Some(Strike {
        stroke: HoofStroke::Front,
        facing: 1,
        elapsed: 0.,
    });
    assert_eq!(journey.exit(&room, &actor, &focus), None);
    actor.strike = None;
    focus.working = Some(Work {
        entity: Entity::PLACEHOLDER,
        started: default(),
        remaining: 1.,
        duration: 1.,
        sound: None,
        action: interaction::WorkAction::Use,
    });
    assert_eq!(journey.exit(&room, &actor, &focus), None);
    actor.outward = Vec2::NEG_Y;
    assert_eq!(journey.exit(&room, &actor, &focus), Some(Boundary::Fall));
    focus.working = None;
    actor.outward = Vec2::X;
    assert!(matches!(
        journey.exit(&room, &actor, &focus),
        Some(Boundary::Passage(..))
    ));
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled creature tables"]
fn rapid_round_trip_only_displays_shots_from_the_final_visit() {
    use crate::{
        creature::view::ElectricArc,
        pulse::{Gunner, PulseFx},
    };
    use bevy::ecs::system::RunSystemOnce;
    let (mut world, avatar, _, east) = adjoining_rooms();
    world.init_resource::<Messages<ElectricArc>>();
    world.init_resource::<Messages<CombatNumber>>();
    world.init_resource::<RoomVisit>();
    world.clear_trackers();
    // Same room name and resident index, two fixed updates, no draw between.
    let flash = |x| PulseFx::Cast {
        gunner: Gunner::Resident(0),
        symbol: "laser".into(),
        at: vec2(x, 2.),
        angle: 0.,
    };
    for (x, direction, to) in [(7., Vec2::X, east), (1., Vec2::NEG_X, [0; 3])] {
        let mut actor = Player::new(vec2(x, 1.));
        actor.outward = direction;
        world.entity_mut(avatar).insert(actor);
        world.write_message(flash(x));
        world.write_message(CombatNumber {
            kind: NumberKind::Periodic,
            center: vec2(x, 2.),
            amount: 5.,
            time: 0.,
        });
        world.write_message(ElectricArc::Column {
            center: vec2(x, 1.),
            height: 2.,
        });
        world.run_system_once(cross).unwrap();
        assert_eq!(world.resource::<Journey>().scene.at, to);
    }
    world.write_message(flash(3.));
    let pulses = world.resource::<Messages<PulseFx>>();
    assert_eq!(pulses.len(), 1);
    assert!(
        matches!(pulses.iter_current_update_messages().next(), Some(PulseFx::Cast { at, .. }) if at.x == 3.)
    );
    assert!(world.resource::<Messages<ElectricArc>>().is_empty());
    assert!(world.resource::<Messages<CombatNumber>>().is_empty());
    assert_eq!(world.resource::<RoomVisit>().0, 2);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled creature and weapon tables"]
fn occupied_visit_rebinds_the_boss_and_keeps_timers_and_flights_across_handoffs() {
    let (mut world, _, target, east) = adjoining_rooms();
    let guest = PlayerId(1);
    let mut source = world.resource_mut::<Room>();
    source.train = true;
    source.objects[0].enabled = true;
    let mut button = source.objects[0].clone();
    button.kind = Kind::Button;
    button.opened = true;
    button.auto_close = 4.;
    source.objects.push(button);
    world.spawn((Prop(1), Position(Vec2::ONE), events::AutoClose(1.5, guest)));
    let mut journey = world.resource_mut::<Journey>();
    journey.set_occupied([0; 3], true);
    journey.scene.boss = Some(target);
    journey.spotted(guest, None);
    for round in 1..=2 {
        world.resource_scope(|world, mut flights: Mut<ranged::Flights>| {
            let pip = world.resource::<crate::pip_data::PipData>();
            flights.companion(
                (guest, Entity::PLACEHOLDER),
                "p10mm",
                &pip.ranged["p10mm"][0],
                Vec2::ONE,
                0.,
            );
        });
        for to in [east, [0; 3]] {
            world
                .run_system_cached_with(
                    enter_primary,
                    Passage {
                        to,
                        feet: vec2(3., 1.),
                        arrival: Arrival::Recall,
                    },
                )
                .unwrap();
        }
        let boss = world.resource::<Journey>().scene.boss.unwrap();
        assert_ne!(boss, target);
        assert_eq!(world.get::<Health>(boss).unwrap().0, 1.);
        let clock = world.query::<&events::AutoClose>().single(&world).unwrap();
        assert_eq!((clock.0, clock.1), (1.5, guest));
        assert_eq!(world.resource::<ranged::Flights>().paths().count(), round);
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled mines and creature tables"]
fn room_mine_keeps_scanning_until_reentry_and_remembers_light_step() {
    use bevy::ecs::system::RunSystemOnce;
    let (mut world, _, _, east) = adjoining_rooms();
    let game = crate::content::test_game();
    let region: Region = game.decode("region").unwrap();
    let data = &crate::content::PIP;
    let mut mine = region
        .encounters
        .into_values()
        .find(|o| o.kind == Kind::Mine && data.toss[&o.id].sensor > 0.)
        .unwrap();
    mine.enabled = true;
    mine.opened = false;
    mine.center = [3.5, 1.5];
    let spec = &data.toss[&mine.id];
    let mut probe = Room::test_grid(5, 5);
    probe.objects.push(mine.clone());
    let mut sample = |clock: &mut hazards::Clock| {
        probe.objects[0].opened = false;
        clock.step_offscreen(
            &mut probe,
            0,
            spec,
            1.,
            |_, scan| scan.trips(hazards::proximity::PLAYER, 1, 1.),
            &mut |_, _| {},
        );
        probe.objects[0].opened
    };
    // Fifty wake frames and forty frames of exposure use up Light Step.
    let mut clock = hazards::Clock::default();
    assert!((0..90).all(|_| !sample(&mut clock)));
    world.resource_mut::<Room>().objects.push(mine.clone());
    world.spawn((Prop(1), Position(mine.center.into()), Health(1.), clock));
    let cross_to = |world: &mut World, to| {
        assert!(
            world
                .resource_mut::<Journey>()
                .debug_passage(to, vec2(3., 1.))
        );
        world.run_system_once(cross).unwrap();
        assert_eq!(world.resource::<Journey>().scene.at, to);
    };
    cross_to(&mut world, east);
    let journey = world.resource_mut::<Journey>().into_inner();
    let sensors = &mut journey.land.rooms.get_mut(&[0; 3]).unwrap().motion.sensors;
    let parked = sensors.get_mut(&1).unwrap();
    assert!(sample(parked));
    cross_to(&mut world, [0; 3]);
    let mut sensors = world.query::<&mut hazards::Clock>();
    let mut clock = sensors.single_mut(&mut world).unwrap();
    // Re-entry only restarts the wake delay.
    assert!((0..50).all(|_| !sample(&mut clock)));
    assert!(sample(&mut clock));

    // Changing the host's room while someone remains is not a new visit.
    world.resource_mut::<Journey>().set_occupied([0; 3], true);
    cross_to(&mut world, east);
    cross_to(&mut world, [0; 3]);
    assert!(sample(&mut sensors.single_mut(&mut world).unwrap()));
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled creature tables"]
fn leaving_a_room_releases_lifts_in_place_and_keeps_only_free_spin() {
    use bevy::ecs::system::RunSystemOnce;
    for (held, spin, expected) in [(true, 0., 0.), (true, 1., 0.), (false, 1., 1.)] {
        let (mut world, avatar, item, to) = adjoining_rooms();
        let mut room = world.resource_mut::<Room>();
        let obj = &mut room.objects[0];
        obj.kind = Kind::Movable;
        obj.body = true;
        obj.actor = None;
        obj.size = [1., 1.];
        let at = vec2(5., 3.);
        world.entity_mut(item).insert((
            Position(at),
            Rotation::IDENTITY,
            if held {
                Layer::carried()
            } else {
                Layer::prop(false, false)
            },
            LinearVelocity::default(),
            AngularVelocity(spin),
            Falling {
                grounded: true,
                turning: held && spin != 0.,
                ..default()
            },
        ));
        let mut player = Player::new(vec2(7., 1.));
        player.outward = Vec2::X;
        world.entity_mut(avatar).insert(player);
        world.get_mut::<Focus>(avatar).unwrap().carried = held.then_some(item);
        world.run_system_once(cross).unwrap();
        let journey = world.resource::<Journey>();
        assert_eq!(journey.scene.at, to);
        assert!(world.get::<Focus>(avatar).unwrap().carried.is_none());
        assert!(!journey.boss_fight());
        assert_eq!(
            journey.land.region.rooms[&[0; 3]].objects[0].center,
            at.to_array()
        );
        let (velocity, spin, fall) = &journey.land.rooms[&[0; 3]].motion.boxes[&0];
        assert_eq!(velocity.0, Vec2::ZERO);
        assert_eq!(spin.0, expected);
        assert_eq!(fall.grounded, !held);
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled creature and weapon tables"]
fn crossing_before_and_after_reload_transfers_rounds_once() {
    use bevy::ecs::system::RunSystemOnce;
    let (mut world, avatar, _, east) = adjoining_rooms();
    let catalog = world.resource::<Catalog>();
    let pip = world.resource::<crate::pip_data::PipData>();
    let mut bag = Inventory::new_game(catalog, true);
    bag.finish_switch();
    let gun = bag.held().unwrap();
    assert!(bag.reload(catalog, pip, None));
    let rounds = bag.ammo_id(gun).unwrap();
    let stock = bag.quantity(rounds);
    world
        .entity_mut(avatar)
        .insert((bag, Player::new(vec2(7., 1.))));
    world.get_mut::<Focus>(avatar).unwrap().pickup_time = 0.25;
    let advance = |world: &mut World, ms| {
        world
            .resource_mut::<Time<Fixed>>()
            .advance_by(std::time::Duration::from_millis(ms));
        world.run_system_once(crate::magazine::tick).unwrap();
    };
    for (ms, direction, to, loaded) in [(500, Vec2::X, east, 0), (750, Vec2::NEG_X, [0; 3], 5)] {
        advance(&mut world, ms);
        let progress = world
            .get::<Inventory>(avatar)
            .unwrap()
            .reload_progress()
            .unwrap();
        world.get_mut::<Player>(avatar).unwrap().outward = direction;
        world.run_system_once(cross).unwrap();
        assert_eq!(world.resource::<Journey>().scene.at, to);
        let bag = world.get::<Inventory>(avatar).unwrap();
        assert_eq!(bag.reload_progress(), Some(progress));
        assert_eq!(bag.loaded(gun), loaded);
        assert_eq!(world.get::<Focus>(avatar).unwrap().pickup_time, 0.25);
    }
    world.resource_scope(|world, mut journey: Mut<Journey>| {
        let mut room = world.resource_mut::<Room>();
        let door = &mut room.objects[0];
        door.kind = Kind::Passage;
        door.center = [4., 1. + door.size[1] * 0.5];
        let room = world.resource::<Room>();
        let inside = journey.other_floor();
        journey
            .land
            .region
            .rooms
            .insert(inside, crate::creature::tests::arena());
        assert!(journey.use_door(
            room,
            0,
            PlayerId::HOST,
            world.get::<Player>(avatar).unwrap().size(room)
        ));
    });
    world.run_system_once(cross).unwrap();
    assert_eq!(world.resource::<Journey>().scene.at, [0, 0, 1]);
    assert!(
        world
            .get::<Inventory>(avatar)
            .unwrap()
            .reload_progress()
            .is_some()
    );
    advance(&mut world, 500);
    let bag = world.get::<Inventory>(avatar).unwrap();
    assert!(bag.reload_progress().is_none());
    assert_eq!((bag.loaded(gun), bag.quantity(rounds)), (5, stock - 5));
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled creature and weapon tables"]
fn collapse_allows_committed_shots_and_reload_to_finish() {
    use bevy::ecs::system::RunSystemOnce;
    let (mut world, avatar, _, checkpoint) = adjoining_rooms();
    let catalog = world.resource::<Catalog>();
    let pip = world.resource::<crate::pip_data::PipData>();
    let mut bag = Inventory::new_game(catalog, true);
    bag.finish_switch();
    let gun = bag.held().unwrap();
    assert!(bag.reload(catalog, pip, None));
    let mut flights = ranged::Flights::default();
    flights.companion(
        (PlayerId::HOST, Entity::PLACEHOLDER),
        "p10mm",
        &pip.ranged["p10mm"][0],
        vec2(2., 2.),
        0.,
    );
    world.insert_resource(flights);
    world.entity_mut(avatar).insert(bag);
    world.get_mut::<Vitals>(avatar).unwrap().health = 0.;
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs(2));
    world.run_system_once(cross).unwrap();
    world.run_system_once(crate::magazine::tick).unwrap();
    assert_eq!(world.get::<Inventory>(avatar).unwrap().loaded(gun), 5);
    world.resource_mut::<StoryState>().defeat = 100.;
    world.run_system_once(cross).unwrap();
    let journey = world.resource::<Journey>();
    assert_eq!(journey.scene.at, checkpoint);
    assert_eq!(journey.land.rooms[&[0; 3]].after.shots.len(), 1);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled creature tables"]
fn defeat_breaks_contact_in_both_rooms_but_keeps_a_siren_route() {
    use bevy::ecs::system::RunSystemOnce;
    let (mut world, avatar, guard, east) = adjoining_rooms();
    let obj = world.resource::<Room>().objects[0].clone();
    let resistance = world.get::<Resistance>(guard).unwrap().clone();
    let mut witness = world.get::<Brain>(guard).unwrap().clone();
    witness.provoke_player(crate::play::PlayerId::HOST);
    let route = Pursuit::through(east, vec2(8., 1.5));
    let mut listener = Brain::default();
    listener.respond_to_siren(&obj, route, Vec2::X);
    world.resource_mut::<Room>().objects.push(obj.clone());
    let body = (Position(vec2(5., 1.5)), Health(1.), resistance);
    world.spawn((Prop(1), body.clone(), listener));
    let mut player = Player::new(vec2(7., 1.));
    player.outward = Vec2::X;
    world.entity_mut(avatar).insert(player);
    world.run_system_once(cross).unwrap();
    let origin = &world.resource::<Journey>().land.rooms[&[0; 3]].creatures;
    assert_eq!(origin[&0].brain.pursuing_player(), Some(PlayerId::HOST));

    // The checkpoint is in this room. A witness that just lost sight must
    // not follow another exit without first finding the player again.
    world.resource_mut::<Room>().objects.push(obj.clone());
    let guard = world.spawn((Prop(0), body, witness)).id();
    world.get_mut::<Vitals>(avatar).unwrap().health = 0.;
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs(5));
    world.run_system_once(cross).unwrap();
    assert_eq!(world.get::<Player>(avatar).unwrap().feet, vec2(3., 1.));
    let origin = &world.resource::<Journey>().land.rooms[&[0; 3]].creatures;
    assert!(origin[&0].brain.following().is_none());
    assert!(origin[&1].brain.investigating());
    let mut witness = world.get_mut::<Brain>(guard).unwrap();
    witness.follow_exit(&obj, Some(Pursuit::through([0; 3], Vec2::Y)));
    assert!(witness.following().is_none() && witness.hostility.player(crate::play::PlayerId::HOST));
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled creature tables"]
fn adjacent_checkpoint_recall_schedules_the_origin_without_a_pursuit() {
    use bevy::ecs::system::RunSystemOnce;
    let (mut world, avatar, guard, checkpoint) = adjoining_rooms();
    let mut falling = Player::new(vec2(4., 0.));
    falling.outward = Vec2::NEG_Y;
    world.entity_mut(avatar).insert(falling);
    let hp = world.get::<Vitals>(avatar).unwrap().health;
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_millis(10));
    // Outside a camp challenge, a boss bounces the same fall that would
    // otherwise start a checkpoint recall.
    world.resource_mut::<Journey>().scene.boss = Some(guard);
    world.run_system_once(cross).unwrap();
    assert!(world.get::<Player>(avatar).unwrap().velocity.y > 0.);
    world.resource_mut::<Journey>().scene.boss = None;
    world.get_mut::<Player>(avatar).unwrap().outward = Vec2::NEG_Y;
    world.run_system_once(cross).unwrap();
    assert_ne!(world.resource::<Journey>().scene.at, checkpoint);
    assert!(world.resource::<StoryState>().control_locked());
    world.resource_mut::<StoryState>().defeat = 149.9;
    world.run_system_once(cross).unwrap();
    assert_eq!(world.get::<Vitals>(avatar).unwrap().health, hp);
    let journey = world.resource::<Journey>();
    assert_eq!(journey.scene.at, checkpoint);
    assert!(journey.land.schedule.active());
    let cached = &journey.land.rooms[&[0, 0, 0]];
    assert!(cached.creatures[&0].brain.following().is_none());
    assert!(!journey.discovered(""));
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled camp challenges"]
fn camp_boss_injury_defeat_and_fall_return_to_the_camp() {
    use bevy::ecs::system::RunSystemOnce;
    for cause in ["injury", "defeat", "fall"] {
        let camp = crate::content::test_land(Journey::HOME);
        let arena = *camp
            .trial_origins
            .keys()
            .find(|at| {
                camp.rooms[*at]
                    .trial
                    .as_ref()
                    .is_some_and(|t| t.id == "bossraider1")
            })
            .unwrap();
        let entrance = camp.start;
        assert_ne!(arena, entrance);
        let (mut world, avatar, target, _) = adjoining_rooms();
        world.init_resource::<Messages<StoryRequest>>();
        let (mut journey, room) = Journey::enter(camp, Some(arena)).unwrap();
        journey.spotted(PlayerId::HOST, None);
        let index = room.objects.iter().position(Object::is_boss).unwrap();
        world.entity_mut(target).insert(Prop(index));
        let mut actor = Player::new(room.spawn_point().unwrap());
        world.resource_scope(|world, pip: Mut<crate::pip_data::PipData>| {
            let mut stats = world.get_mut::<Vitals>(avatar).unwrap();
            stats.add_effect(&pip, "stealth_armor", 0.);
            stats.add_effect(&pip, "curse", 0.);
        });
        if cause == "fall" {
            actor.outward = Vec2::NEG_Y;
            actor.feet.y = 0.;
        } else {
            let mut stats = world.get_mut::<Vitals>(avatar).unwrap();
            if cause == "injury" {
                stats.medical = true;
                stats.apply_injury(10_000., 7);
                assert!(stats.emergency());
            } else {
                stats.health = 0.;
            }
        }
        world.entity_mut(avatar).insert(actor);
        world.insert_resource(journey);
        world.insert_resource(room);
        world
            .get_mut::<sats::Sats>(avatar)
            .unwrap()
            .set_available(7.);
        world.run_system_once(track_encounter).unwrap();
        assert!(world.resource::<Journey>().boss_fight());
        world
            .resource_mut::<Time<Fixed>>()
            .advance_by(std::time::Duration::from_millis(10));
        world.run_system_once(cross).unwrap();
        assert_eq!(world.resource::<Journey>().scene.at, arena);
        world.resource_mut::<StoryState>().defeat = 149.9;
        world.run_system_once(cross).unwrap();
        let journey = world.resource::<Journey>();
        assert_eq!(journey.scene.at, entrance, "{cause}");
        assert!(!journey.boss_fight() && journey.land.travel.is_none());
        assert!(world.resource::<Room>().trial.is_none());
        assert_eq!(
            world.get::<sats::Sats>(avatar).unwrap().points(),
            7.,
            "{cause}"
        );

        // The move at frame 150 is not itself a resurrection. The same
        // blackout clock must leave the reserve alone after a cliff fall.
        world.resource_mut::<StoryState>().defeat = 199.9;
        world.run_system_once(cross).unwrap();
        let stats = world.get::<Vitals>(avatar).unwrap();
        assert!(stats.effects.iter().any(|e| e.id == "curse"));
        assert_eq!(
            stats.effects.iter().any(|e| e.id == "stealth_armor"),
            cause == "fall"
        );
        assert_eq!(
            stats.progress.perk("dead"),
            u16::from(cause == "defeat"),
            "{cause}"
        );
        let expected = if cause == "fall" {
            7.
        } else {
            stats.bonuses.value("maxOd", crate::pip_data::SATS_MAX_OD)
        };
        assert_eq!(
            world.get::<sats::Sats>(avatar).unwrap().points(),
            expected,
            "{cause}"
        );
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled boss rooms"]
fn entrance_hints_follow_the_whole_encounter_on_return() {
    for id in ["nio", "comm", "mtn"] {
        let mut journey = Journey::default();
        journey.land.region = crate::content::test_land(id);
        let at = *journey
            .land
            .region
            .rooms
            .iter()
            .find(|(_, r)| r.objects.iter().any(|o| o.id == "doorboss" && o.sign))
            .unwrap()
            .0;
        journey.scene.at = at;
        let mut lobby = journey.land.region.rooms.remove(&at).unwrap();
        let door = lobby
            .objects
            .iter()
            .position(|o| o.id == "doorboss" && o.sign)
            .unwrap();
        let arena = journey.other_floor();
        let bosses: Vec<_> = journey.land.region.rooms[&arena]
            .objects
            .iter()
            .enumerate()
            .filter_map(|(i, o)| o.boss_role().then_some(i))
            .collect();
        assert!(!bosses.is_empty(), "{id}");
        for i in bosses {
            lobby.refresh_residents(&journey, false);
            assert!(lobby.objects[door].sign, "{id}");
            journey.land.region.rooms.get_mut(&arena).unwrap().objects[i].hp = 0.;
        }
        lobby.refresh_residents(&journey, true);
        assert!(!lobby.objects[door].sign, "{id}");
        assert!(lobby.objects[door].interactive);
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled ministry interior"]
fn indoor_passage_keeps_its_anchor_and_checks_destination_clearance() {
    let region = crate::content::test_land("minst");
    let (mut journey, _) = Journey::enter(region, None).unwrap();
    let (&at, source) = journey
        .land
        .region
        .rooms
        .iter()
        .find(|(_, r)| r.objects.iter().any(|o| o.id == "doorboss"))
        .unwrap();
    let slot = source
        .objects
        .iter()
        .position(|o| o.id == "doorboss")
        .unwrap();
    let feet = source.objects[slot].threshold();
    let size = Player::new(feet).size(source);
    journey.scene.at = at;
    let source = journey.land.region.rooms.remove(&at).unwrap();
    assert!(journey.use_door(&source, slot, PlayerId::HOST, size));
    journey.scene.passage.take();
    journey.scene.resume_combat(PlayerId::HOST, 30.);
    assert!(!journey.boss_fight());
    assert!(journey.exit_blocked());
    assert!(journey.use_door(&source, slot, PlayerId::HOST, size));
    let passage = journey.scene.passage.take().unwrap();
    assert_eq!(passage.feet, feet);
    assert_eq!(passage.to, [at[0], at[1], 1 - at[2]]);
    assert!(matches!(
        passage.arrival,
        Arrival::Door {
            kind: Kind::Passage,
            ..
        }
    ));
    assert_eq!(passage.door_owner(), Some(PlayerId::HOST));
    let destination = journey.land.region.rooms.get_mut(&passage.to).unwrap();
    let cell = (feet + Vec2::Y * (size.y * 0.5)).as_ivec2();
    destination.tiles[(cell.y * destination.columns + cell.x) as usize].solid = true;
    assert!(!journey.use_door(&source, slot, PlayerId::HOST, size));
    assert!(journey.scene.passage.is_none());
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled surface ambush"]
fn surface_ambush_releases_on_last_defeat_without_a_boss_or_sighting() {
    use bevy::ecs::system::RunSystemOnce;
    let region = crate::content::test_land("surf");
    let (mut journey, _) = Journey::enter(region, None).unwrap();
    let at = journey
        .land
        .region
        .rooms
        .iter()
        .find(|(_, r)| r.objects.iter().any(|o| o.uid == "surfCalam"))
        .map(|(k, _)| *k)
        .unwrap();
    journey.scene.at = at;
    let room = journey.land.region.rooms.remove(&at).unwrap();
    let mut world = World::new();
    let mut enemies = Vec::new();
    for (i, obj) in room.objects.iter().enumerate() {
        if obj.kind == Kind::Creature {
            enemies.push(world.spawn((Prop(i), Brain::default(), Health(1.))).id());
        }
    }
    assert_eq!(enemies.len(), 6);
    world.insert_resource(room);
    world.insert_resource(journey);
    for id in enemies {
        world.run_system_once(track_encounter).unwrap();
        let run = world.resource::<Journey>();
        assert!(run.room_locked() && !run.in_battle());
        world.get_mut::<Health>(id).unwrap().0 = 0.;
    }
    world
        .resource_mut::<Journey>()
        .scene
        .engage(PlayerId::HOST, None);
    world.run_system_once(track_encounter).unwrap();
    let run = world.resource::<Journey>();
    assert!(run.in_battle() && !run.room_locked());
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled camp challenges"]
fn bloat_king_locks_on_sighting_and_leaves_stealth_broken_after_death() {
    use bevy::ecs::system::RunSystemOnce;
    let camp = crate::content::test_land("rbl");
    let (mut journey, _) = Journey::enter(camp, None).unwrap();
    let at = *journey
        .land
        .region
        .rooms
        .iter()
        .find(|(_, room)| {
            room.trial
                .as_ref()
                .is_some_and(|trial| trial.id == "bloatking")
        })
        .unwrap()
        .0;
    let room = journey.land.region.rooms.remove(&at).unwrap();
    journey.scene.at = at;
    let index = room.trial.as_ref().unwrap().goals[0];
    assert!(room.has_live_boss() && room.encounter_boss(index));
    let mut world = World::new();
    let king = world
        .spawn((Prop(index), Brain::default(), Health(100.)))
        .id();
    world.insert_resource(journey);
    world.insert_resource(room);
    world.run_system_once(track_encounter).unwrap();
    let run = world.resource::<Journey>();
    assert!(!run.boss_fight() && !run.discovered("rbl"));
    world
        .resource_mut::<Journey>()
        .spotted(PlayerId::HOST, None);
    world.run_system_once(track_encounter).unwrap();
    let run = world.resource::<Journey>();
    assert_eq!(run.scene.boss, Some(king));
    assert!(run.boss_fight() && run.discovered("rbl"));
    world.resource_mut::<Journey>().scene.battle.clear();
    world.run_system_once(track_encounter).unwrap();
    assert!(world.resource::<Journey>().boss_fight());
    world.get_mut::<Health>(king).unwrap().0 = 0.;
    world.run_system_once(track_encounter).unwrap();
    let run = world.resource::<Journey>();
    assert!(!run.boss_fight() && run.discovered("rbl"));
}

#[test]
fn random_locks_stay_within_learnable_skill_range() {
    for kind in [1, 2] {
        let mut lock = Lock {
            kind,
            level: 0,
            initial: 0,
            mastery: 0,
            base: 2.,
            chance: 1.,
            low: 0.,
            difficulty: 200.,
            boost: true,
            health: 1.,
            attempts: 1,
            failures: Default::default(),
            no_block: false,
            no_bypass: false,
        };
        let level = lock.scaled_level(0.99);
        assert_eq!(lock.adjust_level(level, false, 0), 22);
        assert_eq!(lock.adjust_level(level, false, 3), 24);
        let stats = Vitals::new(default());
        for (bonus, probability) in [(0, 0.9), (2, 0.5), (3, 0.5)] {
            lock.level = lock.adjust_level(level, false, bonus);
            assert_eq!(lock.base_chance(&stats, 24), probability);
        }
        assert_eq!(lock.adjust_level(101, false, 2), 24);
        lock.base = 100.;
        assert_eq!(lock.adjust_level(100, false, 2), 100);
        lock.base = 23.;
        lock.boost = false;
        lock.difficulty = 0.;
        assert_eq!(lock.adjust_level(23, false, 0), 23);
    }
}
