use super::*;
use bevy::ecs::system::RunSystemOnce;

#[test]
#[ignore = "requires the compiled graveyard and camp"]
fn hidden_checkpoint_keeps_spawn_contact_without_manual_reactivation() {
    let start = |id: &str| {
        let mut region = crate::content::test_land(id);
        region.rooms.remove(&region.start).unwrap()
    };
    let room = start("grave");
    let index = room
        .objects
        .iter()
        .position(|o| o.kind == Kind::Checkpoint)
        .unwrap();
    let point = &room.objects[index];
    assert!(point.enabled && !point.interactive && !point.visible_checkpoint());
    assert!(point.target_size(None, None).is_none());
    let mut world = World::new();
    world.spawn(Player::new(room.spawn_point().unwrap()));
    world.init_resource::<Messages<AreaContact>>();
    world.insert_resource(room);
    world.run_system_once(scan_areas).unwrap();
    assert!(
        world
            .resource_mut::<Messages<AreaContact>>()
            .drain()
            .any(|c| c.index == index && c.occupied)
    );
    let mut room = world.resource_mut::<Room>();
    let point = &mut room.objects[index];
    point.opened = true;
    let journey = Journey::default();
    assert!(point.checkpoint_is_old(&journey) && !point.offers_action(&journey));
    let camp = start("rbl");
    let main = camp
        .objects
        .iter()
        .find(|o| o.main && o.visible_checkpoint())
        .unwrap();
    let mut journey = Journey::default();
    journey.scene.at = journey.land.region.start;
    assert!(main.checkpoint_destination(&journey).is_none() && !main.offers_action(&journey));
    journey.campaign.write().expedition = Some("random_plant".into());
    assert_eq!(
        main.checkpoint_destination(&journey).as_deref(),
        Some("random_plant")
    );
    assert!(main.offers_action(&journey));
}

#[test]
#[ignore = "requires compiled covert rooms"]
fn village_terminal_registers_the_return_room_without_replaying_activation_rewards() {
    let region = || crate::content::test_land("covert");
    let (mut journey, mut room) = Journey::enter(region(), None).unwrap();
    let (&key, _) = journey
        .land
        .region
        .rooms
        .iter()
        .find(|(_, r)| r.objects.iter().any(|o| o.main && o.visible_checkpoint()))
        .unwrap();
    let mut floor = journey.take_floor();
    journey.arrive_at(key, &mut room, &mut floor).unwrap();
    let terminal = room
        .objects
        .iter()
        .find(|o| o.main && o.visible_checkpoint())
        .unwrap();
    assert!(terminal.offers_action(&journey) && terminal.checkpoint_is_old(&journey));
    Checkpoint::remember(terminal, &mut journey, None);
    assert!(!terminal.checkpoint_is_old(&journey));
    assert_eq!(
        journey.land.checkpoint,
        Some((key, terminal.checkpoint_feet()))
    );
    #[cfg(feature = "client")]
    {
        let save = journey::JourneySave::snapshot_on_entry(
            &region(),
            &journey,
            &room,
            &vision::Vision::default(),
        )
        .unwrap();
        let (catalog, data) = crate::content::inventory_tables();
        let (again, _, _, _) = save.restore(region(), catalog, data).unwrap();
        assert_eq!(again.scene.at, key);
        assert_eq!(again.land.checkpoint, journey.land.checkpoint);
    }
}

