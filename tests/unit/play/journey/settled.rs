//! Exercise the real room exit, background step and re-entry around Avian.
use super::*;
use crate::room::LootSpec;
use std::time::Duration;

fn physics_pair(
    mut journey: Journey,
    room: Room,
    feet: Vec2,
    pip: crate::pip_data::PipData,
    catalog: Catalog,
) -> App {
    let floor = journey.take_floor();
    let mut app = crate::physics::test_app();
    app.init_resource::<crate::creature::CreatureData>()
        .init_resource::<ranged::Flights>()
        .init_resource::<StoryState>()
        .init_resource::<LootRolls>()
        .add_message::<MotionEvent>()
        .add_message::<CombatNumber>()
        .add_message::<crate::creature::Alarm>()
        .add_message::<crate::creature::view::Fleck>()
        .add_message::<ItemTaken>()
        .add_message::<burst::Burst>()
        .add_message::<strike::Kick>()
        .add_message::<Cue>()
        .add_message::<SpatialCue>()
        .add_message::<Experience>()
        .add_message::<quests::Change>()
        .add_message::<Trigger>()
        .add_message::<CameraImpulse>()
        .add_systems(
            FixedUpdate,
            (boxes::move_objects, overlap::reconcile).chain(),
        )
        .add_systems(
            FixedPostUpdate,
            (
                boxes::capture.before(PhysicsSystems::First),
                (boxes::contacts, loot::finish)
                    .after(PhysicsSystems::Last)
                    .before(record_solve),
                record_solve.before(crate::creature::CreatureStep),
            ),
        )
        .add_systems(
            FixedLast,
            (offscreen::step.run_if(offscreen::active), cross).chain(),
        );
    boxes::install(&mut app);
    app.add_systems(
        FixedLast,
        (
            boxes::room_edges,
            loot::pit_receipts,
            transfer::collect_exits,
        )
            .chain()
            .before(offscreen::step)
            .before(cross),
    );
    app.add_plugins(crate::breakable::BreakablePlugin)
        .add_observer(loot::stack_drop)
        .add_message::<crate::play::save::Loaded>()
        .add_message::<StoryRequest>()
        .add_systems(FixedUpdate, loot::prepare.before(overlap::reconcile));
    app.finish();
    app.cleanup();
    let world = app.world_mut();
    spawn_actor(
        &mut world.commands(),
        &room,
        Player::new(feet),
        Inventory::default(),
        Vitals::new(pip.physiology),
    );
    spawn_environment(&mut world.commands(), &room, &journey, default());
    loot::restore_floor(&mut world.commands(), floor);
    world.insert_resource(room);
    world.insert_resource(journey);
    world.insert_resource(pip);
    world.insert_resource(catalog);
    world.flush();

    app
}

