use super::*;

pub(in crate::play) fn campaign_app() -> App {
    start(CoopStart::New(NewGame::default()))
}

fn start(source: CoopStart<'_>) -> App {
    use bevy::{input::InputPlugin, time::TimeUpdateStrategy};
    let game = crate::content::test_game();
    let (catalog, data) = game.test_inventory();
    let mut app = App::new();
    app.insert_resource(catalog)
        .insert_resource(data)
        .insert_resource(game.decode::<crate::pulse::PulseData>("pulse").unwrap())
        .insert_resource(
            game.decode::<crate::creature::CreatureData>("creatures")
                .unwrap(),
        )
        .insert_resource(TimeUpdateStrategy::ManualDuration(
            Duration::from_secs(1) / crate::SIMULATION_HZ,
        ))
        .add_plugins((
            MinimalPlugins,
            InputPlugin,
            TransformPlugin,
            crate::SimulationPlugin,
            PlayPlugin,
            crate::creature::CreaturePlugin,
            coop::campaign,
        ));
    let region = crate::play::save::install(&mut app, game).unwrap();
    let (journey, room) = Journey::enter(region, None).unwrap();
    app.insert_resource(journey).insert_resource(room);
    app.finish();
    app.cleanup();
    app.update();
    source.host(app.world_mut()).unwrap();
    // Headless tests skip the title transition.
    app.insert_resource(StoryState::default());
    app
}

#[test]
#[ignore = "requires compiled gameplay data"]
fn custom_party_reopens_the_host_world_and_each_players_own_character() {
    let folder = Path::new(".build/temp/tests/party");
    std::fs::create_dir_all(folder).unwrap();
    let host_path = folder.join("host.rrsav");
    let guest_path = folder.join("guest.rrsav");
    let mut app = campaign_app();
    let world = app.world_mut();
    world.resource_mut::<Storage>().folder = folder.into();
    let id = CoopStart::New(NewGame {
        name: "Away".into(),
        difficulty: 4,
        ..default()
    })
    .join(world)
    .unwrap();
    assert_eq!(world.resource::<Room>().region, Journey::HOME);
    coop::with_player(world, id, |room, actor| {
        let at = room.resource::<Journey>().scene.at;
        assert!(
            room.get::<vision::Vision>(actor)
                .unwrap()
                .snapshot(at)
                .is_some()
        );
    })
    .unwrap();
    world
        .resource_mut::<Journey>()
        .campaign
        .write()
        .triggers
        .insert("openland_random_plant".into());
    world.resource_mut::<Journey>().land.travel =
        Some(("random_plant".into(), LandEntry::WorldMap));
    world.resource_mut::<StoryState>().depart_in_blackout();
    travel::change_map(world);
    world.insert_resource(StoryState::default());
    assert_eq!(world.resource::<Room>().region, "random_plant");
    // A host in a temporary floor must export the occupied camp as it is
    // now, not the old copy it left behind.
    let (station, source) = coop::with_player(world, id, |camp, _| {
        let at = camp.resource::<Journey>().scene.at;
        let mut room = camp.resource_mut::<Room>();
        assert_eq!(room.region, Journey::HOME);
        let station = room
            .objects
            .iter()
            .position(|o| o.kind == Kind::Station && o.body && o.interactive)
            .unwrap();
        room.objects[station].interactive = false;
        let source = crate::story::RoomScript {
            region: room.region.clone(),
            at,
            request: StoryRequest::Script {
                id: "pickup".into(),
                owner: String::new(),
            },
        };
        (station, source)
    })
    .unwrap();
    assert!(export_player(world, id, &folder.join("slot-01.rrsav")).is_err());
    world.write_message(StoryRequest::FromRoom(source.into()));
    assert!(export_player(world, PlayerId::HOST, &host_path).is_err());
    world.resource_mut::<Messages<StoryRequest>>().clear();
    export_player(world, PlayerId::HOST, &host_path).unwrap();
    export_player(world, id, &guest_path).unwrap();
    drop(app);

    let mut app = start(CoopStart::File(&host_path));
    let world = app.world_mut();
    assert!(!world.resource::<Room>().objects[station].interactive);
    assert!(
        world
            .resource::<Journey>()
            .campaign
            .read()
            .triggers
            .contains("openland_random_plant")
    );
    let id = CoopStart::File(&guest_path).join(world).unwrap();
    coop::with_player(world, id, |room, entity| {
        let guest = room.get::<Vitals>(entity).unwrap();
        assert_eq!(guest.name, "Away");
        assert_eq!(guest.difficulty, 2);
    })
    .unwrap();
    let guest = file::read(&guest_path).unwrap();
    assert_eq!(guest.campaign.difficulty, 4);
    assert!(!guest.world.triggers.contains("openland_random_plant"));
}