fn story_app(room: Room) -> App {
    use crate::content::{Pack, TEST_ROOT};
    let game = crate::content::test_game();
    let lang = Pack::language(TEST_ROOT, "zh").unwrap();
    let mut app = App::new();
    init_switch_world(app.world_mut(), game, room, Vec2::ZERO);
    crate::story::load(&mut app, game, &lang).unwrap();
    let world = app.world_mut();
    world.resource_mut::<crate::options::GameOptions>().dialogue = false;
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs_f64(1. / 30.));
    app
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled Steel Rangers conversations"]
fn a_queued_conversation_can_only_offer_its_reward_once() {
    let base = crate::content::test_land("src");
    let (mut journey, room) = Journey::enter(base, None).unwrap();
    let npc = |id: &str| room.objects.iter().position(|o| o.id == id).unwrap();
    let vendor = npc("vendor_sr");
    let owner = room.objects[npc("steel")].code.clone();
    journey
        .campaign
        .write()
        .triggers
        .extend(["dial_vendor_sr_hi".into(), "encl_armor".into()]);
    let mut app = story_app(room);
    let world = app.world_mut();
    world.insert_resource(journey);
    // The guest can visit the vendor without accepting the host's quest.
    let physiology = world.resource::<PipData>().physiology;
    world.spawn((
        PlayerId(1),
        Player::new(Vec2::ZERO),
        Inventory::default(),
        Vitals::new(physiology),
    ));
    world.write_message(Trigger::Use(vendor, PlayerId(1)));
    world.run_system_once(resolve).unwrap();
    assert!(world.resource::<Messages<StoryRequest>>().is_empty());

    // The final line waits for a click but still allows player movement.
    world.write_message(StoryRequest::Script {
        id: "npc/steel/dialStorm2".into(),
        owner,
    });
    for _ in 0..10 {
        world.run_schedule(FixedUpdate);
    }
    let state = world.resource::<StoryState>();
    assert!(state.speaking() && !state.input_blocked());
    for _ in 0..2 {
        world.write_message(Trigger::Use(vendor, PlayerId::HOST));
        world.run_system_once(resolve).unwrap();
        world.run_schedule(FixedUpdate);
    }
    let requests = world.resource_mut::<Messages<StoryRequest>>().drain()
        .filter(|r| matches!(r, StoryRequest::Script { id, .. } if id == "npc/vendor_sr/vendor_sr_quest3"))
        .count();
    assert_eq!(requests, 1);
}

fn portal_world(room: Room, entry: Vec2) -> (World, Entity, Schedule) {
    let mut world = World::new();
    let player = world
        .spawn((
            Player::new(entry - Vec2::Y * room.player.height * 0.5),
            Position(entry),
            Inventory::default(),
        ))
        .id();
    world.insert_resource(room);
    let step = area_schedule(&mut world);
    (world, player, step)
}

fn area_schedule(world: &mut World) -> Schedule {
    world.init_resource::<Journey>();
    world.init_resource::<StoryState>();
    world.init_resource::<Messages<AreaContact>>();
    world.init_resource::<Messages<StoryRequest>>();
    world.init_resource::<Messages<Trigger>>();
    let mut step = Schedule::default();
    step.add_systems((scan_areas, areas).chain());
    step
}

#[test]
#[ignore = "requires compiled command center and dialogue"]
fn reentering_the_colonels_area_during_dialogue_grants_one_key() {
    let room = crate::content::test_land("comm")
        .rooms
        .remove(&[2, 0, 0])
        .unwrap();
    let floor = room.rows as f32 - 16.;
    let mut app = story_app(room);
    app.add_systems(FixedUpdate, commands.after(StoryStep));
    let world = app.world_mut();
    world.init_resource::<Time<Real>>();
    world.init_resource::<Messages<Cue>>();
    let mut step = area_schedule(world);
    let player = world
        .query_filtered::<Entity, With<Player>>()
        .single(world)
        .unwrap();
    world.entity_mut(player).insert(Position::default());
    world
        .get_mut::<Player>(player)
        .unwrap()
        .reshape(vec2(0., floor), true);

    // A guest walking through first must not consume the host's dialogue.
    world.entity_mut(player).insert(PlayerId(1));
    world.get_mut::<Player>(player).unwrap().feet = vec2(24. / TILE, floor);
    step.run(world);
    assert!(
        !world
            .resource_mut::<Messages<StoryRequest>>()
            .drain()
            .any(|req| matches!(req, StoryRequest::Script { ref id, .. } if id == "commStory2"))
    );
    world.entity_mut(player).insert(PlayerId::HOST);
    // The 30 px rat enters commStory2 when its center passes x = 25 px.
    for x in [26., 24., 26.] {
        world.get_mut::<Player>(player).unwrap().feet = vec2(x / TILE, floor);
        step.run(world);
        world.run_schedule(FixedUpdate);
    }
    for _ in 0..20 {
        world.run_schedule(FixedUpdate);
    }
    let key = world.resource::<Catalog>().grant_id("key_encl").unwrap();
    assert_eq!(world.get::<Inventory>(player).unwrap().quantity(key), 1);
}