#[test]
#[ignore = "requires the compiled item tables"]
fn breach_on_the_exit_step_releases_sleeping_loot_and_keeps_the_last_impulse() {
    for impulse in [Vec2::ZERO, Vec2::X] {
        let (catalog, pip) = crate::content::test_game().test_inventory();
        let mut journey = Journey::default();
        let a = journey.scene.at;
        let b = [a[0] + 1, a[1], a[2]];
        journey
            .land
            .region
            .rooms
            .insert(b, crate::creature::tests::arena());
        let mut room = crate::creature::tests::arena();
        let cell = ivec2(3, 1);
        let tile = &mut room.tiles[(cell.y * room.columns + cell.x) as usize];
        tile.solid = true;
        tile.hp = 10.;
        let mut item = Drop::discarded(
            LootSpec::item(&pip, "apple", 1),
            vec2(3.5, 2.),
            &mut fastrand::Rng::with_seed(0),
        );
        item.stack = 1;
        item.size = Vec2::splat(0.5);
        item.grounded = true;
        item.velocity = Vec2::ZERO;
        item.angular_velocity = 0.;
        journey.land.drops.insert(a, vec![item]);
        let feet = vec2(1.5, 1.);
        let mut app = physics_pair(journey, room, feet, pip, catalog);
        app.add_systems(
            FixedPostUpdate,
            (move |journey: Res<Journey>, mut hits: MessageWriter<crate::breakable::WallHit>| {
                if journey.scene.at == a && journey.scene.passage.is_some() {
                    hits.write(crate::breakable::WallHit {
                        cell,
                        damage: 20.,
                        impulse,
                        point: None,
                        audible: false,
                        decal: 0,
                    });
                }
            })
            .in_set(crate::creature::CreatureStep),
        );
        for _ in 0..crate::SIMULATION_HZ {
            app.update();
        }
        let world = app.world_mut();
        let item = world
            .query_filtered::<&Drop, With<Sleeping>>()
            .single(world)
            .unwrap();
        assert!(!item.needs_offscreen_step());
        world.resource_mut::<Journey>().scene.passage = Some(Passage {
            to: b,
            feet,
            arrival: Arrival::Crossing,
        });
        app.update();
        let journey = app.world().resource::<Journey>();
        let item = &journey.land.drops[&a][0];
        let height = item.feet.y;
        assert_eq!(item.velocity.x > 0., impulse != Vec2::ZERO);
        assert_eq!(item.angular_velocity > 0., impulse != Vec2::ZERO);
        // With no kick, the missing support alone must wake the room.
        for _ in 0..8 {
            app.update();
        }
        assert!(app.world().resource::<Journey>().land.drops[&a][0].feet.y < height - 0.01);
        // The moving pickup has one owner, including on an immediate second visit.
        for to in [a, b, a] {
            app.world_mut().resource_mut::<Journey>().scene.passage = Some(Passage {
                to,
                feet,
                arrival: Arrival::Crossing,
            });
            app.update();
            let world = app.world_mut();
            assert_eq!(world.resource::<Journey>().scene.at, to);
            assert_eq!(
                world.query::<&Drop>().iter(world).count(),
                usize::from(to == a)
            );
        }
    }
}

fn workshop_platform(shuttle: bool) -> Object {
    let workshop = crate::content::test_land("workshop");
    let mut deck = workshop
        .rooms
        .values()
        .flat_map(|r| &r.objects)
        .find(|o| o.kind == Kind::Platform && o.path.is_some_and(|p| p.shuttle))
        .unwrap()
        .clone();
    deck.path = Some(crate::room::PathMotion {
        delta: [0., 1.],
        travel: 0.5,
        wait: 1.,
        shuttle,
    });
    deck.enabled = true;
    deck.opened = false;
    deck.size = [2., 0.5];
    deck.center = [4., 2.];
    deck
}

#[test]
#[ignore = "requires the compiled workshop and creature tables"]
fn idle_platform_supports_a_body_at_either_stop_without_a_saved_track() {
    let (mut world, ..) = strike::mortal_target();
    let mut obj = world.resource::<Room>().objects[0].clone();
    obj.enabled = true;
    obj.remember_corpse();
    let mut deck = workshop_platform(false);
    for (opened, top) in [(false, 2.25), (true, 3.25)] {
        deck.opened = opened;
        let mut room = crate::creature::tests::arena();
        room.objects.extend([deck.clone(), obj.clone()]);
        let mut brain = Brain::default();
        let species = &world.resource::<crate::creature::CreatureData>().entries[&obj.id];
        let (body, pos, resistance) = crate::creature::Death::Physical
            .body_parts(vec2(4., top), species, &mut brain, 0.)
            .unwrap();
        let mut journey = Journey::default();
        let key = [-1, 0, 0];
        journey.land.region.rooms.insert(key, room);
        journey
            .land
            .wake_room(key)
            .1
            .motion
            .keep_body(Prop(1), pos, brain, resistance, body);
        let mut schedule = offscreen::arena_schedule(&mut world, journey);
        schedule.run(&mut world);
        let mut journey = world.resource_mut::<Journey>();
        let motion = &mut journey.land.rooms.get_mut(&key).unwrap().motion;
        assert!(motion.scene.is_none() && motion.corpses[0].1.brain.rides(0));
        // A change elsewhere in the room makes resting riders check again.
        motion.support_lost = true;
        schedule.run(&mut world);
        let rider = &world.resource::<Journey>().land.rooms[&key].motion.corpses[0].1;
        assert!(rider.brain.rides(0));
        assert_eq!(rider.position, pos);
    }
}

