use super::*;

#[test]
#[ignore = "uses the compiled story and weapon tables"]
fn story_weapons_reload_independently_and_use_their_own_accuracy_and_criticals() {
    let game = crate::content::test_game();
    let programs: crate::story::data::Programs = game.decode("story").unwrap();
    let data = &crate::content::PIP;
    let mut flights = Flights::default();
    let replay = |actor: &str, frames: u16| {
        let mut cycles = [AlliedCycle::default(); 2];
        let mut shots = [Vec::new(), Vec::new()];
        for frame in 0..frames {
            for (slot, action) in programs.support[actor].iter().enumerate() {
                let spec = &data.ranged[&action.action][action.tier];
                let entry = &data.entries[&GoodKind::Weapon][&action.action];
                if cycles[slot].support(true, spec, entry, action.tier) == Discharge::Fired {
                    shots[slot].push(frame);
                }
            }
        }
        shots
    };
    assert_eq!(replay("calam", 180)[0], [0, 24, 48, 72, 96, 179]);
    let [rifle, rockets] = replay("steel3", 301);
    assert_eq!(&rifle[44..46], [220, 284]);
    assert_eq!(rockets, [0, 150, 300]);
    let action = &programs.support["calam6"][0];
    let spec = &data.ranged[&action.action][action.tier];
    let gun = &data.entries[&GoodKind::Weapon][&action.action];
    let round = &data.entries[&GoodKind::Item][&gun.ammo];
    flights.support(
        Level::default(),
        action,
        spec,
        Some(round),
        Vec2::ZERO,
        WeaponAim::mounted(Vec2::ZERO, 0., false),
    );
    let shot = &flights.through[0];
    assert_eq!((shot.precision, shot.anti_precision), (27., 8.));
    assert_eq!(shot.effects.penetration, 20.);
    assert_eq!(shot.effects.critical.chance, 0.2);
    assert_eq!(shot.effects.critical.multiplier, 2.5);

    let base = &crate::content::LIBRARIES["random_mbase"];
    let mut run = base.start(22, 0);
    run.seed = 0;
    let map = base.build(&run).unwrap();
    let ally = map.rooms[&map.start]
        .objects
        .iter()
        .find(|o| o.id == "steel2")
        .unwrap();
    let level = Level::for_object(ally);
    assert!(level.value > 0.);
    let launcher = &programs.support["steel2"][1];
    let rocket = &data.ranged[&launcher.action][launcher.tier];
    flights.support(
        level,
        launcher,
        rocket,
        None,
        Vec2::ZERO,
        WeaponAim::mounted(Vec2::ZERO, 0., false),
    );
    let shot = &flights.ordinary[0];
    let skill = 1. + 0.035 * level.value;
    assert_eq!(shot.damage, 50. * skill);
    assert_eq!(shot.blast.as_ref().unwrap().damage, 150. * skill);
    assert_eq!(shot.precision, 9. * ((1. + skill) * 0.5));
    assert_eq!(shot.effects.critical.chance, level.value * 0.01);
}

#[cfg(feature = "client")]
fn firing_world() -> (World, Entity, Entity) {
    let (mut world, _, target, _) = strike::mortal_target();
    world.insert_resource(
        crate::content::test_game()
            .decode::<PulseData>("pulse")
            .unwrap(),
    );
    world.init_resource::<CastOrigins>();
    world.init_resource::<Messages<Disturbance>>();
    world.init_resource::<Messages<burst::Burst>>();
    world.init_resource::<Messages<MotorCue>>();
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs_f32(1. / REFERENCE_HZ));
    let player = world
        .query_filtered::<Entity, With<Player>>()
        .single(&world)
        .unwrap();

    (world, player, target)
}

#[cfg(feature = "client")]
fn pistol_shot(world: &World, origin: Vec2) -> Flights {
    let spec = &world.resource::<crate::pip_data::PipData>().ranged["p10mm"][0];
    let mut flights = Flights::default();
    flights.companion(
        (PlayerId::HOST, Entity::PLACEHOLDER),
        "p10mm",
        spec,
        origin,
        0.,
    );
    flights
}