fn session() -> World {
    let (_, catalog, data, atlas) = debug::staged_data();
    let mut world = World::new();
    world.insert_resource(catalog);
    world.insert_resource(data);
    world.insert_resource(atlas);
    world.init_resource::<StoryState>();
    world.init_resource::<Messages<Trigger>>();
    world.init_resource::<Messages<StoryRequest>>();
    world
}

#[test]
#[ignore = "requires compiled gameplay data"]
fn multiplayer_host_exports_without_overwriting_a_slot() {
    use bevy::ecs::system::RunSystemOnce;
    let (mut save, catalog, data, atlas) = debug::staged_fixture();
    save.campaign.rules.debug = false;
    let mut world = file::session_world(atlas, catalog, data, save);
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(Duration::from_secs(10));
    world.init_resource::<coop::Rules>();
    world.init_resource::<Time<Virtual>>();
    world.init_resource::<Opening>();
    world.init_resource::<Messages<LevelUp>>();
    world.init_resource::<Messages<Trigger>>();
    world.init_resource::<Messages<StoryRequest>>();
    let storage = Storage::new(".build/temp/tests/host".into(), Journey::HOME.into());
    std::fs::create_dir_all(&storage.folder).unwrap();
    let slot = storage.path(0);
    let output = storage.folder.join("host.rrsav");
    std::fs::write(&slot, b"single player").unwrap();
    std::fs::write(&output, b"previous export").unwrap();
    world.insert_resource(storage);
    let mut menu = Menu::default();
    menu.install_saves(Browser {
        auto_requested: true,
        ..default()
    });
    world.insert_resource(menu);
    world.run_system_once(process).unwrap();
    assert!(
        !world
            .resource::<Menu>()
            .saves
            .as_ref()
            .unwrap()
            .auto_requested
    );
    for path in [&slot, &output] {
        world.resource_mut::<Menu>().saves.as_mut().unwrap().request =
            Some(SaveRequest::Save(Some(SaveTarget::File(path.clone()))));
        world.run_system_once(process).unwrap();
    }
    assert_eq!(std::fs::read(&slot).unwrap(), b"single player");
    let restored = SaveData::from_world(&world)
        .prepare(file::read(&output).unwrap())
        .unwrap();
    assert_eq!(restored.stats.name, "Debug");
    let host = world
        .query_filtered::<Entity, With<Player>>()
        .single(&world)
        .unwrap();
    world.resource_mut::<Menu>().saves.as_mut().unwrap().request =
        Some(SaveRequest::Load(SaveTarget::File(output)));
    world.run_system_once(process).unwrap();
    assert!(world.get::<Player>(host).is_some());
}