#[test]
#[ignore = "requires the compiled workshop and item tables"]
fn offscreen_shuttle_waits_without_a_solver_and_lifts_on_its_first_step() {
    let (catalog, pip) = crate::content::test_game().test_inventory();
    let deck = workshop_platform(true);
    let start = Vec2::from(deck.center);
    let path = deck.path.unwrap();
    let mut room = crate::creature::tests::arena();
    room.objects.push(deck);
    let mut journey = Journey::default();
    let key = [
        journey.scene.at[0] + 1,
        journey.scene.at[1],
        journey.scene.at[2],
    ];
    journey.land.region.rooms.insert(key, room);
    journey.land.schedule.touch(key);
    let motion = &mut journey.land.rooms.entry(key).or_default().motion;
    motion
        .tracks
        .insert(0, (start, platforms::Travel::placed(start, path)));
    let feet = start + Vec2::Y * 0.25;
    let mut item = Drop::spill(
        LootSpec::item(&pip, "apple", 1),
        feet,
        &mut fastrand::Rng::with_seed(0),
    );
    item.stack = 1;
    item.grounded = true;
    item.velocity = Vec2::ZERO;
    item.angular_velocity = 0.;
    journey.land.drops.insert(key, vec![item]);
    let mut app = physics_pair(
        journey,
        crate::creature::tests::arena(),
        vec2(1., 1.),
        pip,
        catalog,
    );
    let world = app.world_mut();
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(Duration::from_secs(1) / crate::SIMULATION_HZ);
    let mut schedule = Schedule::default();
    schedule.add_systems(offscreen::step.run_if(offscreen::active));
    for tick in 1..=crate::SIMULATION_HZ {
        schedule.run(world);
        let journey = world.resource::<Journey>();
        let motion = &journey.land.rooms[&key].motion;
        assert!(motion.scene.is_none() && journey.land.idle_physics.is_none());
        assert_eq!(motion.tracks[&0].0, start);
        let item = &journey.land.drops[&key][0];
        assert_eq!(item.feet, feet);
        assert_eq!(item.needs_offscreen_step(), tick < crate::SIMULATION_HZ);
    }
    schedule.run(world);
    let journey = world.resource::<Journey>();
    assert!(journey.land.rooms[&key].motion.scene.is_some());
    assert!(journey.land.drops[&key][0].velocity.y > 0.);

    // Remove the load so the deck is the only reason to retain the scene.
    world.resource_mut::<Journey>().land.drops.remove(&key);
    for _ in 1..crate::SIMULATION_HZ / 2 {
        schedule.run(world);
    }
    let journey = world.resource::<Journey>();
    let motion = &journey.land.rooms[&key].motion;
    assert!(motion.scene.is_none() && journey.land.idle_physics.is_some());
    assert_eq!(motion.tracks[&0].0, start + Vec2::Y);
    assert!(journey.land.region.rooms[&key].objects[0].opened);
    for _ in 0..crate::SIMULATION_HZ {
        schedule.run(world);
        assert!(
            world.resource::<Journey>().land.rooms[&key]
                .motion
                .scene
                .is_none()
        );
    }
    schedule.run(world);
    let motion = &world.resource::<Journey>().land.rooms[&key].motion;
    assert!(motion.scene.is_some());
    assert!(motion.tracks[&0].0.y < start.y + 1.);
}

