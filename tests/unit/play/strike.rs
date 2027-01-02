use super::*;

#[test]
#[ignore = "requires compiled expedition, inventory and pulse data"]
fn rainbow_trial_has_six_distinct_usable_elemental_contacts() {
    use crate::{catalog::Detail, pulse::PulseData};
    use std::collections::BTreeSet;

    let game = crate::content::test_game();
    let room = &LIBRARIES["random_stable"]
        .templates
        .iter()
        .find(|t| t.name == "buttons4")
        .unwrap()
        .room;
    let (catalog, pip) = crate::content::inventory_tables();
    let pulses: PulseData = game.decode("pulse").unwrap();
    let mut kinds = BTreeSet::new();
    for &index in &room.trial.as_ref().unwrap().goals {
        let button = &room.objects[index];
        let switch = button.impact.unwrap();
        assert!(!button.interactive && !switch.accepts(button, 0));
        assert!(kinds.insert(switch.damage_type.unwrap()));
        assert!(catalog.entries().any(|(_, def)| {
            let Detail::Image { symbol, .. } = &def.detail else {
                return false;
            };
            def.role.kind() == GoodKind::Weapon
                && pip.ranged.get(def.name.as_ref()).is_some_and(|profiles| {
                    profiles
                        .get(usize::from(def.variant))
                        .or_else(|| profiles.first())
                        .is_some_and(|profile| switch.accepts(button, profile.kind))
                })
                && pulses.emit(symbol).is_some()
        }));
    }
    assert_eq!(kinds, BTreeSet::from([3, 5, 6, 9, 10, 11]));
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled factory labyrinth"]
fn rear_kick_selects_wood_above_indestructible_steel() {
    let room = &LIBRARIES["random_plant"]
        .templates
        .iter()
        .find(|t| t.name == "labirint")
        .unwrap()
        .room;
    let mut world = World::new();
    let mut state = bevy::ecs::system::SystemState::<(Contacts, toss::Bodies)>::new(&mut world);
    let actor = Player::new(vec2(9., 18.025));
    let strike = Strike {
        stroke: crate::motor::HoofStroke::Rear,
        facing: 1,
        elapsed: 0.,
    };
    let (props, bodies) = state.get(&world).unwrap();
    let hit = contact(&actor, strike, room, &props, &bodies, std::iter::empty())
        .first()
        .copied();
    assert!(
        matches!(hit, Some(Impact::Wall(cell, point)) if cell == ivec2(7, 19) && point.x == 8.)
    );
    assert_eq!(room.tile(7, 18).hp, 0.);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled creature prototypes"]
fn low_front_strike_samples_contact_again_after_windup() {
    let encounters = &LIBRARIES["random_plant"].encounters;
    let mut room = crate::creature::tests::arena();
    let mut small = encounters["molerat"].clone();
    small.size = [0.45, 0.35];
    small.enabled = true;
    room.objects.push(small);
    let mut world = World::new();
    let target = world
        .spawn((Prop(0), Position(vec2(2.35, 1.175)), Health(10.)))
        .id();
    let mut state = bevy::ecs::system::SystemState::<(Contacts, toss::Bodies)>::new(&mut world);
    let mut actor = Player::new(vec2(2., 1.));
    actor.strike = Some(Strike {
        stroke: crate::motor::HoofStroke::Front,
        facing: 1,
        elapsed: 0.,
    });
    let (props, bodies) = state.get(&world).unwrap();
    aim_front(&mut actor, &room, &props);
    let swing = actor.strike.unwrap();
    assert!(swing.low());
    assert!(
        matches!(contact(&actor,swing,&room,&props,&bodies,std::iter::empty()).first().copied(), Some(Impact::Creature{entity,..}) if entity == target)
    );
    world.get_mut::<Position>(target).unwrap().0.x = 6.;
    let (props, bodies) = state.get(&world).unwrap();
    assert!(contact(&actor, swing, &room, &props, &bodies, std::iter::empty()).is_empty());

    let data = &crate::content::CREATURES;
    let (body, pos) = fallen_target(data, vec2(2.35, 1.));
    let stacked = [1, 2].map(|index| {
        room.objects.push(room.objects[0].clone());
        world
            .spawn((Prop(index), Position(pos.0), Health(0.), body))
            .id()
    });
    let bounds = body.shot_bounds(pos.0);
    let mut button = room.objects[0].clone();
    button.kind = Kind::Button;
    button.actor = None;
    button.size = bounds.size().to_array();
    room.objects.push(button);
    let switch = world
        .spawn((
            Prop(3),
            Position(bounds.center()),
            ImpactSwitch {
                damage_type: Some(2),
            },
        ))
        .id();
    let (props, bodies) = state.get(&world).unwrap();
    aim_front(&mut actor, &room, &props);
    let hits = contact(
        &actor,
        actor.strike.unwrap(),
        &room,
        &props,
        &bodies,
        std::iter::empty(),
    );
    assert_eq!(hits.len(), 3);
    assert!(hits.iter().any(|hit| matches!(hit, Impact::Switch(3, _))));
    world.despawn(switch);
    for id in stacked {
        assert!(
            hits.iter()
                .any(|h| matches!(h, Impact::Creature {entity,..} if *entity == id))
        );
        world.despawn(id);
    }
    room.objects.truncate(1);

    // The second target first spans both attack heights, then moves up.
    world.get_mut::<Position>(target).unwrap().0.x = 2.35;
    let mut tall = room.objects[0].clone();
    tall.size = [0.7, 1.];
    room.objects.push(tall);
    let upper = world
        .spawn((Prop(1), Position(vec2(2.7, 1.5)), Health(10.)))
        .id();
    let (props, _) = state.get(&world).unwrap();
    aim_front(&mut actor, &room, &props);
    assert!(actor.strike.unwrap().low());
    world.get_mut::<Position>(upper).unwrap().0.y = 2.1;
    let (props, bodies) = state.get(&world).unwrap();
    aim_front(&mut actor, &room, &props);
    let swing = actor.strike.unwrap();
    assert!(!swing.low());
    assert!(
        matches!(contact(&actor,swing,&room,&props,&bodies,std::iter::empty()).first().copied(),Some(Impact::Creature{entity,..}) if entity == upper)
    );
}

#[test]
#[ignore = "requires compiled door and creature prototypes"]
fn a_closed_grate_stops_movement_but_leaves_the_target_exposed() {
    let factory = &LIBRARIES["random_plant"];
    let mut room = crate::creature::tests::arena();
    let mut gate = factory
        .templates
        .iter()
        .flat_map(|t| &t.room.objects)
        .find(|o| o.id == "grate")
        .unwrap()
        .clone();
    gate.center = [3.5, 2.5];
    gate.size = [1., 3.];
    room.objects.push(gate);
    let mut rat = factory.encounters["molerat"].clone();
    rat.size = [0.5, 0.5];
    room.objects.push(rat);
    let mut world = World::new();
    let point = vec2(4.25, 1.75);
    let target = world.spawn((Prop(1), Position(point), Health(1.))).id();
    let mut state = bevy::ecs::system::SystemState::<(Contacts, toss::Bodies)>::new(&mut world);
    let (props, bodies) = state.get(&world).unwrap();
    let actor = Player::new(vec2(2.375, 1.));
    let strike = Strike {
        stroke: crate::motor::HoofStroke::Rear,
        facing: -1,
        elapsed: 0.,
    };
    let eye = vec2(actor.feet.x, point.y);
    let rail = vec2(3.5, point.y);
    room.set_door(0, false);
    assert!(!room.clear_for(rail, Vec2::splat(0.5)));
    assert!(room.line_open(eye, point) && room.line_open(point, eye));
    let kick = |room: &Room| {
        contact(&actor, strike, room, &props, &bodies, std::iter::empty())
            .first()
            .copied()
    };
    assert!(matches!(kick(&room), Some(Impact::Creature { entity, .. }) if entity == target));

    room.objects[0].permeable = false;
    room.set_door(0, false);
    assert!(!room.line_open(eye, point));
    assert!(matches!(kick(&room), Some(Impact::Wall(..))));
}

#[test]
#[ignore = "requires the compiled slime and player definitions"]
fn simultaneous_kickers_each_receive_one_counter() {
    use crate::creature::Senses;
    let (mut world, mut step, target, center) = mortal_target();
    let mut room = world.resource_mut::<Room>();
    room.tiles.fill(default());
    room.objects[0] = LIBRARIES["random_stable"].encounters["slime"].clone();
    world.entity_mut(target).insert(Health(1000.));
    let host = world
        .query_filtered::<Entity, With<Player>>()
        .single(&world)
        .unwrap();
    let guest = spawn_guest(&mut world, center);
    for (entity, facing) in [(host, 1), (guest, -1)] {
        world.get_mut::<Player>(entity).unwrap().feet =
            center - vec2(f32::from(facing), 10. / TILE);
        world.write_message(Kick(
            entity,
            Strike {
                stroke: crate::motor::HoofStroke::Low,
                facing,
                elapsed: 0.,
            },
        ));
    }
    resolve_hits(&mut world, &mut step);
    for player in [host, guest] {
        let mut senses = world.get_mut::<Senses>(player).unwrap();
        assert!(senses.take_counter(target));
        assert!(!senses.take_counter(target));
    }
}

#[test]
#[ignore = "requires compiled creature definitions"]
fn thrown_box_reports_the_killing_hit_but_not_a_push_or_a_corpse() {
    use crate::creature::BOX_DAMAGE_SPEED2;
    use bevy::ecs::system::RunSystemOnce;

    let (mut world, _, target, center) = mortal_target();
    world.resource_mut::<Room>().objects[0] =
        LIBRARIES["random_mbase"].encounters["zebra2"].clone();
    #[derive(Resource, Default)]
    struct Reports(usize);
    world.init_resource::<Reports>();
    world.add_observer(|hit: On<Provocation>, mut reports: ResMut<Reports>| {
        assert_eq!(hit.who, Offender::Player(PlayerId::HOST));
        reports.0 += 1;
    });
    let fast = BOX_DAMAGE_SPEED2 + 1000.;
    for (speed2, witnessed) in [(BOX_DAMAGE_SPEED2, false), (fast, true), (fast, false)] {
        world
            .run_system_once(
                move |mut commands: Commands,
                      room: Res<Room>,
                      data: Res<CreatureData>,
                      pip: Res<crate::pip_data::PipData>,
                      catalog: Res<Catalog>,
                      mut bodies: ImpactBodies| {
                    let species = &data.entries[&room.objects[0].id];
                    bodies
                        .get_mut(target)
                        .unwrap()
                        .at(center, &room, species, (&pip, &catalog))
                        .hit_box(
                            &mut commands,
                            0.,
                            (1., speed2, Some(PlayerId::HOST)),
                            &mut vec2(speed2.sqrt(), 0.),
                        );
                },
            )
            .unwrap();
        let reports = std::mem::take(&mut world.resource_mut::<Reports>().0);
        assert_eq!(reports, usize::from(witnessed));
        let grenades = world.query::<&toss::Toss>().iter(&world).count();
        assert_eq!(grenades, usize::from(speed2 == fast));
    }
    assert!(!world.get::<Health>(target).unwrap().alive());
}

#[test]
#[ignore = "requires the compiled armor and creature definitions"]
fn a_piercing_enemy_round_spends_the_rangers_armor_only_once() {
    use crate::creature::{Penetration, ResidentRound};
    let (mut world, mut step, target, point) = mortal_target();
    {
        let mut room = world.resource_mut::<Room>();
        let obj = &mut room.objects[0];
        obj.id = "ranger1".into();
        obj.hp = 200.;
        obj.actor.as_mut().unwrap().spawn_hp = Some(obj.hp);
    }
    let room = world.resource::<Room>();
    let actors = world.resource::<CreatureData>();
    let (mut brain, resistance) = actors.resident(
        room,
        &room.objects[0],
        &mut Position(point),
        Health(200.),
        false,
    );
    let armor = brain.armor_health().unwrap().0;
    let mut round = ResidentRound {
        wound: None,
        damage: 40.,
        kind: 5,
        direction: Vec2::X,
        knock: 0.,
        effects: HitEffects::plain().rival(),
    };
    let pen = Penetration {
        power: 40.,
        pierce: 1.,
        stats: &Vitals::new(default()),
        data: world.resource(),
        catalog: world.resource(),
        actors,
    };
    let left = pen.through(room, (0, 200.), Some(&mut brain), None, &mut round);
    let wound = round.wound.unwrap();
    assert_eq!(left, 40. - wound.defense.armor);
    let after = brain.armor_health().unwrap();
    assert!(after.0 < armor && left > 0.);
    world
        .entity_mut(target)
        .insert((Health(200.), brain, resistance));
    round.deliver(&mut world.commands(), target, point);
    resolve_hits(&mut world, &mut step);
    assert_eq!(
        world.get::<Brain>(target).unwrap().armor_health(),
        Some(after)
    );
    assert_eq!(world.get::<Health>(target).unwrap().0, 200. - wound.amount);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled actor and material definitions"]
fn hoof_contacts_spark_once_even_on_indestructible_walls_and_during_sound_cooldown() {
    use crate::{motor::HoofStroke, pulse::PulseFx, room::Tile};
    let (mut world, mut schedule, _, _) = mortal_target();
    let (entity, mut actor) = world
        .query::<(Entity, &mut Player)>()
        .single_mut(&mut world)
        .unwrap();
    actor.feet = vec2(2., 2.);
    world.resource_mut::<Room>().tiles.fill(default());
    for (stroke, facing, mat, power) in [
        (HoofStroke::Rear, -1, 1, 50.),
        (HoofStroke::Front, 1, 2, 25.),
        (HoofStroke::Low, 1, 5, 25.),
        (HoofStroke::Rear, -1, 7, 50.),
        (HoofStroke::Front, 1, 3, 0.),
        (HoofStroke::Rear, -1, 4, 0.),
    ] {
        let mut room = world.resource_mut::<Room>();
        let cell = (2 * room.columns + 3) as usize;
        room.tiles[cell] = Tile {
            solid: true,
            mat,
            ..default()
        };
        world.write_message(Kick(
            entity,
            Strike {
                stroke,
                facing,
                elapsed: 0.,
            },
        ));
        schedule.run(&mut world);
        let events = world
            .resource_mut::<Messages<PulseFx>>()
            .drain()
            .collect::<Vec<_>>();
        if power == 0. {
            assert!(events.is_empty());
        } else {
            assert!(
                matches!(&events[..], [PulseFx::Impact { art: crate::pulse::ImpactArt::Emitter(None), material, at, direction, power: hit, .. }]
                if *material == mat && at.x == 3. && direction.x > 0. && *hit == power),
                "{events:?}"
            );
        }
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled boss challenge"]
fn collapse_hits_show_damage_without_committing_another_kill() {
    let obj = &challenge_actor("bossultra");
    let (mut world, mut step, entity, point) = mortal_target();
    world.resource_mut::<Room>().objects[0] = obj.clone();
    let hp = Health(obj.hp);
    let (mut brain, resistance) = world.resource::<CreatureData>().resident(
        world.resource::<Room>(),
        obj,
        &mut Position(point),
        hp,
        false,
    );
    assert!(brain.defer_collapse(&mut world.commands(), hp, obj.hp, point));
    world.entity_mut(entity).insert((brain, resistance, hp));
    for _ in 0..2 {
        support_hit(&mut world.commands(), entity, point, 200., 1);
        resolve_hits(&mut world, &mut step);
    }
    let numbers = world.resource::<Messages<CombatNumber>>();
    assert_eq!(numbers.len(), 2);
    assert!(
        numbers
            .iter_current_update_messages()
            .all(|n| n.amount > 0.)
    );
    assert!(world.get::<Brain>(entity).unwrap().collapsing());
    assert_eq!(world.get::<Health>(entity).unwrap().0, hp.0);
    assert!(world.resource::<Messages<Experience>>().is_empty());
    assert!(world.resource::<Messages<Trigger>>().is_empty());
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled weapons and creature tables"]
fn training_target_takes_companion_hits_status_and_off_center_impulse_without_dying() {
    let (mut world, mut step, entity, pos) = mortal_target();
    let mut room = world.resource_mut::<Room>();
    let obj = &mut room.objects[0];
    obj.kind = Kind::Training;
    obj.id = "training".into();
    obj.actor = None;
    obj.hp = 500.;
    obj.threshold = 0.;
    obj.size = [60. / TILE, 75. / TILE];
    obj.mass = 2.4;
    world.entity_mut(entity).remove::<Brain>().insert((
        Health(500.),
        Ailments::default(),
        Falling::default(),
        LinearVelocity::default(),
        AngularVelocity::default(),
        Rotation::IDENTITY,
        ComputedCenterOfMass::ZERO,
        ComputedAngularInertia::new(1.),
    ));
    support_hit(&mut world.commands(), entity, pos, 20., 1);
    resolve_hits(&mut world, &mut step);
    assert!(world.get::<Health>(entity).unwrap().0 < 500.);
    let mut effects = HitEffects::plain();
    effects.inflict(Some(Affliction::Burning), 1., 5.);
    support_impact(
        &mut world.commands(),
        entity,
        pos + Vec2::Y * 0.5,
        Vec2::X,
        (1000., 3),
        2.,
        effects,
    );
    resolve_hits(&mut world, &mut step);
    assert_eq!(world.get::<Health>(entity).unwrap().0, 500.);
    assert!(world.get::<AngularVelocity>(entity).unwrap().0 < 0.);
    assert!(
        world
            .resource_mut::<Messages<CombatNumber>>()
            .drain()
            .any(|n| { matches!(n.kind, NumberKind::Status(e, "eff/burning") if e == entity) })
    );
    assert!(world.resource::<Messages<Experience>>().is_empty());
    use crate::creature::view::Metal;
    {
        let mut room = world.resource_mut::<Room>();
        let steel = &mut room.objects[0];
        steel.threshold = 20.;
        steel.mat = 1;
    }
    world.resource_mut::<Messages<Metal>>().clear();
    for (source, kind) in [
        (Periodic::Affliction(Some(PlayerId::HOST)), 13),
        (Periodic::Environment, 10),
        (Periodic::PlayerCloud, 10),
    ] {
        source.damage(&mut world.commands(), entity, pos, 50., kind);
        resolve_hits(&mut world, &mut step);
    }
    assert!(world.resource::<Messages<Metal>>().is_empty());
    support_hit(&mut world.commands(), entity, pos, 50., 1);
    resolve_hits(&mut world, &mut step);
    // A direct hit does not destroy a mechanism. The projectile owns sparks.
    assert!(world.resource::<Messages<Metal>>().is_empty());
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled weapons and creature tables"]
fn penetrating_round_resolves_armor_before_reaching_the_second_target() {
    let (mut world, mut step, first, pos) = mortal_target();
    // Keep the close-range accuracy roll out of the penetration check.
    world
        .resource_mut::<crate::pip_data::PipData>()
        .ranged
        .get_mut("anti")
        .unwrap()[0]
        .precision = 0.;
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs_f64(1. / 128.));
    {
        let mut room = world.resource_mut::<Room>();
        room.tiles.fill(default());
        let obj = &mut room.objects[0];
        obj.kind = Kind::Training;
        obj.actor = None;
        obj.id.clear();
        obj.enabled = true;
        obj.mat = 1;
        obj.size = [0.6, 1.];
        obj.hp = 100.;
        obj.threshold = 0.;
        let other = obj.clone();
        room.objects.push(other);
    }
    let second = world
        .spawn((Prop(1), Position(pos + Vec2::X), Health(100.)))
        .id();
    for (armor, offset) in [(55., 1.), (55., 0.), (0., 0.), (0., 1.)] {
        world.get_mut::<Position>(second).unwrap().0 = pos + Vec2::X * offset;
        world.resource_mut::<Room>().objects[0].threshold = armor;
        let mut flights = ranged::Flights::default();
        let spec = &world.resource::<crate::pip_data::PipData>().ranged["anti"][0];
        flights.companion(
            (PlayerId::HOST, Entity::PLACEHOLDER),
            "anti",
            spec,
            pos - Vec2::X * 0.5,
            0.,
        );
        world.insert_resource(flights);
        step.run(&mut world);
        let hits = world
            .resource_mut::<Messages<CombatNumber>>()
            .drain()
            .filter_map(|n| match n.kind {
                NumberKind::Creature { target, .. } => Some(target),
                _ => None,
            })
            .collect::<Vec<_>>();
        if armor > 0. {
            assert_eq!(hits, [first]);
        } else {
            assert_eq!(hits, [first, second]);
        }
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled creatures and character rules"]
fn a_wild_phoenix_flees_from_a_small_hit_without_triggering_its_perch_or_rewarding_a_kill() {
    let (mut world, mut hit, perch, _) = mortal_target();
    let room = world.resource::<Room>().clone();
    // The active world and a newly loaded save may disagree about this perch.
    let mut loaded = Journey::default();
    loaded
        .campaign
        .write()
        .triggers
        .insert(format!("perch/{}/0", room.name));
    summon::wild::place(
        &mut world.commands(),
        &room,
        &loaded,
        0,
        perch,
        room.objects[0].center.into(),
    );
    world.flush();
    assert!(
        world
            .query::<&summon::wild::Wild>()
            .iter(&world)
            .next()
            .is_none()
    );
    loaded.campaign.write().triggers.clear();
    summon::wild::place(
        &mut world.commands(),
        &room,
        &loaded,
        0,
        perch,
        room.objects[0].center.into(),
    );
    world.flush();
    let (entity, bird) = world
        .query::<(Entity, &summon::wild::Wild)>()
        .single(&world)
        .unwrap();
    let center = bird.bounds().center();
    // Poison is ignored by charges. Even a fractional dose affects the bird.
    for (damage, alive) in [(0., true), (0.01, false)] {
        support_hit(&mut world.commands(), entity, center, damage, 7);
        resolve_hits(&mut world, &mut hit);
        assert_eq!(world.get::<Health>(entity).unwrap().alive(), alive);
    }
    assert!(world.get::<Health>(perch).unwrap().alive());
    assert!(world.resource::<Messages<Experience>>().is_empty());
    assert!(world.resource::<Messages<Trigger>>().is_empty());
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled mine, throw and character definitions"]
fn a_shot_detonates_a_mine_once_only_after_its_health_runs_out() {
    let (mut world, mut hit, target, pos) = mortal_target();
    let region: crate::room::Region = crate::content::test_game().decode("region").unwrap();
    let mine = region
        .encounters
        .values()
        .find(|o| o.kind == Kind::Mine)
        .unwrap()
        .clone();
    assert!(mine.hp > 1. && mine.combat_target());
    let pip = world.resource::<crate::pip_data::PipData>();
    assert_eq!(pip.targets[&mine.label].dexterity, 5.);
    let catalog = world.resource::<Catalog>();
    let bat = catalog.find(GoodKind::Weapon, "bat", 0).unwrap();
    let durability = pip.entry(catalog.get(bat)).max_hp as f32;
    let mut bag = Inventory::default();
    bag.take(catalog, bat, default()).unwrap();
    let player = world
        .query_filtered::<Entity, With<Player>>()
        .single(&world)
        .unwrap();
    world.entity_mut(player).insert(bag);
    let effects = HitEffects {
        weapon: Some(PlayerWeapon::Melee),
        source_gear: Some(bat),
        ..HitEffects::plain()
    };
    let hp = mine.hp;
    world.resource_mut::<Room>().objects[0] = mine;
    world
        .entity_mut(target)
        .remove::<Brain>()
        .insert((Health(hp), hazards::Clock::default()));
    world.init_resource::<StoryState>();
    world.init_resource::<Messages<burst::Burst>>();
    let mut sensor = Schedule::default();
    sensor.add_systems(hazards::animate);
    for (damage, expected, wear) in [(1., 0, 1.), (hp * 2., 1, 16.)] {
        world.write_message(Blow {
            target: Impact::creature(target, pos, Vec2::X),
            damage,
            force: 0.,
            impulse: Vec2::ZERO,
            kind: 1,
            audible: false,
            effects,
        });
        hit.run(&mut world);
        sensor.run(&mut world);
        sensor.run(&mut world);
        assert_eq!(world.resource::<Messages<burst::Burst>>().len(), expected);
        let left = world
            .get::<Inventory>(player)
            .unwrap()
            .durability(bat)
            .unwrap();
        assert_eq!((left * durability).round(), durability - wear);
    }
    assert!(world.get::<Health>(target).is_none());
    assert!(world.resource::<Room>().objects[0].broken);
    assert!(world.resource::<Messages<Experience>>().is_empty());
}

#[test]
#[ignore = "requires compiled player and encounter definitions"]
fn breaking_a_snare_releases_another_players_grip() {
    let (mut world, mut step, trap, pos) = mortal_target();
    let region: crate::room::Region = crate::content::test_game().decode("region").unwrap();
    world.resource_mut::<Room>().objects[0] = region.encounters["mtrap"].clone();
    world.entity_mut(trap).remove::<Brain>();
    let guest = spawn_guest(&mut world, pos);
    world.get_mut::<Focus>(guest).unwrap().carried = Some(trap);
    support_hit(&mut world.commands(), trap, pos, 1000., 2);
    resolve_hits(&mut world, &mut step);
    assert!(world.get_entity(trap).is_err());
    assert!(world.get::<Focus>(guest).unwrap().carried.is_none());
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled creatures and character rules"]
fn environment_and_afflictions_both_award_enemy_xp_without_the_owner_present() {
    let (mut world, mut step, target, pos) = mortal_target();
    *world
        .query::<&mut PlayerId>()
        .single_mut(&mut world)
        .unwrap() = PlayerId(1);
    let obj = world.resource::<Room>().objects[0].clone();
    let xp = obj.defeat_xp();
    let other = spawn_target(&mut world, obj, pos, 1.);
    Periodic::Environment.damage(&mut world.commands(), target, pos, 2., 100);
    let absent = PlayerId(2);
    Periodic::Affliction(Some(absent)).damage(&mut world.commands(), other, pos, 2., 13);
    resolve_hits(&mut world, &mut step);
    let rewards = world.resource::<Messages<Experience>>();
    assert_eq!(rewards.len(), 2);
    assert!(
        rewards
            .iter_current_update_messages()
            .all(|r| r.amount == xp)
    );
    // Shared XP does not transfer the absent shooter's scripted reward to a bystander.
    assert!(
        world
            .resource::<Messages<Trigger>>()
            .iter_current_update_messages()
            .any(|trigger| matches!(trigger, Trigger::Destroy(1, owner) if *owner == absent))
    );
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled creatures and character rules"]
fn slime_contact_sizzles_once_and_only_provokes_on_health_loss() {
    let (mut world, mut step, target, pos) = mortal_target();
    let mut slime = world.resource::<Room>().objects[0].clone();
    slime.id = "slime".into();
    world.resource_mut::<Room>().objects.push(slime);
    world.spawn((Prop(1), Position(pos), Health(50.)));
    let source = world.resource::<Room>().objects[1].offender(1);
    let damage = world.resource::<CreatureData>().entries["slime"]
        .stats
        .damage;
    for skin in [0., 100.] {
        world
            .resource_mut::<CreatureData>()
            .entries
            .get_mut("molerat")
            .unwrap()
            .stats
            .skin = skin;
        world
            .entity_mut(target)
            .insert((Health(50.), Brain::default()));
        world.resource_mut::<Messages<SpatialCue>>().clear();
        let mut effects = HitEffects::plain().slime_contact(source);
        effects.inflict(Some(Affliction::Chemburn), 1., damage / 5.);
        for _ in 0..2 {
            support_impact(
                &mut world.commands(),
                target,
                pos,
                Vec2::X,
                (damage, 10),
                0.,
                effects,
            );
        }
        resolve_hits(&mut world, &mut step);
        let sounds = world.resource::<Messages<SpatialCue>>();
        assert_eq!(sounds.len(), 1);
        let SpatialCue(Cue(sample, _), _) = sounds.iter_current_update_messages().next().unwrap();
        assert_eq!(sample, "acid");
        let brain = world.get::<Brain>(target).unwrap();
        assert_eq!(
            brain.hostility.hostile_to(Offender::Resident(1, 0)),
            skin == 0.
        );
        assert!(brain.rival.is_none() && !brain.tracks_player());
        let after_contact = world.get::<Health>(target).unwrap().0;
        assert_eq!(after_contact, 50. - (damage - skin).max(0.));
        tick_wounds(&mut world, &mut step);
        assert!(world.get::<Health>(target).unwrap().0 < after_contact);
        let brain = world.get::<Brain>(target).unwrap();
        assert!(brain.hostility.hostile_to(Offender::Resident(1, 0)));
        assert!(!brain.hostility.player(PlayerId::HOST) && brain.rival.is_none());
        assert_eq!(world.resource::<Messages<SpatialCue>>().len(), 1);
    }
}

#[cfg(feature = "client")]
fn tick_wounds(world: &mut World, step: &mut Schedule) {
    use crate::pip_data::PipData;
    use bevy::ecs::system::RunSystemOnce;

    world.init_resource::<Messages<crate::creature::view::StatusParticle>>();
    world
        .run_system_once(
            |mut commands: Commands,
             data: Res<PipData>,
             mut targets: Query<(Entity, &Position, &mut Brain)>| {
                for (entity, pos, mut brain) in &mut targets {
                    brain
                        .ailments
                        .tick(&mut commands, entity, pos.0, (pos.0, 1.), false, &data);
                }
            },
        )
        .unwrap();
    step.run(world);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled creatures and character rules"]
fn rival_hits_and_their_delayed_wounds_award_enemy_xp_once() {
    let (mut world, mut step, direct, pos) = mortal_target();
    let obj = world.resource::<Room>().objects[0].clone();
    {
        let mut creatures = world.resource_mut::<CreatureData>();
        let stats = &mut creatures.entries.get_mut(&obj.id).unwrap().stats;
        stats.fire = 1.;
    }
    let rival = HitEffects::plain().rival();
    support_impact(
        &mut world.commands(),
        direct,
        pos,
        Vec2::X,
        (2., 100),
        0.,
        rival,
    );
    let wounded = spawn_target(&mut world, obj.clone(), pos, 2.);
    let mut effects = rival;
    effects.inflict(Some(Affliction::Burning), 1., 4.);
    support_impact(
        &mut world.commands(),
        wounded,
        pos,
        Vec2::X,
        (1., 100),
        0.,
        effects,
    );
    resolve_hits(&mut world, &mut step);
    assert!(world.get::<Brain>(direct).unwrap().killed_by_rival);
    assert!(world.get::<Health>(wounded).unwrap().alive());
    assert_eq!(world.resource::<Messages<Experience>>().len(), 1);
    tick_wounds(&mut world, &mut step);
    assert!(world.get::<Brain>(wounded).unwrap().killed_by_rival);
    let rewards = world.resource::<Messages<Experience>>();
    assert_eq!(rewards.len(), 2);
    assert!(
        rewards
            .iter_current_update_messages()
            .all(|r| r.amount == obj.defeat_xp())
    );
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled creatures and character rules"]
fn corpse_followup_hits_use_the_seated_body_and_never_pay_twice() {
    use crate::creature::Burst;
    let (mut world, mut step, target, pos) = mortal_target();
    let obj = &world.resource::<Room>().objects[0];
    let low = LowProfile(obj.size[1] * 0.5);
    world.entity_mut(target).insert(low);
    let body = kill_target(&mut world, &mut step, target, pos);
    let obj = &world.resource::<Room>().objects[0];
    assert_eq!(
        obj.impact_bounds(
            (
                world.get::<Position>(target).unwrap(),
                world.get::<LowProfile>(target)
            ),
            world.get::<Health>(target),
            Some(&body)
        )
        .map(|(_, size)| size),
        Some(body.size)
    );
    // A repeated hit in one tick must not convert an already removed body.
    for _ in 0..2 {
        support_hit(&mut world.commands(), target, pos, 1000., 2);
    }
    resolve_hits(&mut world, &mut step);
    assert!(world.get::<Remains>(target).is_none());
    assert_eq!(world.resource::<Messages<Experience>>().len(), 1);
    assert_eq!(world.resource::<Messages<Trigger>>().len(), 1);
    assert_eq!(world.resource::<Messages<CombatNumber>>().len(), 1);
    assert_eq!(world.resource::<Messages<Burst>>().len(), 2);
}

#[cfg(feature = "client")]
fn last_burst(world: &World) -> &crate::creature::Burst {
    world
        .resource::<Messages<crate::creature::Burst>>()
        .iter_current_update_messages()
        .last()
        .unwrap()
}

#[cfg(feature = "client")]
#[test]
#[ignore = "compiled creature and fire effects"]
fn corpse_bleeds_from_both_inherited_and_new_wounds() {
    let (mut world, mut step, entity, at) = mortal_target();
    world
        .get_mut::<Brain>(entity)
        .unwrap()
        .ailments
        .bleed(4., Some(PlayerId::HOST));
    kill_target(&mut world, &mut step, entity, at);
    tick_wounds(&mut world, &mut step);
    let last = last_burst(&world);
    assert_eq!(last.wound.kind, 13);
    assert!(last.wound.amount > 0.);
    world.get_mut::<Brain>(entity).unwrap().ailments = Default::default();
    let mut effects = HitEffects::plain();
    effects.bleed = 4.;
    support_impact(
        &mut world.commands(),
        entity,
        at,
        Vec2::X,
        (4., 2),
        0.,
        effects,
    );
    resolve_hits(&mut world, &mut step);
    tick_wounds(&mut world, &mut step);
    assert_eq!(last_burst(&world).wound.kind, 13);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "compiled creature and fire effects"]
fn corpse_fire_ticks_reach_burn_without_another_reward() {
    let (mut world, mut step, entity, at) = mortal_target();
    kill_target(&mut world, &mut step, entity, at);
    let mut fire = HitEffects::plain();
    fire.incendiary = Some(5.);
    support_impact(
        &mut world.commands(),
        entity,
        at,
        Vec2::ZERO,
        (8., 3),
        0.,
        fire,
    );
    resolve_hits(&mut world, &mut step);
    assert!(world.get::<Brain>(entity).unwrap().ailments.burning());
    Periodic::Affliction(Some(PlayerId::HOST)).damage(&mut world.commands(), entity, at, 10000., 3);
    resolve_hits(&mut world, &mut step);
    assert!(world.get::<Remains>(entity).is_none());
    assert_eq!(last_burst(&world).death, Some(Death::Burn));
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled Canterlot creatures"]
fn recoverable_body_defers_xp_and_script_until_final_conversion() {
    let (mut world, mut step, target, pos) = mortal_target();
    world.resource_mut::<Room>().objects[0].id = "zombie9".into();
    spawn_guest(&mut world, pos);
    HitEffects {
        owner: PlayerId(1),
        ..HitEffects::plain()
    }
    .silent_damage(&mut world.commands(), target, pos, 2., 100);
    resolve_hits(&mut world, &mut step);
    assert!(world.get::<Remains>(target).is_some());
    assert!(world.resource::<Messages<Experience>>().is_empty());
    assert!(world.resource::<Messages<Trigger>>().is_empty());
    for _ in 0..2 {
        support_hit(&mut world.commands(), target, pos, 1000., 100);
    }
    resolve_hits(&mut world, &mut step);
    assert!(world.get::<Remains>(target).is_none());
    assert_eq!(world.resource::<Messages<Experience>>().len(), 1);
    let events = world.resource::<Messages<Trigger>>();
    assert_eq!(events.len(), 1);
    assert!(matches!(
        events.iter_current_update_messages().next(),
        Some(Trigger::Destroy(0, PlayerId(1)))
    ));

    // A trial wave keeps the physical death effect but skips revival.
    let mut wave = world.resource::<Room>().objects[0].clone();
    wave.actor.as_mut().unwrap().wave = Some(crate::room::WaveOrigin::Trial);
    let next = spawn_target(&mut world, wave, pos, 1.);
    support_hit(&mut world.commands(), next, pos, 2., 100);
    resolve_hits(&mut world, &mut step);
    assert!(world.get::<Remains>(next).is_none());
    let effects = world.resource::<Messages<crate::creature::Burst>>();
    assert_eq!(
        effects.iter_current_update_messages().last().unwrap().death,
        Some(Death::Physical)
    );
    assert_eq!(world.resource::<Messages<Experience>>().len(), 2);
    assert_eq!(world.resource::<Messages<Trigger>>().len(), 2);
}

#[test]
fn scenery_noise_follows_the_contact_and_not_the_loot_event() {
    assert_eq!(impact_gain(0.), 0.);
    assert!(impact_gain(1.) < impact_gain(15.) && impact_gain(15.) < impact_gain(200.));
    let wood = 3;
    let target = Impact::Container(Entity::PLACEHOLDER, Vec2::ZERO);
    assert!(matches!(
        scenery_contact(target, wood, 2, true),
        Some(("hit_wood", _, true))
    ));
    assert!(scenery_contact(target, wood, 3, false).is_none());
    assert!(scenery_contact(Impact::Wall(IVec2::ZERO, Vec2::ZERO), wood, 3, false).is_none());
    assert!(scenery_contact(target, 0, 2, true).is_none());
    assert!(matches!(
        scenery_contact(Impact::Surface(Vec2::ZERO, 11), 11, 2, true),
        Some((_, _, false))
    ));
}

#[test]
#[ignore = "requires the compiled encounter and creature tables"]
fn slime_poses_and_hit_response_follow_the_authored_variants() {
    use crate::creature::Clip;

    let units: CreatureData = crate::content::test_game().decode("creatures").unwrap();
    let actors = &LIBRARIES["random_stable"].encounters;
    for id in ["msp", "dron1", "robobrain"] {
        let material = hit_material(actors[id].mat, false);
        assert_eq!(impact_sound(material, 0), Some(("hit_metal", 0.4)), "{id}");
    }
    assert_eq!(hit_material(actors["rat"].mat, false), 10);
    for (id, blood) in [
        ("slime", "gblood"),
        ("cryoslime", "gblood"),
        ("pinkslime", "pblood"),
    ] {
        let body = &units.entries[id];
        let mat = actors[id].mat;
        let clip = &body.clips[&Clip::Stay];
        assert_eq!((clip.frames.len(), clip.repeat), (60, 0));
        assert_eq!(body.stats.blood, blood);
        assert!(body.stats.retaliates && !body.stats.corpse);
        assert_eq!(body.stats.knockback(1.), 0.);
        for kind in 0..=2 {
            assert_eq!(
                impact_sound(hit_material(mat, false), kind),
                Some(("hit_slime", 0.5))
            );
        }
        assert_eq!(hit_material(mat, true), 1);
    }
    assert!(units.effects.contains_key("buma"));
}

#[test]
fn player_weapon_criticals_preserve_owner_and_type_modifiers() {
    for (kind, expected) in [(0, 2.7), (2, 2.5), (6, 2.3)] {
        let mut critical = Critical {
            chance: 0.15,
            multiplier: 2.25,
        };
        critical.apply_player_weapon(kind, 2., 0.25);
        assert_eq!(critical.chance, 0.25);
        assert_eq!(critical.multiplier, expected);
    }
    assert_eq!(Critical::weapon(1., 0.25, 1.).multiplier, 2.25);
    assert_eq!(Critical::thrown(1., 1.).multiplier, 1.);
}

#[test]
#[ignore = "requires compiled projectiles and biomes"]
fn rival_stings_use_the_targets_resistances_and_keep_their_source() {
    use crate::creature::ProjectileEffect;
    let game = crate::content::test_game();
    let data = &crate::content::PIP;
    let units: CreatureData = game.decode("creatures").unwrap();
    let shot = |unit: &str, effect| {
        let spec = units.entries[unit]
            .projectiles
            .iter()
            .find(|s| s.effect == Some(effect))
            .unwrap();
        HitEffects::secretion(spec, default()).rival()
    };
    let cut = shot("scorp2", ProjectileEffect::Cut);
    let pink = shot("scorp3", ProjectileEffect::Pink);
    let blade = shot("bossalicorn", ProjectileEffect::Cut)
        .affliction
        .unwrap();
    assert!(matches!(blade.kind, Affliction::Cut));
    assert_eq!((blade.chance, blade.power), (0.5, 5.));
    assert!(
        shot("bossalicorn", ProjectileEffect::Psy)
            .affliction
            .is_none()
    );
    let rat = Some((&units.entries["rat"].stats, 0));
    let mut status = Ailments::default();
    for _ in 0..2 {
        assert_eq!(cut.apply_status(&mut status, rat, data, false), None);
        assert_eq!(
            pink.apply_status(&mut status, rat, data, false),
            Some("eff/pinkcloud")
        );
    }
    let mut hits = Vec::new();
    status.tick_damage(false, data, |origin, damage, kind| {
        assert!(matches!(origin, Periodic::Affliction(None)));
        hits.push((kind, damage));
    });
    assert_eq!(hits, [(19, 20.), (13, 6_f32.sqrt())]);
    let mut immune = Ailments::default();
    let robot = Some((&units.entries["roller"].stats, 0));
    let mut room = crate::creature::tests::arena();
    room.region = "random_canter".to_owned();
    assert!(pink.for_unit(&room, data, 2).unwrap().affliction.is_none());
    assert!(cut.for_unit(&room, data, 2).unwrap().affliction.is_some());
    for effect in [pink, cut] {
        assert_eq!(effect.apply_status(&mut immune, robot, data, false), None);
    }
    assert!(!immune.needs_tick());
}

#[test]
#[ignore = "requires compiled inventory and creature targeting tables"]
fn alicorn_book_bonus_only_applies_to_player_hits_on_alicorns() {
    let pip = &crate::content::PIP;
    let book = &pip.entries[&crate::catalog::Kind::Item]["book_alicorn"];
    let reward = pip.progression.book(&book.id, &book.perk).unwrap();
    let mut player = Vitals::new(pip.physiology);
    assert!(reward.reward_only && !player.progress.eligible(reward));
    player.progress.perks.insert(reward.id.clone(), 1);
    player.recalculate(pip);

    let hit = HitEffects::new(&player);
    let target = &pip.targets["alicorn1"].traits;
    assert_eq!(hit.species_multiplier(&player, target), 1.15);
    assert_eq!(
        hit.species_multiplier(&player, &pip.targets["ant1"].traits),
        1.
    );
    assert_eq!(HitEffects::plain().species_multiplier(&player, target), 1.);
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled turret data"]
fn detached_hits_follow_the_swiveling_barrel_and_clear_the_disk_corners() {
    let mut gun = LIBRARIES["random_plant"].encounters["turret0"].clone();
    gun.detach_turret();
    let rot = Rotation::radians(0.63);
    gun.set_barrel_angle(-rot.as_radians());
    for id in ["turret0", "turret4", "turret2"] {
        gun.id = id.into();
        let pivot = rot * gun.barrel_pivot();
        for variant in [1, 2, 3, 4, 5, 6, 7, 10] {
            gun.actor.as_mut().unwrap().mount.as_mut().unwrap().variant = Some(variant);
            let shape = gun.hit_shape(gun.size.into());
            let far = pivot + Vec2::X * (75. / TILE);
            let at = shape.contact(Vec2::ZERO, Some(&rot), far, pivot).unwrap();
            assert!((at.x - pivot.x) * TILE > 40., "{id} {variant}");
            assert!(
                shape
                    .horizontal_hit(far, Some(&rot), -1., 0., 40. / TILE)
                    .is_some()
            );
        }
        let above = pivot + vec2(35., 40.) / TILE;
        assert!(stomp::crossed_mount(
            &gun,
            rot,
            above,
            above - Vec2::Y * (60. / TILE),
            6. / TILE
        ));
    }
    let corner = rot * (vec2(-18., -13.) / TILE);
    assert!(
        gun.hit_shape(gun.size.into())
            .contact(Vec2::ZERO, Some(&rot), corner, corner)
            .is_none()
    );
}

#[cfg(feature = "client")]
fn turret_target(obj: crate::room::Object) -> (World, Schedule, Entity, Vec2) {
    let (mut world, step, entity, at) = mortal_target();
    let spec = &world.resource::<CreatureData>().turrets[&obj.id];
    let turret = crate::creature::Turret::mounted(&obj, spec, "", obj.hp);
    world.resource_mut::<Room>().objects[0] = obj;
    world
        .entity_mut(entity)
        .remove::<Brain>()
        .insert((turret, Health(100.)));
    (world, step, entity, at)
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled turret data"]
fn severed_turret_takes_fire_without_regaining_hostility() {
    let mut obj = LIBRARIES["random_plant"].encounters["turret0"].clone();
    obj.enabled = true;
    obj.actor.as_mut().unwrap().ai = "ally".into();
    obj.power_down_turret();
    let hp = Health(100.);
    assert!(!obj.intercepts_round(0, &[], false, Some(&hp)));
    obj.detach_turret();
    assert!(obj.intercepts_round(0, &[], false, Some(&hp)));
    assert!(crate::creature::Group::of(&obj).is_none());
    let (mut world, mut step, entity, at) = turret_target(obj);
    support_hit(&mut world.commands(), entity, at, 50., 2);
    resolve_hits(&mut world, &mut step);
    assert!(world.get::<Health>(entity).unwrap().0 < 100.);
    let mount = world.get::<crate::creature::Turret>(entity).unwrap();
    assert!(!mount.in_combat() && !mount.hostility.player(PlayerId::HOST));
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled turret data"]
fn floor_turret_takes_wall_damage_and_dissolves_in_plasma() {
    let mut obj = LIBRARIES["random_plant"].encounters["turret1"].clone();
    obj.enabled = true;
    obj.actor.as_mut().unwrap().difficulty = 0.;
    let (mut world, mut step, entity, at) = turret_target(obj);
    let turret = world.get::<crate::creature::Turret>(entity).unwrap();
    let damage = turret.wall_damage(world.resource(), &world.resource::<Room>().objects[0]);
    let speed = 25. * SPEED_UNIT;
    let amount = crate::motor::thrown_unit_damage(Vec2::X * speed, speed, damage).unwrap();
    support_hit(&mut world.commands(), entity, at, amount, 2);
    resolve_hits(&mut world, &mut step);
    assert!(world.get::<Health>(entity).unwrap().0 < 100.);
    support_hit(&mut world.commands(), entity, at, 5000., 6);
    resolve_hits(&mut world, &mut step);
    assert_eq!(
        world.get::<crate::creature::Turret>(entity).unwrap().death,
        Some(crate::creature::Death::Liquid)
    );
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled creature data"]
fn allied_fire_provokes_against_the_shooter_instead_of_the_player() {
    let (mut world, mut step, victim, point) = mortal_target();
    let intro: crate::room::Region = crate::content::test_game().decode("region").unwrap();
    let mut ally = intro
        .rooms
        .values()
        .flat_map(|room| &room.objects)
        .find(|o| o.is_turret())
        .unwrap()
        .clone();
    ally.actor.as_mut().unwrap().ai = "ally".into();
    assert!(ally.reprogrammed());
    ally.actor.as_mut().unwrap().generation = 4;
    let source = ally.offender(1);
    world.resource_mut::<Room>().objects.push(ally);
    let shooter = world
        .spawn((Prop(1), Position(point + Vec2::X), Health(20.)))
        .id();
    let mut effects = HitEffects::plain();
    effects.resident_attacker = Some(source);
    for (live, generation) in [(true, 4), (true, 5), (false, 4)] {
        world.get_mut::<Health>(victim).unwrap().0 = 100.;
        world.entity_mut(victim).insert(Brain::default());
        support_impact(
            &mut world.commands(),
            victim,
            point,
            Vec2::NEG_X,
            (10., 100),
            0.,
            effects,
        );
        world.flush();
        // A replacement between launch and impact is alive at the same
        // index. The damage still lands but the replacement did not fire.
        world.resource_mut::<Room>().objects[1]
            .actor
            .as_mut()
            .unwrap()
            .generation = generation;
        if !live {
            world.despawn(shooter);
        }
        world.clear_trackers();
        step.run(&mut world);
        assert!(world.get::<Health>(victim).unwrap().0 < 100.);
        let memory = &world.get::<Brain>(victim).unwrap().hostility;
        assert_eq!(memory.hostile_to(source), live && generation == 4);
        assert!(!memory.hostile_to(Offender::Resident(1, 5)));
        assert!(!memory.player(PlayerId::HOST));
        assert!(
            !world
                .query::<Ref<Vitals>>()
                .single(&world)
                .unwrap()
                .is_changed()
        );
    }
}