#[test]
#[ignore = "requires compiled gameplay data"]
fn guest_keeps_world_and_difficulty_but_takes_home_personal_rewards() {
    let mut world = session();
    let storage = Storage::new(".build/temp/tests/guest".into(), Journey::HOME.into());
    let slot = storage.path(1);
    let export = storage.folder.join("character.rrsav");
    std::fs::create_dir_all(&storage.folder).unwrap();
    world.insert_resource(storage);
    let resources = SaveData::from_world(&world);
    let mut original = debug::fixture(crate::content::test_game(), resources, true).unwrap();
    original.campaign.difficulty = 1;
    original.growth.defeats.insert("rat".into(), 13);
    original.memory.notes.push("personal note".into());
    resources.write(&slot, &original, None).unwrap();
    let before = std::fs::read(&slot).unwrap();
    let (guest, mut stats, mut bag) = GuestSave::load(&world, &slot, 4).unwrap();
    assert_eq!(stats.difficulty, 4);
    let caps = resources.catalog.find(GoodKind::Item, "money", 0).unwrap();
    let ammo = resources.catalog.find(GoodKind::Item, "pcryo", 0).unwrap();
    let balance = bag.quantity(caps);
    bag.add_stack(caps, 31);
    bag.set_stored(ammo, 15);
    stats.progress.gain(185);
    let xp = stats.progress.xp;
    let actor = world.spawn((guest, stats, bag)).id();
    GuestSave::export(&world, actor, &export).unwrap();
    assert_eq!(std::fs::read(&slot).unwrap(), before);
    let saved = file::read(&export).unwrap();
    assert_eq!(saved.world.region, "stable_pi_atk");
    assert_eq!(saved.world.triggers, original.world.triggers);
    assert_eq!(saved.memory.notes, original.memory.notes);
    assert_eq!(
        saved.memory.objectives.reputation,
        original.memory.objectives.reputation
    );
    assert_eq!(saved.growth.defeats, original.growth.defeats);
    let restored = SaveData::from_world(&world).prepare(saved).unwrap();
    assert_eq!(
        (restored.stats.difficulty, restored.stats.progress.xp),
        (1, xp)
    );
    assert_eq!(restored.bag.quantity(caps), balance + 31);
    assert_eq!(restored.bag.stored(ammo), 15);
}

#[test]
#[ignore = "requires compiled gameplay data"]
fn guest_exports_original_story_form_and_equipment_in_both_directions() {
    let mut world = session();
    let setup = NewGame {
        name: "Guest".into(),
        difficulty: 1,
        ..default()
    };
    let (guest, mut stats, mut bag) = GuestSave::new(&world, setup, 3).unwrap();
    let resources = SaveData::from_world(&world);
    let catalog = resources.catalog;
    let story = catalog.find(GoodKind::Weapon, "a_melee", 0).unwrap();
    let ordinary = (bag.selected(), bag.worn());
    bag.set_alicorn(catalog, true);
    bag.take(
        catalog,
        story,
        SelectionRules {
            action_blocked: true,
        },
    )
    .unwrap();
    bag.select(catalog, story, default()).unwrap();
    stats.alicorn = true;
    let original = guest.snapshot(&stats, &bag, resources).unwrap();
    let restored = resources.prepare(original).unwrap();
    assert!(!restored.stats.alicorn);
    assert_eq!(restored.stats.progress.perk("levitation"), 1);
    assert_eq!((restored.bag.selected(), restored.bag.worn()), ordinary);
    assert!(restored.bag.owned_variant(story).is_none());
    assert_eq!(bag.selected(), Some(story));

    let mut save = debug::campaign();
    save.inventory = bag.snapshot(catalog);
    save.world.triggers.insert("alicorn".into());
    bag.set_alicorn(catalog, false);
    let after = guest.equipment(&bag, resources);
    assert_eq!((after.selected(), after.worn()), ordinary);
    assert!(after.owned_variant(story).is_none());
    let path = Path::new(".build/temp/tests/guest/ending.sav");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    resources.write(path, &save, None).unwrap();
    let (guest, stats, mut bag) = GuestSave::load(&world, path, 2).unwrap();
    assert!(!stats.alicorn && bag.selected().is_none());
    bag.set_alicorn(catalog, true);
    assert_eq!(guest.equipment(&bag, resources).selected(), Some(story));
    bag.set_alicorn(catalog, false);
    let actor = world.spawn((guest, stats, bag)).id();
    let export = path.with_extension("rrsav");
    GuestSave::export(&world, actor, &export).unwrap();
    let restored = SaveData::from_world(&world)
        .prepare(file::read(&export).unwrap())
        .unwrap();
    assert!(restored.stats.alicorn);
    assert_eq!(restored.bag.selected(), Some(story));
}

#[test]
#[ignore = "requires compiled gameplay data"]
fn single_life_campaign_cannot_join_even_from_a_valid_slot() {
    let world = session();
    let mut save = debug::campaign();
    save.campaign.rules.debug = false;
    save.campaign.rules.hardcore = Some(1);
    let path = Path::new(".build/temp/tests/guest/hardcore.rrsav");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    SaveData::from_world(&world)
        .write(path, &save, None)
        .unwrap();
    assert!(GuestSave::load(&world, path, 2).is_err());
}