#[test]
#[ignore = "uses the compiled artillery base and turret profiles"]
fn detached_wall_turret_keeps_falling_after_departure_and_returns_at_rest() {
    let game = crate::content::test_game();
    let (catalog, pip) = game.test_inventory();
    let artillery = crate::content::test_land("art");
    let data: crate::creature::CreatureData = game.decode("creatures").unwrap();
    let mut obj = artillery.rooms[&[7, 0, 0]]
        .objects
        .iter()
        .find(|o| o.id == "turret2")
        .unwrap()
        .clone();
    obj.detach_turret();
    obj.remember_position([2., 4.]);
    let mass = data.turrets[&obj.id].mass / 50.;
    let mut room = crate::creature::tests::arena();
    room.objects.push(obj);
    let mut journey = Journey::default();
    let a = [1, 0, 0];
    let b = journey.scene.at;
    journey.land.region.rooms.insert(a, room);
    // A shot reaches the restored room first. Entry reuses that controller.
    journey.land.accept_round(a);
    let feet = vec2(1., 1.);
    let mut app = physics_pair(journey, crate::creature::tests::arena(), feet, pip, catalog);
    app.world_mut().insert_resource(data);
    for _ in 0..crate::SIMULATION_HZ / 10 {
        app.update();
    }
    let away = app.world().resource::<Journey>();
    assert_eq!(away.land.region.rooms[&a].objects[0].mass, mass);
    assert_eq!(away.land.rooms[&a].turrets[&0].resistance.mass, mass);
    let cross_to = |to| Passage {
        to,
        feet,
        arrival: Arrival::Crossing,
    };
    app.world_mut().resource_mut::<Journey>().scene.passage = Some(cross_to(a));
    app.update();
    let world = app.world_mut();
    let (gun, body, density) = world
        .query_filtered::<(Entity, &Mass, &ColliderDensity), With<Turret>>()
        .single(world)
        .unwrap();
    let tube = world.get::<GunBarrel>(gun).unwrap().entity();
    assert!((body.0 + world.get::<Mass>(tube).unwrap().0 - mass).abs() < 1e-5);
    assert_eq!(
        density.0,
        world.resource::<Room>().objects[0].body_density(mass)
    );
    let pos = Position::from_xy(5., 4.);
    let rot = Rotation::radians(0.5);
    let obj = &world.resource::<Room>().objects[0];
    let bore = obj.barrel_angle();
    let pivot = obj.barrel_pivot();
    world.entity_mut(gun).insert((pos, rot));
    world
        .entity_mut(tube)
        .insert((Position(pos.0 + rot * pivot), rot * Rotation::radians(bore)));
    world.resource_mut::<Journey>().scene.passage = Some(cross_to(b));
    app.update();
    let away = app.world().resource::<Journey>();
    let obj = &away.land.region.rooms[&a].objects[0];
    assert!((obj.center[0] - 5.).abs() < 0.01 && (obj.angle - 0.5).abs() < 0.01);
    for _ in 0..crate::SIMULATION_HZ {
        app.update();
    }
    let away = app.world().resource::<Journey>();
    let landed = Vec2::from(away.land.region.rooms[&a].objects[0].center);
    assert!((away.land.region.rooms[&a].objects[0].barrel_angle() - bore).abs() > 0.1);
    assert!(landed.y < 3. && landed.x > 3.);
    assert_eq!(away.land.rooms[&a].turrets[&0].position.0, landed);
    app.world_mut().resource_mut::<Journey>().scene.passage = Some(cross_to(a));
    app.update();
    let world = app.world_mut();
    let pos = world
        .query_filtered::<&Position, With<Turret>>()
        .single(world)
        .unwrap();
    assert!(pos.0.distance(landed) < 0.1);
    // Once it actually comes to rest, repeated crossings must not align
    // the barrel to the old rail or change either part of its rigid pose.
    for _ in 0..crate::SIMULATION_HZ * 3 {
        app.update();
    }
    let mut resting = app
        .world_mut()
        .query_filtered::<(&Position, &Rotation, &GunBarrel), (With<Turret>, With<Sleeping>)>();
    let mut pose = |world: &World| {
        let (pos, rot, barrel) = resting.single(world).unwrap();
        let pin = world.get::<Position>(barrel.entity()).unwrap();
        assert!(pin.0.distance(pos.0 + *rot * pivot) < 0.01);
        (*pos, *rot, *world.get::<Rotation>(barrel.entity()).unwrap())
    };
    let landed = pose(app.world());
    for _ in 0..8 {
        for to in [b, a] {
            app.world_mut().resource_mut::<Journey>().scene.passage = Some(cross_to(to));
            app.update();
        }
        app.update();
        let current = pose(app.world());
        assert_eq!((current.0, current.1), (landed.0, landed.1));
        assert!((current.2.inverse() * landed.2).as_radians().abs() < 1e-5);
    }
}

