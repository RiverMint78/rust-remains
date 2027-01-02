use super::*;
use debug::{campaign, resources};

fn flash_copy(save: &Save) -> Save {
    let SaveData {
        catalog,
        data,
        atlas,
    } = resources();
    let bytes = encode(save, catalog, data, atlas).unwrap();
    import(&bytes, catalog, data, atlas).unwrap()
}

#[test]
fn flash_resolves_only_levels_still_owed_by_saved_xp() {
    let data = GrowthData::default();
    let rules = Rules {
        fast_xp: true,
        slow_learning: true,
        ..default()
    };
    let mut p = V::object();
    p.put("skills", V::array());
    p.put("perks", V::array());
    p.put("skillPoint", 2);
    p.put("perkPoint", 1);
    p.put("level", 7);
    p.put("xp", 95_000);
    let progress = import_progress(&p, rules, &data).unwrap();
    assert_eq!((progress.level, progress.xp), (8, 95_000));
    assert_eq!((progress.skill_points, progress.perk_points), (5, 2));

    p.put("xp", 62_999);
    assert!(import_progress(&p, rules, &data).is_err());
    p.put("xp", i32::MAX);
    assert_eq!(import_progress(&p, rules, &data).unwrap().level, 180);
    p.put("xp", i32::MAX as u32 + 1);
    assert!(import_progress(&p, rules, &data).is_err());
}