#[test]
#[ignore = "requires the compiled lift trial and inventory"]
fn lift_portal_resets_weapon_endpoints_without_stopping_the_player() {
    let (catalog, data) = crate::content::inventory_tables();
    let room = &crate::content::LIBRARIES["random_stable"]
        .templates
        .iter()
        .find(|t| t.name == "lift")
        .unwrap()
        .room;
    let (index, entry, exit) = room
        .objects
        .iter()
        .enumerate()
        .find_map(|(i, o)| {
            Some((
                i,
                Vec2::from(o.center),
                Vec2::from(o.area.as_ref()?.portal?),
            ))
        })
        .unwrap();
    let (mut world, player, mut step) = portal_world(room.clone(), entry);
    let start = world.get::<Player>(player).unwrap().feet;
    let guest = world
        .spawn((
            Player::new(start),
            PlayerId(1),
            crate::RemotePlayer,
            Position(entry),
            Inventory::default(),
        ))
        .id();
    let gun = catalog.find(GoodKind::Weapon, "zebr", 0).unwrap();
    let mut bag = world.get_mut::<Inventory>(player).unwrap();
    bag.take(catalog, gun, default()).unwrap();
    bag.finish_switch();
    assert_eq!(bag.held(), Some(gun));
    // Enter on the first shot of a three-round burst.
    let spec = data.sats_for(catalog.get(gun)).unwrap();
    let mut sats = world.get_mut::<sats::Sats>(player).unwrap();
    let initial = sats.available();
    sats.begin(gun);
    assert!(sats.select(None, entry, spec, 1.));
    sats.confirm();
    let order = sats.current_order().unwrap();
    sats.used(order, true);
    world.get_mut::<Player>(player).unwrap().velocity = -Vec2::Y;
    world.get_mut::<ranged::Aim>(player).unwrap().move_to(entry);
    world
        .get_mut::<swing::Swing>(player)
        .unwrap()
        .move_to(entry);
    step.run(&mut world);

    let actor = world.get::<Player>(player).unwrap();
    assert_eq!(actor.feet, exit);
    assert_eq!(actor.velocity, -Vec2::Y);
    let sats = world.get::<sats::Sats>(player).unwrap();
    assert_eq!(sats.queued(), 0);
    assert!((initial - sats.available() - spec.cost / 3.).abs() < 0.001);
    let center = world.get::<Position>(player).unwrap().0;
    let aim = world.get::<ranged::Aim>(player).unwrap().primary();
    let swing = world.get::<swing::Swing>(player).unwrap();
    assert_eq!(
        aim.origin,
        ranged::anchor(actor, room, center, false, false)
    );
    assert_eq!(
        swing.origin,
        ranged::anchor(actor, room, center, false, true)
    );
    assert_eq!(aim.previous, aim.origin);
    assert_eq!(swing.previous, swing.origin);
    assert_eq!(world.get::<Player>(guest).unwrap().feet, exit);

    // The guest stays in contact while the host leaves and re-enters.
    world.get_mut::<Player>(guest).unwrap().feet = start;
    step.run(&mut world);
    assert_eq!(world.get::<Player>(guest).unwrap().feet, start);
    assert_eq!(
        world
            .resource_mut::<Messages<Trigger>>()
            .drain()
            .filter(|t| matches!(t, Trigger::Use(i, _) if *i == index))
            .count(),
        1
    );
    world.get_mut::<Player>(player).unwrap().feet = start;
    step.run(&mut world);
    assert_eq!(world.get::<Player>(player).unwrap().feet, exit);
    assert_eq!(world.get::<Player>(guest).unwrap().feet, start);

    // Only the guest remains in the area when the exit action becomes armed.
    world.resource_mut::<Room>().objects[index]
        .area
        .as_mut()
        .unwrap()
        .on_exit
        .push(Effect::Alarm);
    step.run(&mut world);
    world.get_mut::<Player>(guest).unwrap().feet = exit;
    step.run(&mut world);
    assert!(
        world
            .resource_mut::<Messages<Trigger>>()
            .drain()
            .any(|t| matches!(t, Trigger::ExitArea(i, PlayerId(1)) if i == index))
    );

    // A guest still moves through a scripted portal without starting its story.
    world.resource_mut::<Room>().objects[index].script = "host_only".into();
    world.get_mut::<Player>(guest).unwrap().feet = start;
    step.run(&mut world);
    assert_eq!(world.get::<Player>(guest).unwrap().feet, exit);
    assert!(!world.resource::<Room>().objects[index].opened);
}

