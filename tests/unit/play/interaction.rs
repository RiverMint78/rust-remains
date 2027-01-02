use super::*;
use bevy::ecs::system::RunSystemOnce;

#[test]
#[ignore = "requires compiled base encounters"]
fn a_living_hound_covers_the_entrance_but_its_body_does_not() {
    let land = crate::content::test_land("stable_pi_surf");
    let object = |name: &str| {
        land.rooms
            .values()
            .flat_map(|r| &r.objects)
            .find(|o| o.id == name)
            .unwrap()
    };
    let hound = object("hellhound1");
    let journey = Journey::default();
    let door = object("instdoor").cursor_priority(false, &journey);
    assert!(
        hound.cursor_priority(false, &journey) > door
            && hound.cursor_priority(true, &journey) < door
    );
}

#[test]
#[ignore = "requires compiled room objects"]
fn box_layers_keep_wooden_doors_behind_ammo_crates_for_drawing_and_picking() {
    let region: crate::room::Region = crate::content::test_game().decode("region").unwrap();
    let room = &region.rooms[&[1, 3, 0]];
    let ammo = room.objects.iter().position(|o| o.id == "ammobox").unwrap();
    let door = room.objects.iter().rposition(|o| o.id == "door1").unwrap();
    assert!(door > ammo);
    assert!(Prop(door).draw_order(room, None) < Prop(ammo).draw_order(room, None));
    let journey = Journey::default();
    let target = |index: usize| {
        let obj = &room.objects[index];
        Target {
            entity: Entity::PLACEHOLDER,
            center: obj.center.into(),
            feet: Vec2::ZERO,
            selection: Rect::from_center_size(Vec2::ZERO, obj.size.into()),
            rotation: Rotation::IDENTITY,
            prop: Some(index),
            order: Prop(index).pick_order(room, None, None),
            priority: obj.cursor_priority(false, &journey),
            lift_mass: None,
        }
    };
    let mut front = target(ammo);
    let back = target(door);
    assert!(front.rank(false) > back.rank(false));
    let mut opened = room.objects[ammo].clone();
    opened.opened = true;
    front.priority = opened.cursor_priority(false, &journey);
    assert!(front.rank(false) < back.rank(false));
    front.lift_mass = Some(opened.mass);
    assert!(front.rank(false) > back.rank(false));
    let next = room
        .objects
        .iter()
        .rposition(|o| o.id == "ammobox")
        .unwrap();
    // A smaller box under a recently released crate must not steal its hover.
    let mut small = target(next);
    small.selection = Rect::from_center_size(Vec2::ZERO, front.selection.size() * 0.5);
    front.order = Prop(ammo).pick_order(room, Some(&Depth(0)), None);
    assert!(front.rank(false) > small.rank(false));
    front.lift_mass = None;
    assert!(front.rank(false) < small.rank(false));
    let other = Prop(next).pick_order(room, Some(&Depth(0)), None);
    let mut flight = Falling {
        launched: true,
        ..default()
    };
    assert!(Prop(ammo).pick_order(room, None, Some(&flight)) > other);
    flight.finish_impact();
    assert!(Prop(ammo).pick_order(room, None, Some(&flight)) < other);
    let mut prop = room.objects[ammo].clone();
    prop.interactive = false;
    prop.body = false;
    for kind in [Kind::Npc, Kind::Fixture] {
        prop.kind = kind;
        assert!(prop.caption_only() && prop.target_size(None, None).is_some());
        assert!(!prop.offers_action(&Journey::default()));
    }
    prop.body = true;
    assert!(
        !prop.caption_only(),
        "a liftable cabinet still responds to Q"
    );
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled camp"]
fn camp_restock_is_reachable_behind_the_crate_and_shuts_off_in_place() {
    let game = crate::content::test_game();
    let mut camp = crate::content::test_land("rbl");
    let room = camp.rooms.remove(&camp.start).unwrap();
    let (index, panel) = room
        .objects
        .iter()
        .enumerate()
        .find(|(_, obj)| obj.kind == Kind::Terminal && obj.consumes == "empbomb")
        .unwrap();
    let center = Vec2::from(panel.center);
    let cover = room
        .objects
        .iter()
        .find(|obj| {
            obj.body
                && (Vec2::from(obj.center) - center)
                    .abs()
                    .cmplt(Vec2::from(obj.size) * 0.5)
                    .all()
        })
        .unwrap();
    let journey = Journey::default();
    assert!(panel.cursor_priority(false, &journey) > cover.cursor_priority(false, &journey));
    assert!(panel.interactive && !panel.script.is_empty());
    let disable = StoryCommand::SetActive(panel.code.clone(), false);
    let mut world = events::switch_world(game, room, center);
    world.init_resource::<Time<Real>>();
    world.init_resource::<Messages<Cue>>();
    world.write_message(StoryCommand::Refill);
    world.write_message(disable);
    world.run_system_once(events::commands).unwrap();
    let journey = world.resource::<Journey>();
    assert!(journey.campaign.read().triggers.contains("refill/rbl"));
    let panel = &world.resource::<Room>().objects[index];
    assert!(panel.enabled && !panel.offers_action(journey));
}

#[test]
fn picking_uses_the_rotated_outline_including_parts_beyond_the_hull() {
    let mut world = World::new();
    let center = vec2(2., 3.);
    let rotation = Rotation::radians(std::f32::consts::FRAC_PI_2);
    let shape = Collider::triangle(vec2(-1., -0.5), vec2(1., -0.5), vec2(0., 0.5));
    let entity = world.spawn((Position(center), rotation, shape)).id();
    let target = Target {
        entity,
        center,
        rotation,
        selection: Rect::from_center_size(Vec2::ZERO, vec2(2., 1.)),
        feet: center - Vec2::Y,
        prop: None,
        lift_mass: None,
        priority: Priority::Pickup,
        order: (3, 0),
    };
    world.spawn((
        BarrelOf(entity),
        Position(center + Vec2::Y * 1.5),
        rotation,
        Collider::circle(0.1),
    ));
    world.init_resource::<Silhouettes>();
    world
        .run_system_once(move |loose: LooseItems| {
            let room = crate::creature::tests::arena();
            let hit = |x, y| target.contains(&room, &loose, center + vec2(x, y));
            assert!(hit(0.35, 0.7));
            assert!(!hit(-0.35, 0.7));
            assert!(hit(0., 1.5));
        })
        .unwrap();
}

#[test]
fn cover_turn_preserves_timed_actions_until_controls_resume() {
    let mut focus = Focus {
        used: true,
        working: Some(Work {
            entity: Entity::PLACEHOLDER,
            started: default(),
            remaining: 1.,
            duration: 1.,
            sound: Some("lock_act"),
            action: WorkAction::Lock(LockAccess::Attempt(Some(1))),
        }),
        ..default()
    };
    let held = Controls::holding(&[Action::Interact]);
    let mut turning = Controls::holding(&[Action::Interact, Action::Left]);
    turning.suppress_step();
    update_focus(&mut focus, &turning, false, 0.25);
    assert_eq!(focus.working.unwrap().remaining, 0.75);
    update_focus(&mut focus, &held, false, 0.25);
    assert_eq!(focus.working.unwrap().remaining, 0.5);
    let mut released = Controls::default();
    released.suppress_step();
    update_focus(&mut focus, &released, false, 0.25);
    assert!(focus.used);
    assert_eq!(focus.working.unwrap().remaining, 0.25);
    update_focus(&mut focus, &Controls::default(), false, 0.25);
    assert!(!focus.used && focus.working.is_none());
}

#[test]
#[ignore = "requires the compiled research department and inventory"]
fn a_failed_use_does_not_block_the_keyholder_in_the_same_step() {
    let (_, mut room) = Journey::enter(crate::content::test_land("nio"), None).unwrap();
    room.sight.clear = true;
    let (index, door) = room
        .objects
        .iter()
        .enumerate()
        .find(|(_, o)| o.lock_key == "key_sewer" && o.lock.level > 0)
        .unwrap();
    let center = Vec2::from(door.center);
    let feet = door.target_feet(center, door.size.into(), None) - Vec2::X;
    let mut world = World::new();
    let host = events::init_switch_world(&mut world, crate::content::test_game(), room, feet);
    world.spawn((Prop(index), Position(center)));
    let mut bag = Inventory::default();
    let key = world.resource::<Catalog>().grant_id("key_sewer").unwrap();
    bag.add_stack(key, 1);
    let guest = world
        .spawn((PlayerId(1), Player::new(feet), Vitals::new(default()), bag))
        .id();
    let mut actors = world.query::<(&Player, &mut vision::Vision, &mut Controls, &mut Pointer)>();
    world.resource_scope(|world, room: Mut<Room>| {
        for (actor, mut sight, mut controls, mut pointer) in actors.iter_mut(world) {
            sight.enter(&room, [0; 3], actor);
            *controls = Controls::holding(&[Action::Interact]);
            pointer.0 = Some(center);
        }
    });
    world.run_system_once(interact).unwrap();
    let mut focus = world.get_mut::<Focus>(guest).unwrap();
    focus.working.as_mut().unwrap().remaining = 0.;
    // The guest moved the pointer away, but owns the door through completion.
    world.get_mut::<Pointer>(guest).unwrap().0 = None;
    world.run_system_once(interact).unwrap();
    assert_eq!(world.resource::<Room>().objects[index].lock.level, 0);
    assert!(world.get::<Focus>(guest).unwrap().selected.is_none());
    assert!(!world.get::<Focus>(host).unwrap().can_use);
}

#[test]
#[ignore = "requires the compiled camp and inventory"]
fn tripping_an_alarm_does_not_bypass_the_activation_cost() {
    let mut camp = crate::content::test_land("rbl");
    let mut room = camp.rooms.remove(&camp.start).unwrap();
    room.sight.clear = true;
    let (index, button) = room
        .objects
        .iter_mut()
        .enumerate()
        .find(|(_, o)| o.kind == Kind::Terminal && o.consumes == "empbomb")
        .unwrap();
    // Unlike a terminal, an @once button acts on the same press as its alarm.
    button.kind = Kind::Button;
    button.unlock_activates = true;
    let center = Vec2::from(button.center);
    let mut world = World::new();
    let actor = events::init_switch_world(&mut world, crate::content::test_game(), room, center);
    world.spawn((Prop(index), Position(center)));
    world.init_resource::<Messages<TrapTriggered>>();
    world.init_resource::<Messages<TrapEffect>>();
    let mut vision = vision::Vision::default();
    vision.enter(
        world.resource::<Room>(),
        [0; 3],
        world.get::<Player>(actor).unwrap(),
    );
    world.entity_mut(actor).insert((
        PlayerId(1),
        Controls::pressing(&[KeyCode::KeyY]),
        Pointer(Some(center)),
        vision,
    ));
    let emp = world
        .resource::<Catalog>()
        .find(GoodKind::Item, "empbomb", 0)
        .unwrap();
    for count in [0, 1] {
        world.resource_mut::<Room>().objects[index].trap = Some(crate::room::Trap {
            alarm: true,
            ..crate::room::Trap::mine(1)
        });
        if count == 1 {
            world.get_mut::<Inventory>(actor).unwrap().add_stack(emp, 1);
        }
        world.run_system_once(interact).unwrap();
        let mut alarms = world.resource_mut::<Messages<TrapTriggered>>();
        assert_eq!(alarms.drain().count(), 1);
        let mut uses = world.resource_mut::<Messages<Trigger>>();
        assert_eq!(uses.len(), count);
        assert!(
            uses.drain()
                .all(|event| matches!(event, Trigger::Use(i, PlayerId(1)) if i == index))
        );
        assert_eq!(world.resource::<Messages<TrapEffect>>().len(), count);
        assert_eq!(world.get::<Inventory>(actor).unwrap().quantity(emp), 0);
    }
}

#[test]
fn security_takeover_wakes_shutdown_mounts_and_pays_only_once() {
    let mut ai = String::new();
    let mut mount = crate::room::TurretMount::default();
    let mut claim = |health, security| claim_turret(&mut ai, &mut mount, health, security, 20);
    let living = Some(&Health(10.));
    assert_eq!(claim(Some(&Health(0.)), true), None);
    assert_eq!(claim(None, true), None);
    assert_eq!(claim(living, false), None);
    assert_eq!(claim(living, true), Some(20));
    assert_eq!(claim(living, true), None);
    assert_eq!(claim(living, false), None);
    assert_eq!(claim(living, true), Some(0));
    assert!(!mount.powered_down);
    assert_eq!(ai, "ally");
}

pub(in crate::play) fn activate_trial_object(world: &mut World, index: usize) {
    world
        .run_system_once(
            move |mut ctx: InteractionContext, player: Single<Interactor>| {
                let obj = &ctx.room.objects[index];
                assert!(obj.offers_action(&ctx.journey));
                let center = obj.center.into();
                let bounds = player.actor.rect(&ctx.room);
                activate(
                    &mut ctx,
                    player.into_inner(),
                    (Entity::PLACEHOLDER, index, center),
                    std::iter::once(bounds),
                );
            },
        )
        .unwrap();
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled workshop"]
fn searchable_prop_spends_its_action_without_losing_its_body() {
    let game = crate::content::test_game();
    let mut workshop = crate::content::test_land("workshop");
    let room = workshop.rooms.remove(&[2, 2, 1]).unwrap();
    let index = room
        .objects
        .iter()
        .position(|o| o.kind == Kind::Movable && o.has_loot())
        .unwrap();
    let mut world = events::switch_world(game, room, Vec2::ZERO);
    // Finishing a search must not suppress the prompt under the new cursor.
    let next = world.spawn_empty().id();
    let mut focus = world.query::<&mut Focus>();
    let mut selection = focus.single_mut(&mut world).unwrap();
    selection.selected = Some(next);
    selection.can_use = true;
    activate_trial_object(&mut world, index);
    assert!(focus.single(&world).unwrap().can_use);
    let prop = &world.resource::<Room>().objects[index];
    assert!(prop.opened && !prop.has_loot() && prop.has_body());
    assert!(!prop.interactive && !prop.offers_action(world.resource::<Journey>()));
    assert!(
        world
            .query::<&Drop>()
            .iter(&world)
            .any(|d| d.id == "hcrystal")
    );
}

pub(in crate::play) fn take_trial_drop(world: &mut World, id: &str) {
    let mut drop = world
        .query::<&mut Drop>()
        .iter_mut(world)
        .find(|d| d.id == id)
        .unwrap();
    assert!(drop.prize);
    drop.take(PlayerId::HOST);
    let center = drop.center();
    let mut actors = world.query::<&mut Player>();
    let height = actors
        .single(world)
        .unwrap()
        .height(world.resource::<Room>());
    actors.single_mut(world).unwrap().feet = center - Vec2::Y * height * 0.5;
    world.run_system_once(loot::collect).unwrap();
}

#[test]
#[ignore = "requires compiled expedition libraries and inventory"]
fn trial_goal_safe_drops_loot_and_leaves_the_second_box_for_manual_pickup() {
    use std::collections::BTreeMap;

    let game = crate::content::test_game();
    let book = &crate::content::LIBRARIES["random_stable"];
    let mut run = book.start(12, 2);
    run.seed = 17;
    let plan = BTreeMap::from([([1, 0], "doors".into())]);
    let base = book.build_with_trials(&run, &plan).unwrap();
    let (journey, room) = Journey::enter(base, Some([1, 0, 3])).unwrap();
    let goal = room.trial.as_ref().unwrap().goals[0];
    let case = room
        .objects
        .iter()
        .position(|o| o.contents.iter().any(|item| item.id == "cryo"))
        .unwrap();
    let mut replay = room.clone();
    let mut world = trials::trial_world(game, room, journey);
    let use_object = |world: &mut World, index: usize| {
        activate_trial_object(world, index);
        world.run_system_once(events::resolve).unwrap();
    };
    use_object(&mut world, goal);
    let journey = world.resource::<Journey>();
    assert!(journey.campaign.read().triggers.contains("prob_doors"));
    assert!(world.resource::<Room>().objects[case].has_loot());
    let objects = &world.resource::<Room>().objects;
    assert!(objects[goal].opened && !objects[goal].has_loot());
    assert!(!objects[case].opened && objects[case].offers_action(journey));
    assert!(world.query::<&Drop>().iter(&world).any(|d| d.prize));
    use_object(&mut world, case);
    assert!(!world.resource::<Room>().objects[case].has_loot());
    let mut bags = world.query::<&Inventory>();
    let cryo = world
        .resource::<Catalog>()
        .find(GoodKind::Weapon, "cryo", 0)
        .unwrap();
    assert_eq!(bags.single(&world).unwrap().durability(cryo), None);
    take_trial_drop(&mut world, "cryo");
    assert_eq!(bags.single(&world).unwrap().durability(cryo), Some(1.));
    trials::prepare(
        &mut replay,
        &world.resource::<Journey>().campaign.read().triggers,
    );
    assert!(!replay.objects[goal].opened && !replay.objects[goal].has_loot());
    assert!(replay.objects[case].opened && !replay.objects[case].has_loot());
    assert!(replay.port_off && replay.pet_off);
    world.insert_resource(replay);
    use_object(&mut world, goal);
    let cleared = world.resource::<Room>();
    assert!(cleared.cleared_trial() && !cleared.port_off && !cleared.pet_off);
}