#[test]
#[ignore = "uses the compiled room and item catalog"]
fn physical_pits_deliver_a_chest_and_loose_item_without_sending_them_downstairs() {
    let game = crate::content::test_game();
    let region: Region = game.decode("region").unwrap();
    let chest = region
        .rooms
        .values()
        .flat_map(|room| &room.objects)
        .find(|obj| obj.kind == Kind::Container && obj.has_body() && !obj.broken)
        .unwrap();
    let spec = LootSpec::test_item("apple", [0.5, 0.25]);
    for (hidden, lower_room) in [(false, true), (true, false)] {
        let mut room = crate::creature::tests::arena();
        room.tiles[2..=6].fill(default());
        let mut chest = chest.clone();
        chest.center = [3.5, 2.];
        chest.size = [1., 1.];
        chest.angle = 0.;
        chest.opened = false;
        chest.contents = vec![spec.clone()];
        chest.pool = None;
        room.objects.push(chest);
        let mut drop = Drop::discarded(
            spec.clone(),
            vec2(5.5, 1.5),
            &mut fastrand::Rng::with_seed(0),
        );
        // Pit recovery must also return a discarded stack over the carry limit.
        drop.count = 10000;
        drop.velocity = Vec2::NEG_Y * 4.;
        drop.angular_velocity = 0.;

        let mut journey = Journey::default();
        journey.land.region.scaled_level = Some(1);
        let a = journey.scene.at;
        let b = [a[0] + 1, a[1], a[2]];
        let below = [a[0], a[1] + 1, a[2]];
        journey
            .land
            .region
            .rooms
            .insert(b, crate::creature::tests::arena());
        if lower_room {
            journey
                .land
                .region
                .rooms
                .insert(below, crate::creature::tests::arena());
        }
        journey.land.drops.insert(a, vec![drop]);
        let feet = vec2(1.25, 1.);
        let (catalog, pip) = crate::content::test_game().test_inventory();
        let id = catalog.find(spec.kind, &spec.id, spec.variant).unwrap();
        let mut app = physics_pair(journey, room, feet, pip, catalog);
        let w = app.world_mut();
        w.query::<&mut Vitals>()
            .single_mut(w)
            .unwrap()
            .progress
            .rules
            .limited_weight = true;
        if hidden {
            app.world_mut().resource_mut::<Journey>().scene.passage = Some(Passage {
                to: b,
                feet,
                arrival: Arrival::Crossing,
            });
        }
        for _ in 0..crate::SIMULATION_HZ {
            app.update();
        }
        let world = app.world_mut();
        let journey = world.resource::<Journey>();
        assert_eq!(journey.scene.at, if hidden { b } else { a });
        let room = if hidden {
            &journey.land.region.rooms[&a]
        } else {
            world.resource::<Room>()
        };
        assert!(room.objects[0].opened && !room.objects[0].spawns_entity());
        assert!(journey.land.drops.values().all(Vec::is_empty));
        assert!(
            journey
                .land
                .region
                .rooms
                .get(&below)
                .is_none_or(|room| room.objects.is_empty())
        );
        assert_eq!(
            world
                .query::<&Inventory>()
                .single(world)
                .unwrap()
                .quantity(id),
            10001
        );
    }
}