#[test]
#[ignore = "requires the compiled Ministry and camp"]
fn necromancer_portals_ignore_the_player_and_rearm_only_after_exit() {
    for land in ["minst", "rbl"] {
        let region = crate::content::test_land(land);
        let room = region
            .rooms
            .into_values()
            .find(|room| room.objects.iter().any(|o| o.id == "bossnecr"))
            .unwrap();
        let index = room
            .objects
            .iter()
            .position(|o| o.id == "bossnecr")
            .unwrap();
        let boss = &room.objects[index];
        let size = Vec2::from(boss.size);
        let group = boss.actor.as_ref().unwrap().area_group.unwrap();
        let mut gates = room.objects.iter().filter_map(|o| {
            let area = o.area.as_ref()?;
            (area.unit_group == Some(group))
                .then_some((Vec2::from(o.center), Vec2::from(area.portal?)))
        });
        assert_eq!(gates.clone().count(), 8);
        let (entry, exit) = gates.find(|(_, feet)| room.clear_for(*feet, size)).unwrap();
        let (mut world, player, mut step) = portal_world(room, entry);
        step.run(&mut world);
        assert_eq!(world.get::<Position>(player).unwrap().0, entry);
        let body = world.spawn((Prop(index), Position(entry), Health(1.))).id();
        let end = exit + Vec2::Y * size.y * 0.5;
        step.run(&mut world);
        assert_eq!(world.get::<Position>(body).unwrap().0, end);
        world.get_mut::<Position>(body).unwrap().0 = entry;
        step.run(&mut world);
        assert_eq!(world.get::<Position>(body).unwrap().0, entry);
        world.get_mut::<Position>(body).unwrap().0 = end;
        step.run(&mut world);
        world.get_mut::<Position>(body).unwrap().0 = entry;
        step.run(&mut world);
        assert_eq!(world.get::<Position>(body).unwrap().0, end);
    }
}

#[test]
fn large_demolition_has_one_origin_and_no_replay_on_rubble() {
    let mut room = crate::creature::tests::arena();
    for tile in &mut room.tiles[..8] {
        tile.hp = 100.;
    }
    let mut hits = Vec::new();
    let end = ivec2(8, 1);
    assert_eq!(demolition(&room, IVec2::ZERO, end, 50., |_| {}), None);
    assert_eq!(
        demolition(&room, IVec2::ZERO, end, 100., |hit| hits.push(hit)),
        Some(vec2(4., 0.5))
    );
    assert_eq!(hits.len(), 8);
    for hit in hits {
        assert!(crate::breakable::apply_hit(&mut room, &hit));
    }
    assert_eq!(demolition(&room, IVec2::ZERO, end, 100., |_| {}), None);
}

#[test]
#[ignore = "requires the compiled graveyard checkpoint"]
fn scripted_unlock_and_checkpoint_rewards_belong_to_the_active_room() {
    let game = crate::content::test_game();
    let mut grave = crate::content::test_land("grave");
    let mut here = grave.rooms.remove(&grave.start).unwrap();
    here.objects.retain(|o| o.kind == Kind::Checkpoint);
    let point = &mut here.objects[0];
    point.uid = "shared".into();
    point.code = "here".into();
    point.lock.level = 1;
    point.main = false;
    point.opened = false;
    point.xp = 10;
    // The points share a UID and room slot but have distinct local codes.
    let mut away = here.clone();
    away.objects[0].code = "away".into();
    away.objects[0].enabled = false;
    let mut world = switches::tests::switch_world(game, here, Vec2::ZERO);
    world.init_resource::<Time<Real>>();
    world.init_resource::<Messages<Cue>>();
    world.init_resource::<Messages<RemoteUnlock>>();
    let local = world.spawn(Prop(0)).id();
    let other = [1, 0, 0];
    let mut journey = world.resource_mut::<Journey>();
    journey.land.region.rooms.insert(other, away);
    for event in [
        StoryCommand::Unlock("shared".into()),
        StoryCommand::SetActive("here".into(), true),
        StoryCommand::SetActive("here".into(), true),
        StoryCommand::Unlock("away".into()),
        StoryCommand::SetActive("away".into(), true),
    ] {
        world.write_message(event);
    }
    world.run_system_once(commands).unwrap();
    let unlocks: Vec<_> = world
        .resource_mut::<Messages<RemoteUnlock>>()
        .drain()
        .map(|e| e.0)
        .collect();
    assert_eq!(unlocks, [local]);
    assert!(world.resource::<Room>().objects[0].opened);
    assert_eq!(world.resource::<Messages<Experience>>().len(), 1);
    let point = &world.resource::<Journey>().land.region.rooms[&other].objects[0];
    assert!(point.enabled && point.lock.level == 0 && !point.opened);
}