#[test]
#[ignore = "set FLASH_SAVE_DIR to a directory containing external saves"]
fn external_flash_saves_restore() {
    let dir = std::env::var_os("FLASH_SAVE_DIR").unwrap();
    let SaveData {
        catalog: c,
        data: d,
        atlas,
    } = resources();
    let mut count = 0;
    for file in std::fs::read_dir(dir).unwrap() {
        let path = file.unwrap().path();
        if !matches(&path) {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        let root = amf::decode(&bytes).unwrap();
        let save =
            import(&bytes, c, d, atlas).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let records = root.get("game").get("objs");
        for world in save
            .memory
            .visited
            .values()
            .chain(std::iter::once(&save.world))
        {
            let region = atlas
                .region(&world.region, &save.memory.routes.runs, None)
                .unwrap()
                .for_campaign(save.campaign.difficulty);
            let (restored, current, _, _) = world.clone().restore(region, c, d).unwrap();
            for obj in restored
                .land
                .region
                .rooms
                .values()
                .chain(std::iter::once(&current))
                .filter(|r| r.trial.is_none())
                .flat_map(|r| &r.objects)
            {
                let record = records.get(&obj.code);
                if matches!(
                    obj.kind,
                    Kind::Door | Kind::Passage | Kind::Captive | Kind::Station
                ) && record.get("lock").num() as i32 == RELEASED
                {
                    assert_eq!(obj.lock.level, 0, "{} {}", world.region, obj.code);
                }
                if obj.is_turret() && record.get("off").yes() {
                    assert!(obj.turret_sleeping(), "{}", obj.code);
                }
                if obj.kind == Kind::Mine && record.get("dead").yes() {
                    assert!(obj.broken && !obj.enabled, "{}", obj.code);
                }
            }
        }
        let native = postcard::to_allocvec(&save).unwrap();
        // Check imported bindings before the finale suit can override the active spell.
        let mut bag = save.inventory.restore(c, d).unwrap();
        assert!(!bag.is_switching());
        if !bag.alicorn() {
            let accessories = bag
                .gear()
                .map(|(id, _)| id)
                .filter(|&id| c.get(id).role == crate::catalog::Role::Accessory)
                .collect::<Vec<_>>();
            for id in accessories {
                let before = bag.accessory();
                assert!(bag.toggle_armor(c, id));
                assert_eq!(bag.accessory() == Some(id), before != Some(id));
            }
        }
        for (key, id) in [("cWeaponId", bag.selected()), ("cSpellId", bag.spell())] {
            let expected = root.get("invent").get(key).text();
            let value = id.map_or("", |v| c.get(v).name.as_ref());
            assert_eq!(expected, value, "{key}");
        }
        let journey = resources()
            .prepare(postcard::from_bytes(&native).unwrap())
            .unwrap()
            .journey;
        for (id, quest) in root.get("game").get("quests").fields().unwrap() {
            if quest.get("state").num() != 1. {
                continue;
            }
            let flags = &journey.campaign.read().triggers;
            assert!(flags.contains(id));
            assert!(!flags.contains(&format!("quest/{id}/done")));
            for (stage, part) in quest.get("subs").fields().unwrap() {
                assert_eq!(
                    flags.contains(&format!("quest/{id}/{stage}")),
                    part.get("state").num() == 2.,
                    "{id}/{stage}"
                );
            }
        }
        let raw = root.get("game").get("triggers");
        for (name, value) in raw.fields().unwrap() {
            if name.starts_with("prob_") && !matches!(value, V::Null) {
                assert!(
                    journey.campaign.read().triggers.contains(name),
                    "{name} lost its completion"
                );
            }
        }
        for (id, land) in root.get("game").get("lands").fields().unwrap() {
            if atlas.includes(id) && land.get("visited").yes() {
                assert!(
                    journey.campaign.read().visited_land(id),
                    "{id} lost its visit"
                );
                if atlas.random_floor(id) {
                    assert_eq!(
                        journey.campaign.read().unlocked_stage(id),
                        Some(land.get("st").num() as u8)
                    );
                    assert!(!journey.campaign.read().runs.contains_key(id));
                }
            }
        }
        count += 1;
    }
    assert!(count > 0);
}

#[test]
#[ignore = "requires compiled gameplay.rrpack"]
fn bartender_unlock_reaches_the_other_floor_before_save() {
    use bevy::ecs::system::RunSystemOnce;
    let game = crate::content::test_game();
    let mut save = campaign();
    let atlas = resources().atlas;
    let lang = Pack::language(crate::content::TEST_ROOT, "zh").unwrap();
    let camp = || atlas.region(Journey::HOME, &default(), None).unwrap();
    let base = camp();
    let entry = base.start;
    let (bar, npc) = base
        .rooms
        .iter()
        .find_map(|(&at, room)| {
            room.objects
                .iter()
                .position(|o| o.id == "vendor_bar")
                .map(|i| (at, i))
        })
        .unwrap();
    let lock = |room: &Room| {
        room.objects
            .iter()
            .find(|o| o.uid == "doorRBL1")
            .unwrap()
            .lock
            .level
    };

    let (mut journey, mut room) = Journey::enter(camp(), None).unwrap();
    let mut drops = journey.take_floor();
    journey.arrive_at(bar, &mut room, &mut drops).unwrap();
    assert_ne!(entry, bar);
    assert!(lock(&journey.land.region.rooms[&entry]) > 0);
    let mut app = App::new();
    events::init_switch_world(app.world_mut(), game, room, Vec2::ZERO);
    crate::story::load(&mut app, game, &lang).unwrap();
    app.add_systems(FixedUpdate, events::commands.after(StoryStep));
    let world = app.world_mut();
    world.insert_resource(journey);
    world.init_resource::<Time<Real>>();
    world.init_resource::<Messages<Cue>>();
    world.init_resource::<Messages<ItemTaken>>();
    world.resource_mut::<crate::options::GameOptions>().dialogue = false;
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(Duration::from_secs_f64(1. / 30.));
    world.write_message(events::Trigger::Use(npc, PlayerId::HOST));
    world.run_system_once(events::resolve).unwrap();
    for _ in 0..8 {
        world.run_schedule(FixedUpdate);
    }
    let journey = world.resource::<Journey>();
    assert!(
        journey
            .campaign
            .read()
            .triggers
            .contains("dial_vendor_bar_hi")
    );
    assert_eq!(lock(&journey.land.region.rooms[&entry]), 0);
    save.world = JourneySave::snapshot_on_entry(
        &base,
        journey,
        world.resource::<Room>(),
        crate::local::<vision::Vision>(world),
    )
    .unwrap();
    let native = postcard::from_bytes(&postcard::to_allocvec(&save).unwrap()).unwrap();
    for copy in [native, flash_copy(&save)] {
        assert_eq!(lock(&resources().prepare(copy).unwrap().room), 0);
    }
}

#[test]
#[ignore = "requires compiled gameplay.rrpack"]
fn flash_keeps_tutorial_injury_protection_before_reaching_camp() {
    let mut save = campaign();
    let atlas = resources().atlas;
    let tutorial = || atlas.region("begin", &default(), None).unwrap();
    let (journey, room) = Journey::enter(tutorial(), None).unwrap();
    save.world = JourneySave::snapshot_on_entry(&tutorial(), &journey, &room, &default()).unwrap();
    save.character.medical = false;
    let restored = flash_copy(&save);
    assert!(!restored.character.medical);
}

#[test]
#[ignore = "requires compiled gameplay.rrpack"]
fn flash_keeps_a_registered_return_away_from_the_village_entrance() {
    let mut save = campaign();
    let SaveData {
        catalog,
        data,
        atlas,
    } = resources();
    let village = || atlas.region("covert", &default(), None).unwrap();
    let (mut journey, entry) = Journey::enter(village(), None).unwrap();
    let (at, feet) = journey
        .land
        .region
        .rooms
        .iter()
        .find_map(|(&at, room)| {
            let terminal = room
                .objects
                .iter()
                .find(|o| o.main && o.visible_checkpoint())?;
            Some((at, terminal.checkpoint_feet()))
        })
        .unwrap();
    journey.land.checkpoint = Some((at, feet));
    journey.campaign.write().triggers.insert("firstroom".into());
    save.world = JourneySave::snapshot_on_entry(&village(), &journey, &entry, &default()).unwrap();
    let imported = flash_copy(&save);
    let (loaded, ..) = imported.world.restore(village(), catalog, data).unwrap();
    assert_eq!(loaded.scene.at, at);
    assert_eq!(loaded.land.checkpoint, journey.land.checkpoint);
}

#[test]
#[ignore = "requires compiled gameplay.rrpack"]
fn flash_restores_only_unclaimed_important_loot() {
    let mut save = campaign();
    let SaveData {
        catalog,
        data,
        atlas,
    } = resources();
    let ministry = || atlas.region("minst", &default(), None).unwrap();
    let (journey, entry) = Journey::enter(ministry(), None).unwrap();
    save.world = JourneySave::snapshot_on_entry(&ministry(), &journey, &entry, &default()).unwrap();
    let bytes = encode(&save, catalog, data, atlas).unwrap();
    let mut root = amf::decode(&bytes).unwrap();
    let mut game = root.get("game").clone();
    let mut objects = game.get("objs").clone();
    // The dead boss dropped a normal key and an uncollected important book.
    // The important weapon in the same room was already picked up.
    let at = [4, 1, 1];
    let props = &journey.land.region.rooms[&at].objects;
    let boss = props.iter().find(|o| o.id == "bossnecr").unwrap();
    let case = props.iter().find(|o| o.id == "weapcase").unwrap();
    let mut dead = V::object();
    dead.put("dead", true);
    dead.put("loot", 2);
    objects.put(&boss.code, dead);
    let mut claimed = V::object();
    claimed.put("loot", 1);
    claimed.put("lock", RELEASED);
    objects.put(&case.code, claimed);
    game.put("objs", objects);
    root.put("game", game);
    let imported = import(&root.encode(), catalog, data, atlas).unwrap();
    let imported = flash_copy(&imported);
    let (mut loaded, mut room, _, mut floor) =
        imported.world.restore(ministry(), catalog, data).unwrap();
    loaded.arrive_at(at, &mut room, &mut floor).unwrap();
    assert!(matches!(&floor[..], [book] if book.id == "blackbook" && book.count == 1));
    let dead = room.objects.iter().find(|o| o.code == boss.code).unwrap();
    assert_eq!(dead.hp, 0.);
    assert!(!dead.has_loot());
}

#[test]
#[ignore = "requires compiled gameplay.rrpack"]
fn flash_groups_partial_rewards_by_source_and_ignores_discarded_copies() {
    let mut save = campaign();
    let SaveData {
        catalog,
        data,
        atlas,
    } = resources();
    let mut rng = fastrand::Rng::with_seed(5);
    for (land, at, id, group) in [
        ("begin", [0, 1, 0], "col1", vec!["col1", "telebul"]),
        ("workshop", [2, 2, 1], "hcrystal", vec!["hcrystal"]),
    ] {
        let region = || atlas.region(land, &default(), None).unwrap();
        let base = region();
        for status in [2., 1.] {
            let (mut journey, entry) = Journey::enter(region(), None).unwrap();
            let source = journey
                .land
                .region
                .rooms
                .get_mut(&at)
                .unwrap()
                .objects
                .iter_mut()
                .find(|o| o.contents.iter().any(|i| i.id == id))
                .unwrap();
            let code = source.code.clone();
            let center = source.center.into();
            source.opened = true;
            source.interactive = false;
            source.clear_security();
            let (items, _) = source.take_loot();
            let mut spec = items.into_iter().find(|i| i.id == id).unwrap();
            if status == 1. {
                spec.origin = crate::room::LootOrigin::Ordinary;
            }
            let item = Drop::spill(spec, center, &mut rng);
            let world = JourneySave::from_flash(&base, journey, entry, vec![(at, item)]).unwrap();
            save.world = postcard::from_bytes(&postcard::to_allocvec(&world).unwrap()).unwrap();
            let bytes = encode(&save, catalog, data, atlas).unwrap();
            let root = amf::decode(&bytes).unwrap();
            assert_eq!(
                root.get("game").get("objs").get(&code).get("loot").num(),
                status
            );
            let imported = import(&bytes, catalog, data, atlas).unwrap();
            let (mut journey, mut room, _, mut floor) =
                imported.world.restore(region(), catalog, data).unwrap();
            journey.arrive_at(at, &mut room, &mut floor).unwrap();
            let owner = room.objects.iter().find(|o| o.code == code).unwrap();
            assert!(owner.opened && !owner.interactive && !owner.has_loot());
            let names: Vec<_> = floor.iter().map(|d| d.id.as_str()).collect();
            assert_eq!(names, if status == 2. { group.as_slice() } else { &[] });
        }
    }
}

#[test]
#[ignore = "requires compiled gameplay.rrpack"]
fn flash_carries_unmarked_deliveries_once_from_a_visited_land() {
    let mut save = campaign();
    let SaveData {
        catalog,
        data,
        atlas,
    } = resources();
    let nio = || atlas.region("nio", &default(), None).unwrap();
    let (mut journey, entry) = Journey::enter(nio(), None).unwrap();
    let at = [1, 0, 1];
    let mut rng = fastrand::Rng::with_seed(5);
    let mut floor = Vec::new();
    // Two magazines, a bottle and an ordinary motor share this room.
    for source in &mut journey.land.region.rooms.get_mut(&at).unwrap().objects {
        if !source.is_loot_container() || source.contents.is_empty() {
            continue;
        }
        source.opened = true;
        source.interactive = false;
        source.clear_security();
        let center = source.center.into();
        for spec in source.take_loot().0 {
            if spec.id == "col2" {
                floor.push((at, Drop::discarded(spec.clone(), center, &mut rng)));
            }
            floor.push((at, Drop::spill(spec, center, &mut rng)));
        }
    }
    let past = JourneySave::from_flash(&nio(), journey, entry, floor).unwrap();
    save.memory.visited.insert("nio".into(), past);
    let item = |name| catalog.find(GoodKind::Item, name, 0).unwrap();
    let mut bag = Inventory::default();
    bag.add_stack(item("col2"), 1);
    save.inventory = bag.snapshot(catalog);
    let imported = flash_copy(&flash_copy(&save));
    let loaded = imported.inventory.restore(catalog, data).unwrap();
    assert_eq!(loaded.quantity(item("col2")), 3);
    assert_eq!(loaded.quantity(item("alc2")), 1);
    assert_eq!(loaded.quantity(item("motor")), 0);
    assert!(imported.memory.objectives.counts.is_empty());
    let original = save.inventory.restore(catalog, data).unwrap();
    assert_eq!(original.quantity(item("col2")), 1);
}

#[test]
#[ignore = "requires compiled gameplay.rrpack"]
fn flash_keeps_disarmed_weapon_traps_out_of_play() {
    let mut save = campaign();
    let SaveData {
        catalog,
        data,
        atlas,
    } = resources();
    let hq = || atlas.region("hql", &default(), None).unwrap();
    let (mut journey, entry) = Journey::enter(hq(), None).unwrap();
    let at = [3, 0, 0];
    let objects = &mut journey.land.region.rooms.get_mut(&at).unwrap().objects;
    let [gun, rack, plate] = ["damshot", "damgren", "trigplate"]
        .map(|id| objects.iter().position(|o| o.id == id).unwrap());
    for i in [gun, rack] {
        assert!(objects[i].hp > 0.);
        objects[i].enabled = false;
        objects[i].interactive = false;
        objects[i].take_loot();
    }
    objects[plate].interactive = false;
    save.world = JourneySave::snapshot_on_entry(&hq(), &journey, &entry, &default()).unwrap();
    let imported = flash_copy(&save);
    let (loaded, ..) = imported.world.restore(hq(), catalog, data).unwrap();
    let objects = &loaded.land.region.rooms[&at].objects;
    for i in [gun, rack] {
        assert!(!objects[i].enabled && !objects[i].interactive && objects[i].hp == 0.);
    }
    assert!(objects[plate].enabled && !objects[plate].interactive && objects[plate].hp > 0.);
}

#[test]
#[ignore = "requires compiled gameplay.rrpack"]
fn workshop_preserves_a_closed_switch_and_an_unlocked_passage() {
    let mut save = campaign();
    let SaveData {
        catalog,
        data,
        atlas,
    } = resources();
    let workshop = || atlas.region("workshop", &default(), None).unwrap();
    let (mut journey, mut room) = Journey::enter(workshop(), None).unwrap();
    assert_eq!(room.electro_damage(), 0.);
    let panel = room
        .objects
        .iter_mut()
        .find(|o| o.uid == "elpanel1")
        .unwrap();
    assert!(panel.opened);
    panel.opened = false;
    let door = journey
        .land
        .region
        .rooms
        .get_mut(&[1, 2, 0])
        .unwrap()
        .objects
        .iter_mut()
        .find(|o| o.uid == "door1b")
        .unwrap();
    assert!(door.lock.level > 0);
    door.remote_unlock(None, &mut World::new().commands());
    save.world = JourneySave::snapshot_on_entry(&workshop(), &journey, &room, &default()).unwrap();
    let (restored, room, ..) = flash_copy(&save)
        .world
        .restore(workshop(), catalog, data)
        .unwrap();
    assert_eq!(room.electro_damage(), 100.);
    assert!(
        restored.land.region.rooms[&[1, 2, 0]]
            .objects
            .iter()
            .any(|o| o.uid == "door1b" && o.lock.level == 0)
    );
}

#[test]
#[ignore = "requires compiled gameplay.rrpack"]
fn flash_keeps_camp_challenge_locks_and_claims_without_the_interior() {
    let mut save = campaign();
    let SaveData {
        catalog,
        data,
        atlas,
    } = resources();
    let camp = atlas.region(Journey::HOME, &default(), None).unwrap();
    let (&arena, inner) = camp
        .rooms
        .iter()
        .find(|(_, r)| r.trial.as_ref().is_some_and(|t| t.id == "bossraider1"))
        .unwrap();
    let lobby = camp.trial_origins[&arena];
    let door = camp.rooms[&lobby]
        .objects
        .iter()
        .position(|o| o.kind == Kind::Trial && o.label == "bossraider1")
        .unwrap();
    let key = &camp.rooms[&lobby].objects[door].code;
    let boss = inner.trial.as_ref().unwrap().goals[0];
    let prize = inner
        .objects
        .iter()
        .position(|o| o.prize && o.kind == Kind::Container)
        .unwrap();
    save.world.triggers.insert("prob_bossraider1".into());
    let bytes = encode(&save, catalog, data, atlas).unwrap();
    let mut root = amf::decode(&bytes).unwrap();
    let mut game = root.get("game").clone();
    let mut objects = game.get("objs").clone();
    assert!(matches!(objects.get(&inner.objects[prize].code), V::Null));
    // An unlocked lobby door is persistent. Ignore any object record
    // that happens to match an enemy in the newly built challenge.
    let mut unlocked = objects.get(key).clone();
    assert!(unlocked.get("lock").yes());
    unlocked.put("lock", RELEASED);
    objects.put(key, unlocked);
    let mut dead = V::object();
    dead.put("dead", true);
    objects.put(&inner.objects[boss].code, dead);
    game.put("objs", objects);
    root.put("game", game);
    let imported = import(&root.encode(), catalog, data, atlas).unwrap();
    let state = resources().prepare(imported).unwrap();
    let rooms = &state.journey.land.region.rooms;
    assert_eq!(rooms[&lobby].objects[door].lock.level, 0);
    assert!(rooms[&arena].objects[boss].hp > 0.);
    assert!(!rooms[&arena].objects[prize].has_loot());
    assert!(
        state
            .journey
            .campaign
            .read()
            .triggers
            .contains("prob_bossraider1")
    );
}

#[test]
#[ignore = "requires compiled gameplay.rrpack"]
fn flash_campaign_roundtrip() {
    let SaveData {
        catalog: c,
        data: d,
        atlas,
    } = resources();
    for ending in [false, true] {
        let mut original =
            debug::fixture(crate::content::test_game(), resources(), ending).unwrap();
        original.campaign.armor = Some("chitin".into());
        original.character.progress.perks.insert("dead".into(), 300);
        original.memory.notes = vec!["helpControl".into(), "helpGl1".into()];
        original.world.triggers.insert("book=3".into());
        original.world.triggers.insert("lp_item".into());
        original.growth.defeats = BTreeMap::from([("phoenix".into(), 0), ("raider1".into(), 12)]);
        if !ending {
            original.memory.routes.stages =
                BTreeMap::from([("random_plant".into(), 2), ("random_sewer".into(), 0)]);
            original.memory.routes.expedition = Some("random_plant".into());
            original.world.triggers.insert("prob_scorpions".into());
            for q in &d.quests {
                for s in q.stages.iter().filter(|s| s.tracks_count() && s.count > 1) {
                    original.world.triggers.insert(q.id.clone());
                    original
                        .memory
                        .objectives
                        .counts
                        .insert(s.completion(), s.count - 1);
                }
            }
        }
        original.growth.pets = Companions {
            selected: Some(Follower::Owl),
            owl: 0.75,
        };
        let bytes = encode(&original, c, d, atlas).unwrap();
        let restored = import(&bytes, c, d, atlas).unwrap();
        assert_eq!(restored.character.progress.perk("dead"), 300);
        assert!(matches!(restored.growth.pets.selected, Some(Follower::Owl)));
        assert_eq!(restored.growth.pets.owl, 0.75);
        assert_eq!(restored.world.region, Journey::HOME);
        assert_eq!(restored.memory.routes.stages, original.memory.routes.stages);
        if ending {
            assert!(restored.memory.routes.runs.contains_key("stable_pi_atk"));
        } else {
            assert_eq!(
                restored.memory.routes.expedition.as_deref(),
                Some("random_plant")
            );
            for id in original.memory.routes.stages.keys() {
                assert!(!restored.memory.routes.runs.contains_key(id));
                assert!(!restored.memory.visited.contains_key(id));
            }
        }
        assert_eq!(restored.memory.notes, original.memory.notes);
        assert_eq!(restored.growth.defeats, original.growth.defeats);
        assert_eq!(
            restored.memory.objectives.counts,
            original.memory.objectives.counts
        );
        assert_eq!(
            restored.memory.objectives.reputation,
            original.memory.objectives.reputation
        );
        for k in &original.world.triggers {
            assert!(restored.world.triggers.contains(k), "lost {k}");
        }
        assert_eq!(restored.campaign.armor, original.campaign.armor);
        let loaded = resources().prepare(restored).unwrap().journey;
        assert_eq!(loaded.campaign.read().book_drops["book"], 3);
        assert_eq!(loaded.campaign.read().book_drops["lp_item"], 1);
        if ending {
            assert_eq!(travel::encounter("stable_pi", &loaded), "stable_pi_atk");
        }
    }
}