#[test]
#[ignore = "uses the compiled furniture and item tables"]
fn tilted_furniture_pile_keeps_every_pose_across_rapid_room_returns() {
    let game = crate::content::test_game();
    let (catalog, pip) = game.test_inventory();
    let region: Region = game.decode("region").unwrap();
    let objects = || region.rooms.values().flat_map(|r| &r.objects);
    let wood = objects()
        .find(|obj| obj.id == "woodbox" && obj.has_body())
        .unwrap();
    let tall = objects()
        .filter(|obj| obj.kind == Kind::Container && obj.has_body() && !obj.broken)
        .max_by_key(|obj| (obj.size[1] * TILE) as i32)
        .unwrap();
    let mut room = crate::creature::tests::arena();
    let pitch = [wood, tall]
        .map(|o| Vec2::from(o.size).length())
        .into_iter()
        .fold(0., f32::max)
        .ceil() as i32;
    room.columns = 3 * pitch + 2;
    room.rows = 6 * pitch + 3;
    room.tiles = vec![default(); (room.columns * room.rows) as usize];
    for (i, tile) in room.tiles.iter_mut().enumerate() {
        let x = i as i32 % room.columns;
        tile.solid = x == 0 || x == room.columns - 1 || i < room.columns as usize;
    }
    // Random rotations and staggered starts, with enough clearance for
    // every collider. Any initial overlap would create a pass-through pair.
    let mut rng = fastrand::Rng::with_seed(0x5e771ed);
    for i in 0..18 {
        let mut obj = if i % 4 == 0 { tall } else { wood }.clone();
        obj.angle = rng.f32() * std::f32::consts::TAU;
        let bounds = obj.body_bounds(Rotation::radians(obj.angle));
        obj.center = [
            (1 + (i % 3) * pitch) as f32 - bounds.min.x
                + rng.f32() * (pitch as f32 - bounds.width()),
            (2 + (i / 3) * pitch) as f32 - bounds.min.y + rng.f32() * 0.25,
        ];
        room.objects.push(obj);
    }
    let mut journey = Journey::default();
    let a = journey.scene.at;
    let b = [a[0] + 1, a[1], a[2]];
    journey
        .land
        .region
        .rooms
        .insert(b, crate::creature::tests::arena());
    let feet = vec2(3., 1.);
    let mut app = physics_pair(journey, room, feet, pip, catalog);
    let world = app.world_mut();
    let mut bodies =
        world.query_filtered::<(&Prop, &Position, &Rotation, Has<Sleeping>), With<Falling>>();
    for _ in 0..20 * crate::SIMULATION_HZ {
        app.update();
        if bodies.iter(app.world()).all(|(_, _, _, asleep)| asleep) {
            break;
        }
    }
    let reference: BTreeMap<_, _> = bodies
        .iter(app.world())
        .map(|(prop, position, rotation, _)| (prop.0, (position.0, *rotation)))
        .collect();
    assert_eq!(reference.len(), 18);
    assert!(bodies.iter(app.world()).all(|(_, _, _, asleep)| asleep));
    assert!(
        reference
            .values()
            .any(|(_, r)| (r.as_radians() * 2.).sin().abs() > 0.1)
    );
    let cross = |app: &mut App, to| {
        app.world_mut().resource_mut::<Journey>().scene.passage = Some(Passage {
            to,
            feet,
            arrival: Arrival::Crossing,
        });
        app.update();
        assert_eq!(app.world().resource::<Journey>().scene.at, to);
    };
    for visit in 0..8 {
        cross(&mut app, b);
        cross(&mut app, a);
        for _ in 0..=visit % 4 {
            app.update();
            assert_eq!(bodies.iter(app.world()).count(), reference.len());
            for (prop, p, r, asleep) in bodies.iter(app.world()) {
                assert!(asleep, "body {} woke on return {visit}", prop.0);
                assert_eq!(
                    (p.0, *r),
                    reference[&prop.0],
                    "body {} moved on return {visit}",
                    prop.0
                );
            }
        }
    }

    // A missing floor tile must wake a supported pile on return even
    // when another part of the same connected pile still has a floor.
    let (&base, &(point, _)) = reference
        .iter()
        .min_by(|a, b| a.1.0.y.total_cmp(&b.1.0.y))
        .unwrap();
    cross(&mut app, b);
    let mut journey = app.world_mut().resource_mut::<Journey>();
    journey.land.region.rooms.get_mut(&a).unwrap().tiles[point.x.floor() as usize].solid = false;
    cross(&mut app, a);
    app.update();
    assert!(
        bodies
            .iter(app.world())
            .any(|(prop, _, _, asleep)| prop.0 == base && !asleep)
    );
}