#[cfg(feature = "client")]
#[cfg(feature = "coop")]
#[test]
#[ignore = "requires the compiled player and pistol tables"]
fn friendly_fire_only_hits_other_players_with_direct_player_shots() {
    let (mut world, host, _) = firing_world();
    world.init_resource::<Messages<crate::creature::HitFx>>();
    world.resource_mut::<Room>().tiles.fill(default());
    let feet = vec2(3., 3.);
    world.get_mut::<Player>(host).unwrap().feet = feet;
    let guest = strike::spawn_guest(&mut world, feet);
    let mut step = Schedule::default();
    // Ordinary rounds find targets before blink, piercing rounds at impact.
    let blink = move |mut players: Query<&mut Player>| {
        players.get_mut(guest).unwrap().feet = feet;
    };
    step.add_systems((advance, blink, strike::hit).chain());
    for (friendly_fire, companion, pierce) in [
        (true, true, 0.),
        (true, false, 0.),
        (false, false, 0.),
        (true, false, 0.5),
        (false, false, 0.5),
    ] {
        world.insert_resource(coop::Rules {
            friendly_fire,
            ..default()
        });
        let mut flights = pistol_shot(&world, feet + Vec2::Y);
        let mut shot = flights.ordinary.pop().unwrap();
        if !companion {
            shot.effects.companion = None;
            shot.effects.weapon = Some(strike::PlayerWeapon::Projectile);
        }
        shot.precision = 0.;
        shot.path.dir = Vec2::X;
        shot.path.span = 0.1;
        shot.damage = 30.;
        shot.pierce = pierce;
        if pierce > 0. {
            world.get_mut::<Player>(guest).unwrap().feet = feet + Vec2::X * 4.;
        }
        flights.launch(shot);
        world.insert_resource(flights);
        let before = world.get::<Vitals>(guest).unwrap().health;
        step.run(&mut world);
        assert_eq!(world.get::<Vitals>(host).unwrap().health, 100.);
        assert_eq!(
            world.get::<Vitals>(guest).unwrap().health < before,
            friendly_fire && !companion
        );
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled weapon and grenade rack tables"]
fn shooting_an_armed_rack_detonates_its_actual_payload_once() {
    let region = crate::content::test_land("hql");
    let rack = region
        .rooms
        .values()
        .flat_map(|r| &r.objects)
        .find(|o| o.uid == "hqlDam1")
        .unwrap();
    assert!(rack.interactive && !rack.opened && rack.contents.len() == 3);
    assert!(rack.contents.iter().all(|round| round.id == "plagr"));
    let (mut world, _, entity) = firing_world();
    let pos = world.get::<Position>(entity).unwrap().0;
    world.init_resource::<StoryState>();
    world
        .entity_mut(entity)
        .remove::<crate::creature::Brain>()
        .insert((Health(rack.hp), devices::Clock::default()));
    let mut room = world.resource_mut::<Room>();
    room.tiles.fill(default());
    room.objects[0] = rack.clone();
    room.objects[0].center = pos.to_array();
    let mut flights = pistol_shot(&world, pos - Vec2::X * 0.5);
    flights.ordinary[0].damage = 2. * rack.hp;
    world.insert_resource(flights);
    let mut step = Schedule::default();
    step.add_systems((advance, strike::hit, devices::step).chain());
    step.run(&mut world);
    step.run(&mut world);
    let mut blasts = world
        .resource::<Messages<burst::Burst>>()
        .iter_current_update_messages();
    let blast = blasts.next().unwrap();
    assert_eq!(blast.radius, 230. / TILE);
    assert_eq!(blast.force, 300.);
    assert_eq!(
        blast.damage,
        225. * (1. + 0.05 * rack.device.as_ref().unwrap().difficulty) * 3.
    );
    assert!(blasts.next().is_none());
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled weapon and creature tables"]
fn an_ordinary_round_stops_at_one_room_slot_when_a_body_overlaps_a_living_target() {
    let (mut world, _, live) = firing_world();
    let center = world.get::<Position>(live).unwrap().0;
    let (body, _) = strike::fallen_target(world.resource(), center);
    let corpse = world
        .spawn((Prop(1), Position(center), Health(0.), body))
        .id();
    let mut room = world.resource_mut::<Room>();
    room.tiles.fill(default());
    room.objects[0].enabled = true;
    room.objects[0].size = [1., 1.];
    room.objects = vec![room.objects[0].clone(); 2];
    let mut step = Schedule::default();
    step.add_systems(advance);
    // Reverse room order without changing the archetypes or spawn order.
    for (first, second) in [(corpse, live), (live, corpse)] {
        world.get_mut::<Prop>(first).unwrap().0 = 0;
        world.get_mut::<Prop>(second).unwrap().0 = 1;
        let mut flights = pistol_shot(&world, center - Vec2::X * 0.1);
        flights.ordinary[0].path.dir = Vec2::X;
        flights.ordinary[0].path.span = 0.1;
        world.insert_resource(flights);
        step.run(&mut world);
        let hits = world
            .resource_mut::<Messages<Blow>>()
            .drain()
            .collect::<Vec<_>>();
        assert!(
            matches!(hits.as_slice(), [Blow { target: Impact::Creature { entity, .. }, .. }] if *entity == first)
        );
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled pistol and target data"]
fn steel_target_uses_robot_impact_for_ordinary_rounds() {
    let (mut world, _, target) = firing_world();
    let pos = world.get::<Position>(target).unwrap().0;
    world
        .entity_mut(target)
        .remove::<crate::creature::Brain>()
        .insert(Health(500.));
    let mut step = Schedule::default();
    step.add_systems(advance);
    for (mat, expected) in [(1, 1), (0, 10)] {
        let mut room = world.resource_mut::<Room>();
        room.tiles.fill(default());
        let obj = &mut room.objects[0];
        obj.kind = crate::room::Kind::Training;
        obj.actor = None;
        obj.id = "training".into();
        obj.size = [0.6, 1.];
        obj.mat = mat;
        obj.threshold = 0.;
        world.insert_resource(pistol_shot(&world, pos - Vec2::X * 0.5));
        step.run(&mut world);
        let impacts = world
            .resource_mut::<Messages<crate::pulse::PulseFx>>()
            .drain()
            .filter_map(|e| match e {
                crate::pulse::PulseFx::Impact { material, .. } => Some(material),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(impacts, [expected]);
    }
}

#[cfg(feature = "client")]
fn load_rifle(world: &mut World, player: Entity, rounds: u32) -> (Schedule, Id) {
    load_gun(world, player, rounds, "zebr", 0, "p556")
}

#[cfg(feature = "client")]
fn load_gun(
    world: &mut World,
    player: Entity,
    rounds: u32,
    model: &str,
    variant: u8,
    cartridge: &str,
) -> (Schedule, Id) {
    let catalog = world.resource::<Catalog>();
    let data = world.resource::<crate::pip_data::PipData>();
    let gun = catalog.find(GoodKind::Weapon, model, variant).unwrap();
    let ammo = catalog.find(GoodKind::Item, cartridge, 0).unwrap();
    let entry = data.entry(catalog.get(gun));
    let reload = entry.magazine(variant).reload_ticks;
    let mut bag = Inventory::default();
    bag.take(catalog, gun, default()).unwrap();
    bag.finish_switch();
    bag.add_stack(ammo, rounds);
    assert!(bag.reload(catalog, data, None));
    world.entity_mut(player).insert(bag);
    {
        let mut vitals = world.get_mut::<Vitals>(player).unwrap();
        vitals.progress.skills.insert("smallguns".into(), 100);
        vitals.progress.level = 30;
    }
    let mut step = Schedule::default();
    step.add_systems((sats::step, route, advance, crate::magazine::tick).chain());
    for _ in 0..reload {
        step.run(world);
    }
    assert_eq!(world.get::<Inventory>(player).unwrap().loaded(gun), rounds);
    (step, gun)
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled weapons and pulse data"]
fn ripper_releases_motor_before_the_committed_stroke_ends() {
    let (mut world, player, _) = firing_world();
    let (mut step, tool) = load_gun(&mut world, player, 6, "ripper", 0, "batt");
    step.add_systems(swing::advance.after(route).before(advance));
    world
        .get_mut::<Vitals>(player)
        .unwrap()
        .progress
        .skills
        .insert("melee".into(), 100);
    *crate::local_mut::<Controls>(&mut world) = Controls::holding(&[Action::Attack]);
    step.run(&mut world);
    assert!(crate::local::<swing::Swing>(&world).spinning);
    let mut cues = world.resource_mut::<Messages<MotorCue>>();
    let start = cues.drain().next().unwrap();
    assert_eq!(start.sample, "pila_s");
    assert!(start.start_charge.is_some());
    *crate::local_mut::<Controls>(&mut world) = Controls::default();
    step.run(&mut world);
    let saw = crate::local::<swing::Swing>(&world);
    assert!(!saw.spinning);
    assert_eq!(saw.attacking(), Some(tool));
    assert_eq!(world.get::<Inventory>(player).unwrap().loaded(tool), 4);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled weapons and pulse data"]
fn lone_wanderer_rearms_after_one_tick_up_without_auto_fire() {
    let (mut world, player, _) = firing_world();
    let (mut step, gun) = load_gun(&mut world, player, 4, "p10mm", 1, "p10");
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs_f32(1. / 128.));
    for remaining in [3, 2] {
        *crate::local_mut::<Controls>(&mut world) = Controls::holding(&[Action::Attack]);
        for _ in 0..48 {
            step.run(&mut world);
        }
        assert_eq!(
            world.get::<Inventory>(player).unwrap().loaded(gun),
            remaining
        );
        *crate::local_mut::<Controls>(&mut world) = Controls::default();
        step.run(&mut world);
    }
}

#[cfg(feature = "client")]
fn crossing_schedule(world: &mut World) -> Schedule {
    use crate::play::journey::{offscreen, transfer};
    world.init_resource::<Messages<CameraImpulse>>();
    let mut tick = Schedule::default();
    tick.add_systems(
        (
            advance,
            strike::hit,
            transfer::collect_exits,
            offscreen::step,
        )
            .chain(),
    );
    tick
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled weapons and pulse data"]
fn player_rounds_hit_placed_charges_across_a_room_seam() {
    for (weapon, hp, survivors) in [
        ("p10mm", 3., &[2, 1][..]),
        ("anti", 3., &[3, 1]),
        ("plar", 10., &[1, 1, 1, 0]),
    ] {
        let (mut world, avatar, old_target) = firing_world();
        world.despawn(old_target);
        let room = crate::creature::tests::arena();
        let next = [1, 0, 0];
        let mut journey = Journey::default();
        journey.land.region.rooms.insert(next, room.clone());
        let data = world.resource::<crate::pip_data::PipData>();
        let at = vec2(1., 2.5);
        let charge = || {
            toss::Toss::new(
                world
                    .resource::<Catalog>()
                    .find(GoodKind::Weapon, "x37", 0)
                    .unwrap(),
                &data.toss["x37"],
                world.get::<Vitals>(avatar).unwrap(),
                &WeaponStats::support(1.),
                at,
                at,
                false,
            )
        };
        let charges = (0..survivors[0]).map(|_| charge()).collect::<Vec<_>>();
        let spec = &data.ranged[weapon][0];
        let mut shots = Flights::default();
        let mut fire = |x| {
            shots.allied(
                &spec.cast,
                spec,
                WeaponAim {
                    origin: vec2(x, at.y),
                    ..default()
                },
                Vec2::ZERO,
                WeaponStats::support(1.),
                None,
            );
        };
        fire(7.8);
        if weapon == "plar" {
            // The second round follows two fixed steps behind the first.
            fire(7.8 - 2. * (80. / TILE) * REFERENCE_HZ / crate::SIMULATION_HZ as f32);
            world
                .resource_mut::<Time<Fixed>>()
                .advance_by(std::time::Duration::from_secs_f32(
                    1. / crate::SIMULATION_HZ as f32,
                ));
        } else if weapon == "anti" {
            // One charge took this round before crossing. The two untouched
            // casings at the same coordinates must still both be hit.
            shots.through[0]
                .crossed
                .push(Passed::Body(toss::Body::Charge(charges[0].id)));
        }
        for item in charges {
            journey.land.move_toss(next, item, Some(Health(hp)), None);
        }
        for shot in shots.ordinary.iter_mut().chain(&mut shots.through) {
            shot.path.gunner = crate::pulse::Gunner::Player(crate::play::PlayerId::HOST);
            shot.path.dir = Vec2::X;
            if weapon == "plar" {
                // Residual damage after passing armor. The same plasma round
                // overlaps the casing for two consecutive 128 Hz steps.
                shot.damage = 8.2;
                shot.path.span = 80. / TILE;
            } else {
                shot.path.span = 3.;
            }
        }
        world.insert_resource(room);
        world.insert_resource(journey);
        world.insert_resource(shots);
        let mut tick = crossing_schedule(&mut world);
        // First transfer the casings and the bullet, then sample the remaining
        // arc before either broken casing can start a chain reaction.
        for &expected in survivors {
            tick.run(&mut world);
            assert_eq!(
                world
                    .resource::<Journey>()
                    .land
                    .resident_devices(next, 2, 1)
                    .count(),
                expected,
                "{weapon}"
            );
        }
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled weapons and pulse data"]
fn incoming_magic_ray_obeys_the_same_material_sound_gate_as_local_fire() {
    for (weapon, expected) in [("mray", 0), ("zebr", 1)] {
        let (mut world, _, old_target) = firing_world();
        world.despawn(old_target);
        let room = crate::creature::tests::arena();
        let mut next = room.clone();
        let cell = &mut next.tiles[2 * 8 + 1];
        cell.solid = true;
        cell.mat = 1;
        cell.hp = 100.;
        cell.threshold = 0.;
        let mut journey = Journey::default();
        journey.land.region.rooms.insert([1, 0, 0], next);
        world.insert_resource(room);
        world.insert_resource(journey);
        let mut shots = Flights::default();
        let spec = &world.resource::<crate::pip_data::PipData>().ranged[weapon][0];
        shots.companion(
            (PlayerId::HOST, Entity::PLACEHOLDER),
            &spec.cast,
            spec,
            vec2(7.8, 2.5),
            0.,
        );
        for shot in shots.ordinary.iter_mut().chain(&mut shots.through) {
            shot.path.gunner = crate::pulse::Gunner::Player(crate::play::PlayerId::HOST);
            shot.path.dir = Vec2::X;
            shot.path.span = 3.;
        }
        world.insert_resource(shots);
        let mut tick = crossing_schedule(&mut world);
        for _ in 0..3 {
            tick.run(&mut world);
        }
        let next = &world.resource::<Journey>().land.region.rooms[&[1, 0, 0]];
        assert!(next.tiles[2 * 8 + 1].hp < 100., "{weapon} missed");
        assert_eq!(
            world.resource::<Messages<SpatialCue>>().len(),
            expected,
            "{weapon}"
        );
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled weapons and pulse data"]
fn rocket_ownership_and_remaining_travel_survive_crossing() {
    let (mut world, _, old_target) = firing_world();
    world.despawn(old_target);
    let room = crate::creature::tests::arena();
    world.insert_resource(room.clone());
    let mut journey = Journey::default();
    let next = [1, 0, 0];
    journey.land.region.rooms.insert(next, room.clone());
    world.insert_resource(journey);

    let mut shots = Flights::default();
    let data = world.resource::<crate::pip_data::PipData>();
    let start = vec2(7.8, 2.5);
    let pet = Some(Entity::PLACEHOLDER);
    for (id, owner) in [("mlau", None), ("mlau", pet), ("anti", pet), ("anti", pet)] {
        let spec = &data.ranged[id][0];
        let mut stats = WeaponStats::support(1.);
        stats.effects.companion = owner;
        stats.precision = 0.;
        shots.allied(
            &spec.cast,
            spec,
            WeaponAim {
                origin: start,
                ..default()
            },
            Vec2::ZERO,
            stats,
            None,
        );
    }
    for shot in shots.ordinary.iter_mut().chain(&mut shots.through) {
        if shot.effects.credits_player() {
            shot.path.gunner = crate::pulse::Gunner::Player(crate::play::PlayerId::HOST);
        }
        shot.path.dir = Vec2::X;
        shot.path.span = 3.;
        shot.confidence = 1.;
    }
    world.insert_resource(shots);
    let mut tick = Schedule::default();
    tick.add_systems((advance, strike::hit).chain());
    tick.run(&mut world);
    assert!(world.resource::<Messages<burst::Burst>>().is_empty());
    let mut flights = world.resource_mut::<Flights>();
    let mut exits = flights.drain_exits();
    let mut wall = room.clone();
    wall.tiles[2 * 8 + 2].solid = true;
    for owner in [None, pet] {
        let (to, mut rocket) = exits.next().unwrap();
        assert_eq!(to, next);
        assert!(rocket.path.pos.x < 0.1);
        assert_eq!(rocket.effects.companion, owner);
        assert_eq!(
            rocket.entrance().map(|p| p.to),
            owner.is_none().then_some([0; 3])
        );
        let mut arc = Segment::new(&mut rocket, 0.);
        let ShotStep::Stopped(Some(blast)) = rocket.step(&wall, &mut arc, |_, _, _| None) else {
            panic!("the rocket must explode before the wall");
        };
        assert!((1.7..2.).contains(&blast.center.x));
        assert_eq!(blast.effects.companion, owner);
        assert_eq!(blast.effects.credits_player(), owner.is_none());
    }

    let (_, mut bullet) = exits.next().unwrap();
    let (_, visible) = exits.next().unwrap();
    drop(exits);
    flights.resume(visible);
    let mut arc = Segment::new(&mut bullet, 1.);
    assert!(matches!(
        bullet.step(&room, &mut arc, |_, _, _| None),
        ShotStep::Flying
    ));
    // Following the shot into the other room must not cost a frame of travel.
    tick.run(&mut world);
    let resumed = &world.resource::<Flights>().through[0];
    assert!(bullet.path.pos.x > 5.5);
    assert_eq!(resumed.path.pos, bullet.path.pos);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled weapons and pulse data"]
fn explosive_flights_detonate_once_on_steam_wall_boundary_or_expiry() {
    let (mut world, _, _) = firing_world();
    let limit = {
        let mut room = world.resource_mut::<Room>();
        room.tiles.fill(default());
        let row = 8 * room.columns as usize;
        room.tiles[row + 11].water = true;
        room.tiles[row + 13].solid = true;
        room.columns as f32
    };
    let mut shots = Flights::default();
    let data = world.resource::<crate::pip_data::PipData>();
    for (x, model, round) in [
        (10.95, "glau", Some("gren40_8")),
        (12.95, "glau", Some("gren40_9")),
        (limit - 0.05, "mlau", None),
        (12.95, "eclipse", None),
        (15., "bfg", Some("crystal_6")),
    ] {
        let spec = &data.ranged[model][0];
        shots.companion(
            (PlayerId::HOST, Entity::PLACEHOLDER),
            &spec.cast,
            spec,
            vec2(x, 8.5),
            0.,
        );
        let shot = shots.ordinary.last_mut().unwrap();
        let ammo = round.map(|id| &data.entries[&GoodKind::Item][id]);
        shot.apply_round(spec, ammo, if model == "eclipse" { 1. } else { 0. });
    }
    // Leave one live projectile in the room until its normal expiry.
    let bfg = shots.ordinary.last_mut().unwrap();
    bfg.path.span = 0.;
    world.insert_resource(shots);
    let mut tick = Schedule::default();
    tick.add_systems(advance);
    tick.run(&mut world);
    let bursts: Vec<_> = world
        .resource_mut::<Messages<burst::Burst>>()
        .drain()
        .collect();
    assert_eq!(bursts.len(), 4);
    assert!(world.resource::<Room>().wet(bursts[0].center));
    assert!(bursts[1].center.x < 13.);
    assert!(world.resource::<Room>().contains_point(bursts[2].center));
    // Eclipse has no direct damage. Even a wall with material zero must
    // trigger its own animation once, with no generic plasma detonation.
    assert!(bursts[3].visual == burst::BlastFx::Impact);
    let name = &world.resource::<crate::pip_data::PipData>().ranged["eclipse"][0].cast;
    let clips = world
        .resource::<Messages<PulseFx>>()
        .iter_current_update_messages()
        .filter(|fx| matches!(fx, PulseFx::Impact { art: crate::pulse::ImpactArt::Projectile(symbol), material, .. } if symbol == name && *material > 0))
        .count();
    assert_eq!(clips, 1);
    for _ in 0..101 {
        tick.run(&mut world);
    }
    assert!(world.resource::<Flights>().ordinary.is_empty());
    assert_eq!(world.resource::<Messages<burst::Burst>>().len(), 1);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled weapons and pulse data"]
fn an_empty_burst_finishes_on_time_without_extra_shots() {
    let (mut world, player, _) = firing_world();
    let (mut step, gun) = load_rifle(&mut world, player, 1);
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs_f32(1. / 128.));
    *crate::local_mut::<Controls>(&mut world) = Controls::holding(&[Action::Attack]);
    step.run(&mut world);
    *crate::local_mut::<Controls>(&mut world) = Controls::default();
    let busy = |world: &World| world.get::<Inventory>(player).unwrap().attack_cooldown() > 0.;
    assert_eq!(world.get::<Inventory>(player).unwrap().loaded(gun), 0);
    // zebr occupies 4 intervals of 3 frames, including the silent tail.
    let ticks = (12. * 128. / REFERENCE_HZ).ceil() as usize;
    for _ in 1..ticks {
        assert!(busy(&world));
        step.run(&mut world);
    }
    assert!(!busy(&world));
    assert_eq!(world.resource::<Messages<Disturbance>>().len(), 1);
    let rifle = &world.resource::<crate::pip_data::PipData>().ranged["zebr"][0];
    let shots = world
        .resource::<Messages<SpatialCue>>()
        .iter_current_update_messages()
        .filter(|SpatialCue(Cue(name, _), _)| name == &rifle.sound);
    assert_eq!(shots.count(), 1);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled weapons and pulse data"]
fn stowing_allows_the_current_burst_only_while_the_gun_is_attached() {
    let (mut world, player, _) = firing_world();
    let (mut step, gun) = load_rifle(&mut world, player, 24);
    step.add_systems(advance_switches.before(sats::step));
    *crate::local_mut::<Controls>(&mut world) = Controls::holding(&[Action::Attack]);
    step.run(&mut world);
    assert_eq!(world.get::<Inventory>(player).unwrap().loaded(gun), 23);
    world.get_mut::<Inventory>(player).unwrap().stow();
    // Follow-ups at frames three and six precede detach at frame ten.
    for _ in 0..10 {
        step.run(&mut world);
    }
    let bag = world.get::<Inventory>(player).unwrap();
    assert_eq!(bag.held(), None);
    assert_eq!(bag.loaded(gun), 21);
    assert_eq!(world.resource::<Messages<Disturbance>>().len(), 3);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled weapons and pulse data"]
fn a_committed_burst_tracks_a_turn_without_spending_a_replacement_order() {
    let (mut world, player, target) = firing_world();
    let (mut step, gun) = load_rifle(&mut world, player, 24);
    // Half a world frame now advances one firing frame in S.A.T.S.
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs_f32(0.5 / REFERENCE_HZ));
    let catalog = world.resource::<Catalog>();
    let data = world.resource::<crate::pip_data::PipData>();
    let spec = *data.sats_for(catalog.get(gun)).unwrap();
    let bag = |world: &World| world.get::<Inventory>(player).unwrap().loaded(gun);
    let order = |world: &mut World| {
        let point = world.get::<Position>(target).unwrap().0;
        let mut sats = crate::local_mut::<sats::Sats>(world);
        sats.begin(gun);
        assert!(sats.select(Some(target), point, &spec, 1.));
        sats.confirm();
        sats.points()
    };
    let initial = order(&mut world);
    // Neither quick slot is bound. Holding G/T must leave the order intact.
    *crate::local_mut::<Controls>(&mut world) = Controls::holding(&[Action::Throw, Action::Magic]);
    for _ in 0..15 {
        step.run(&mut world);
        if bag(&world) < 24 {
            break;
        }
    }
    assert_eq!(bag(&world), 23);
    // The second shot has to leave on time, before the barrel has turned around.
    world.get_mut::<Position>(target).unwrap().0 = vec2(-5., -4.);
    for _ in 0..3 {
        step.run(&mut world);
    }
    assert_eq!(bag(&world), 22);
    assert!(
        (initial - crate::local::<sats::Sats>(&world).points() - spec.cost * 2. / 3.).abs() < 0.001
    );

    // Replanning on the very same entity must not transfer the last shot.
    let remaining = order(&mut world);
    for _ in 0..3 {
        step.run(&mut world);
    }
    assert_eq!(bag(&world), 21);
    assert_eq!(crate::local::<sats::Sats>(&world).points(), remaining);
    assert_eq!(crate::local::<sats::Sats>(&world).queued(), 1);
    assert!(world.get::<Inventory>(player).unwrap().attack_cooldown() > 3.);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled weapons and pulse data"]
fn sats_doubles_reload_and_the_last_burst_recovery_without_extra_ap() {
    let (mut world, player, target) = firing_world();
    let (mut step, gun) = load_rifle(&mut world, player, 1);
    let mut bag = world.entity_mut(player).take::<Inventory>().unwrap();
    let catalog = world.resource::<Catalog>();
    let data = world.resource::<crate::pip_data::PipData>();
    let spec = *data.sats_for(catalog.get(gun)).unwrap();
    let reload = data.entry(catalog.get(gun)).reload_ticks;
    let ammo = bag.ammo_id(gun).unwrap();
    bag.add_stack(ammo, 23);
    assert!(bag.reload(catalog, data, None));
    world.entity_mut(player).insert(bag);
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs_f32(0.5 / REFERENCE_HZ));
    step.run(&mut world);
    let progress = |world: &World| {
        world
            .get::<Inventory>(player)
            .unwrap()
            .reload_progress()
            .unwrap()
    };
    let ordinary = progress(&world);
    let point = world.get::<Position>(target).unwrap().0;
    let initial = {
        let mut sats = crate::local_mut::<sats::Sats>(&mut world);
        sats.begin(gun);
        assert!(sats.select(Some(target), point, &spec, 1.));
        assert_eq!(sats.weapon_frames(gun, 1.), 1.);
        sats.confirm();
        sats.points()
    };
    step.run(&mut world);
    assert!((progress(&world) - 3. * ordinary).abs() < 0.00001);
    // Waiting for the magazine cannot spend AP. A zebr burst then fires
    // on frames 0, 3 and 6, followed by six frames of recovery.
    assert_eq!(crate::local::<sats::Sats>(&world).points(), initial);
    let mut crossed = false;
    for _ in 0..reload + 15 {
        step.run(&mut world);
        if !crossed && world.get::<Inventory>(player).unwrap().loaded(gun) == 23 {
            let (mut aim, mut sats) = world
                .query::<(&mut Aim, &mut sats::Sats)>()
                .get_mut(&mut world, player)
                .unwrap();
            aim.translate(Vec2::X, &mut sats);
            assert_eq!(sats.aimed_entity(), None);
            assert_eq!(sats.aiming_at(), Some(point + Vec2::X));
            crossed = true;
        }
        if crate::local::<sats::Sats>(&world).queued() == 0 {
            break;
        }
    }
    assert!(crossed);
    let points = crate::local::<sats::Sats>(&world).points();
    assert!((initial - points - spec.cost).abs() < 0.001);
    let bag = world.get::<Inventory>(player).unwrap();
    assert_eq!(bag.loaded(gun), 21);
    assert_eq!(bag.attack_cooldown(), 5.);
    for _ in 0..5 {
        step.run(&mut world);
    }
    assert_eq!(
        world.get::<Inventory>(player).unwrap().attack_cooldown(),
        0.
    );
    step.run(&mut world);
    assert_eq!(
        crate::local::<sats::Sats>(&world).weapon_frames(gun, 1.),
        1.
    );
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled weapons and pulse data"]
fn sats_executes_with_the_switch_destination_only_after_it_is_ready() {
    let (mut world, player, target) = firing_world();
    let (_, rifle) = load_rifle(&mut world, player, 1);
    let mut bag = world.entity_mut(player).take::<Inventory>().unwrap();
    let catalog = world.resource::<Catalog>();
    let pistol = catalog.find(GoodKind::Weapon, "p10mm", 0).unwrap();
    bag.take(catalog, pistol, default()).unwrap();
    bag.select(catalog, pistol, default()).unwrap();
    bag.finish_switch();
    bag.select(catalog, rifle, default()).unwrap();
    let spec = *world
        .resource::<crate::pip_data::PipData>()
        .sats_for(catalog.get(rifle))
        .unwrap();
    assert_eq!(bag.held(), Some(pistol));
    assert_eq!(bag.selected(), Some(rifle));
    world.entity_mut(player).insert(bag);

    let delta = std::time::Duration::from_millis(100);
    world.resource_mut::<Time<Fixed>>().advance_by(delta);
    let point = world.get::<Position>(target).unwrap().0;
    let initial = {
        let mut sats = crate::local_mut::<sats::Sats>(&mut world);
        sats.begin(rifle);
        assert!(sats.select(Some(target), point, &spec, 1.));
        assert_eq!(sats.switch_time(rifle, delta), delta);
        sats.confirm();
        assert_eq!(sats.switch_time(pistol, delta), delta);
        sats.points()
    };
    let mut step = Schedule::default();
    step.add_systems(
        (
            crate::inventory::advance_switches,
            sats::step,
            route,
            advance,
        )
            .chain(),
    );
    // A half-second of execution advances a full second of the switch.
    for held in [Some(pistol), None, None, Some(rifle)] {
        step.run(&mut world);
        let bag = world.get::<Inventory>(player).unwrap();
        assert_eq!(bag.held(), held);
        assert!(bag.is_switching());
        assert_eq!(bag.loaded(rifle), 1);
        let sats = crate::local::<sats::Sats>(&world);
        assert_eq!(sats.queued(), 1);
        assert_eq!(sats.points(), initial);
    }
    step.run(&mut world);
    assert!(!world.get::<Inventory>(player).unwrap().is_switching());
    for _ in 0..15 {
        if world.get::<Inventory>(player).unwrap().loaded(rifle) == 0 {
            break;
        }
        step.run(&mut world);
    }
    assert_eq!(world.get::<Inventory>(player).unwrap().loaded(rifle), 0);
    assert!(crate::local::<sats::Sats>(&world).points() < initial);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled weapons and pulse data"]
fn a_quick_throw_waits_for_recovery_only_when_it_is_the_primary_weapon() {
    let (mut world, player, _) = firing_world();
    let mut step = Schedule::default();
    step.add_systems((route, advance, crate::magazine::tick).chain());
    let catalog = world.resource::<Catalog>();
    let item = catalog.find(GoodKind::Item, "hgren", 0).unwrap();
    let grenade = catalog.find(GoodKind::Weapon, "hgren", 0).unwrap();
    let rapid = world.resource::<crate::pip_data::PipData>().toss["hgren"].rapid;
    for primary in [false, true] {
        let catalog = world.resource::<Catalog>();
        let mut bag = Inventory::new_game(catalog, true);
        bag.take(catalog, item, default()).unwrap();
        bag.add_stack(item, 1);
        assert!(bag.bind_shortcut(grenade, 29));
        if primary {
            bag.select(catalog, grenade, default()).unwrap();
            bag.finish_switch();
        } else {
            // G works during a switch even if the throw is hidden in the inventory.
            assert!(bag.is_switching());
            bag.set_hidden(catalog, grenade, true).unwrap();
        }
        world.entity_mut(player).insert(bag);
        *crate::local_mut::<Controls>(&mut world) = Controls::holding(&[Action::Throw]);
        step.run(&mut world);
        assert_eq!(world.get::<Inventory>(player).unwrap().quantity(item), 1);
        assert!(!crate::local::<Controls>(&world).held(Action::Throw));
        *crate::local_mut::<Controls>(&mut world) = Controls::holding(&[Action::Throw]);
        for _ in 0..=rapid.ceil() as u32 {
            step.run(&mut world);
        }
        assert_eq!(
            world.get::<Inventory>(player).unwrap().quantity(item),
            u32::from(!primary)
        );
        assert!(!crate::local::<Controls>(&world).held(Action::Throw));
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled weapons and pulse data"]
fn an_empty_reload_consumes_attack_even_with_free_ammunition() {
    let (mut world, player, _) = firing_world();
    let mut step = Schedule::default();
    step.add_systems((route, advance).chain());
    for alicorn in [false, true] {
        let catalog = world.resource::<Catalog>();
        let mut bag = if alicorn {
            let mut bag = Inventory::default();
            bag.set_alicorn(catalog, true);
            let gun = catalog.find(GoodKind::Weapon, "a_expl", 0).unwrap();
            bag.take(catalog, gun, default()).unwrap();
            bag
        } else {
            Inventory::new_game(catalog, true)
        };
        bag.finish_switch();
        assert!(bag.reload(catalog, world.resource(), None));
        world.entity_mut(player).insert(bag);
        *crate::local_mut::<Controls>(&mut world) = Controls::holding(&[Action::Attack]);
        step.run(&mut world);
        assert!(!crate::local::<Controls>(&world).held(Action::Attack));
        assert_eq!(
            world.get::<Inventory>(player).unwrap().reload_progress(),
            Some(0.)
        );
    }
}

#[test]
#[ignore = "requires compiled inventory and spells"]
fn defense_casts_once_with_primary_but_quick_magic_preempts_only_defense() {
    use crate::input::{Bindings, ControlsPlugin, InputButton};
    use bevy::{
        input::{
            ButtonState::{Pressed, Released},
            mouse::MouseButtonInput,
        },
        window::WindowEvent,
    };
    use std::time::Duration;

    let (catalog, data) = crate::content::test_game().test_inventory();
    let main = catalog.find(GoodKind::Weapon, "mbul", 0).unwrap();
    let order = *data.sats_for(catalog.get(main)).unwrap();
    let crystal = catalog.find(GoodKind::Item, "sp_cryst", 0).unwrap();
    let mut bag = Inventory::default();
    bag.take(&catalog, main, default()).unwrap();
    bag.take(&catalog, crystal, default()).unwrap();
    bag.select(&catalog, crystal, default()).unwrap();
    assert!(bag.bind_shortcut(main, 30) && bag.bind_shortcut(crystal, 25));

    let mut app = App::new();
    let actor = app
        .world_mut()
        .spawn((Player::new(Vec2::ONE), bag, Vitals::new(data.physiology)))
        .id();
    app.add_plugins(ControlsPlugin)
        .init_resource::<Time<Virtual>>()
        .init_resource::<Time<Fixed>>()
        .insert_resource(crate::creature::tests::arena())
        .insert_resource(catalog)
        .insert_resource(data)
        .init_resource::<CastOrigins>()
        .add_message::<SpatialCue>()
        .add_systems(
            FixedUpdate,
            (advance_switches, sats::step, route, spell::advance)
                .chain()
                .after(ApplyControls),
        );
    let world = app.world_mut();
    world.resource_mut::<Bindings>().0.extend([
        (InputButton::Mouse(MouseButton::Right), Action::Defend),
        (InputButton::Mouse(MouseButton::Back), Action::Magic),
        (InputButton::Mouse(MouseButton::Forward), Action::Spell1),
    ]);
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(Duration::from_secs(1));
    world.run_schedule(FixedUpdate);
    let mut tick = |queue: bool, edges: &[(MouseButton, bevy::input::ButtonState)]| {
        if queue {
            let mut sats = crate::local_mut::<sats::Sats>(world);
            sats.begin(main);
            assert!(sats.select(None, Vec2::ONE, &order, 1.));
            sats.confirm();
        }
        for &(button, state) in edges {
            world.write_message(WindowEvent::MouseButtonInput(MouseButtonInput {
                button,
                state,
                window: Entity::PLACEHOLDER,
            }));
        }
        world
            .resource_mut::<Time<Fixed>>()
            .advance_by(Duration::from_secs_f32(1. / REFERENCE_HZ));
        world.run_schedule(PreUpdate);
        world.run_schedule(FixedUpdate);
        assert_eq!(crate::local::<sats::Sats>(world).queued(), 0);
        let crystal = world.get::<Vitals>(actor).unwrap().spells.crystal;
        (
            (crystal * REFERENCE_HZ).round() as u8,
            crate::local::<Controls>(world).held(Action::Attack),
        )
    };
    use MouseButton::{Back, Forward, Left, Right};
    // A bare click only clears the queue. Defense clears it first on a
    // simultaneous press, so the main hand may fire and end the hold.
    assert_eq!(tick(true, &[(Left, Pressed)]), (0, false));
    tick(false, &[(Left, Released)]);
    assert_eq!(
        tick(true, &[(Left, Pressed), (Right, Pressed), (Back, Pressed)]),
        (5, true)
    );
    assert_eq!(
        tick(false, &[(Left, Released), (Back, Released)]),
        (4, false)
    );
    // The quick hand blocks C but never consumes an independent spell key.
    assert_eq!(
        tick(
            false,
            &[(Right, Released), (Right, Pressed), (Back, Pressed)]
        ),
        (3, false)
    );
    assert_eq!(tick(false, &[(Forward, Pressed)]), (5, false));
}

#[test]
fn exhausted_magic_retries_only_from_the_held_quick_hand() {
    use Action::{Attack, Magic, Throw};
    for hz in [30, 128] {
        let dt = REFERENCE_HZ / hz as f32;
        let mut cycle = Cycle::default();
        let mut input = Controls::holding(&[Attack, Magic, Throw]);
        cycle.recovery = cycle.pull_charge(0) * 3.;
        assert_eq!(cycle.recovery, 6.);
        assert!(!cycle.accepts_pull(&mut input, Attack, false, true));
        assert!(!input.held(Attack));
        while cycle.recovery > 0. {
            assert!(!cycle.accepts_pull(&mut input, Magic, false, true));
            assert!(!cycle.accepts_pull(&mut input, Throw, false, true));
            cycle.tick(true, dt);
        }
        for action in [Magic, Throw] {
            assert!(input.held(action));
            assert!(cycle.accepts_pull(&mut input, action, false, true));
        }

        // While t_auto is live, a gun keeps the trigger down but
        // a primary spell releases it so a new defense can persist.
        let mut input = Controls::holding(&[Attack]);
        assert!(!cycle.accepts_pull(&mut input, Attack, true, false));
        assert!(input.held(Attack));
        assert!(!cycle.accepts_pull(&mut input, Attack, true, true));
        assert!(!input.held(Attack));
    }
}

#[test]
fn continuous_fire_restarts_one_flash_every_two_source_frames() {
    for hz in [30, 128] {
        let dt = REFERENCE_HZ / hz as f32;
        let mut cycle = Cycle::default();
        let mut cooldown = 0.;
        for round in 0..12 {
            while cooldown > 0. {
                cycle.tick(true, dt);
                cooldown -= dt;
            }
            cycle.flash(3, dt);
            assert_eq!(cycle.flash.as_ref().unwrap().age == 0., round % 2 == 0);
            cooldown += 1.;
        }
        for _ in 0..hz {
            cycle.tick(false, dt);
        }
        assert!(cycle.flash.is_none());
    }
}

#[test]
#[ignore = "requires compiled inventory, pulse and action data"]
fn equipping_a_quick_spell_keeps_one_shared_cooldown() {
    let (catalog, _) = crate::content::inventory_tables();
    let gun = catalog.find(GoodKind::Weapon, "minigun", 0);
    let ray = catalog.find(GoodKind::Weapon, "mray", 0).unwrap();
    let mut aim = Aim::default();
    aim.equip([gun, None, Some(ray)], Vec2::ZERO);
    aim.hands[2].cycle.recovery = 50.;
    aim.equip([Some(ray), None, Some(ray)], Vec2::ZERO);
    assert_eq!(aim.hands[0].cycle.recovery, 50.);
    assert!(aim.hands[2].id.is_none());
}

#[test]
#[ignore = "requires compiled inventory, pulse and action data"]
fn ranged_and_spell_variants_have_usable_origins_and_ammo() {
    let game = crate::content::test_game();
    let (catalog, data) = crate::content::inventory_tables();
    let art: PulseData = game.decode("pulse").unwrap();
    assert!(!data.ranged.is_empty() && !data.spells.is_empty());
    for (_, def) in catalog
        .entries()
        .filter(|(_, d)| d.role.kind() == GoodKind::Weapon)
    {
        let name = def.name.as_ref();
        if def.role == crate::catalog::Role::Spell {
            assert!(data.spells.contains_key(name), "{name}");
            assert!(!data.ranged.contains_key(name));
            continue;
        }
        let entry = data.entry(def);
        if entry.ammo.is_empty() && !matches!(entry.skill, 6 | 7) {
            continue;
        }
        if def.role != crate::catalog::Role::Equipment
            || data.toss.contains_key(name)
            || data.swings.contains_key(name)
        {
            continue;
        }
        let (spec, emitter) = data.ranged_emitter(def).expect(name);
        assert!(art.emit(emitter).is_some(), "{name} ({emitter})");
        if spec.cast.is_empty() {
            assert!(
                catalog.find(GoodKind::Item, &entry.ammo, 0).is_some(),
                "{name}"
            );
        } else {
            assert_eq!(emitter, spec.cast, "{name}");
            assert_eq!(art.emit(emitter), Some(Vec2::ZERO));
            assert!(spec.mana > 0. || spec.magic > 0.);
            if spec.warmup > 0 {
                let clip = art.visuals[emitter].flash.expect(name);
                assert!(clip.count > 0 && clip.first + clip.count <= art.frames.len());
            }
        }
        assert_eq!(data.sats_for(def).is_some(), !def.alicorn_only, "{name}");
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "uses compiled weapons"]
fn parked_grenade_crosses_a_ceiling_and_falls_back_without_a_second_launch() {
    let (mut world, _, _) = firing_world();
    let mut data = world.resource_mut::<crate::pip_data::PipData>();
    let spec = &mut data.ranged.get_mut("mlau").unwrap()[0];
    spec.gravity = TILE * 0.25;
    spec.acceleration = 0.;
    let mut flights = Flights::default();
    flights.companion(
        (PlayerId::HOST, Entity::PLACEHOLDER),
        &spec.cast,
        spec,
        vec2(3.5, 4.75),
        0.,
    );
    let mut parked = Vec::new();
    flights.park(&mut parked);
    let mut shot = parked.pop().unwrap();
    shot.path.dir = Vec2::Y;
    shot.path.span = 1.;
    let mut room = crate::creature::tests::arena();
    room.tiles.fill(default());
    let mut crossings = Vec::new();
    for _ in 0..12 {
        let mut arc = Segment::new(&mut shot, 1.);
        assert!(matches!(
            shot.step(&room, &mut arc, |_, _, _| None),
            ShotStep::Flying
        ));
        if let Some((edge, dir)) = shot.pending_edge() {
            crossings.push(dir);
            let y = if dir.y > 0 { 0.04 } else { 4.96 };
            shot.arrive(vec2(edge.x, y));
            if dir.y < 0 {
                break;
            }
        }
    }
    assert_eq!(crossings, [IVec2::Y, IVec2::NEG_Y]);
    assert!(shot.path.dir.y < 0.);
    assert!(!shot.effects.credits_player());
    assert!(shot.detonate_here().is_some());
}