#[test]
#[ignore = "requires compiled factory rooms and loot"]
fn factory_crossing_keeps_a_falling_crate_in_motion() {
    let (catalog, pip) = crate::content::test_game().test_inventory();
    let book = &crate::content::LIBRARIES["random_plant"];
    fastrand::seed(17);
    let mut run = book.start(30, 0);
    run.seed = 17;
    let mut region = book.build(&run).unwrap();
    region.scale_land(29);
    let (journey, room) = Journey::enter(region, None).unwrap();
    let a = journey.scene.at;
    let b = [a[0] + 1, a[1], a[2]];
    let feet = room.spawn_point().unwrap();
    let half = room.player.width * 0.5;
    let right = room.columns as f32 - half;
    let size = vec2(room.player.width - 4. / TILE, room.player.height);
    let y = (0..room.rows * 4)
        .map(|i| i as f32 / 4.)
        .find(|&y| {
            room.clear_for(vec2(right, y), size)
                && journey.land.region.rooms[&b]
                    .clear_for(vec2(half + 9. / TILE, y + 1. / TILE), size)
        })
        .unwrap();
    let target = room
        .objects
        .iter()
        .enumerate()
        .filter(|(_, o)| o.id == "woodbox")
        .max_by(|a, b| a.1.center[0].total_cmp(&b.1.center[0]))
        .unwrap()
        .0;
    let mut app = physics_pair(journey, room, feet, pip, catalog);
    app.update();
    let world = app.world_mut();
    let mut bodies = world.query_filtered::<(&Prop, &Position), With<Falling>>();
    let mut height = |w: &World| bodies.iter(w).find(|(p, _)| p.0 == target).unwrap().1.y;
    let ground = height(world);
    // An actual fall is still in progress at the seam. At 128 Hz the
    // predicted contact is in the last hidden step before our first return.
    for (prop, mut pos, mut velocity) in world
        .query::<(&Prop, &mut Position, &mut LinearVelocity)>()
        .iter_mut(world)
    {
        if prop.0 == target {
            pos.y += 1.5;
            velocity.y = -26.;
        }
    }
    // Cross the real exit in both directions while the box is falling.
    for (step, (side, entry, to)) in [(1., right, b), (-1., half, a)]
        .into_iter()
        .cycle()
        .take(16)
        .enumerate()
    {
        for _ in 0..3 {
            app.update();
        }
        let w = app.world_mut();
        let mut actor = w.query::<&mut Player>();
        let mut player = actor.single_mut(w).unwrap();
        player.feet = vec2(entry, y);
        player.outward.x = side;
        app.update();
        let journey = app.world().resource::<Journey>();
        assert_eq!(journey.scene.at, to);
        if step == 0 {
            assert!(journey.land.region.rooms[&a].objects[target].center[1] > ground);
        }
    }
    for _ in 0..crate::SIMULATION_HZ / 2 {
        app.update();
    }
    assert!((height(app.world()) - ground).abs() * TILE < 1.);
}
