//! Build an independent fixture for inspecting the installed content.
//! Use ordinary inventory links, character validation and room snapshots.
use super::*;
use crate::catalog::Role;
use std::{error::Error, path::Path};

fn supplies(
    catalog: &Catalog,
    data: &PipData,
    story: &crate::story::data::Programs,
) -> Result<Inventory, String> {
    // stage_story names the authored item events <land>/take/<item>.
    // Some plot objects double as ordinary tools or artifacts.
    let story_items: std::collections::BTreeSet<_> = story
        .scripts
        .keys()
        .filter_map(|name| name.split_once("/take/").map(|(_, item)| item))
        .collect();
    let mut bag = Inventory::new_game(catalog, true);
    for (id, def) in catalog.entries() {
        // Equipment can have several variants. The same pickup path as in
        // play keeps the highest variant and resolves throwable/spell links.
        if def.alicorn_only
            || matches!(def.role, Role::Internal | Role::Spell)
            || story_items.contains(def.name.as_ref())
        {
            continue;
        }
        // Item.L_EXPL supplies thrown gear via its stack. Raw models
        // without a player action also include NPC-only attacks.
        if def.role == Role::Equipment
            && !data.ranged.contains_key(def.name.as_ref())
            && !data.swings.contains_key(def.name.as_ref())
        {
            continue;
        }
        let Some(item) = data
            .entries
            .get(&def.role.kind())
            .and_then(|rows| rows.get(def.name.as_ref()))
        else {
            continue;
        };
        let count = match item.category.as_str() {
            // Keep quest keys, plot objects and reports available to earn.
            "key" | "spec" | "note" => continue,
            "money" => 100_000,
            "a" => 1_000,
            "spell" | "scheme" | "art" | "instr" | "impl" | "paint" => 1,
            _ if def.role.kind() == GoodKind::Item => 25,
            _ => 1,
        };
        bag.take_drop(catalog, id, count, 1., Duration::ZERO, default())
            .map_err(|why| format!("debug item {}: {why:?}", def.name))?;
    }
    bag.expire_marks(Duration::from_secs(3600));
    Ok(bag)
}

pub(super) fn fixture(
    game: &Pack,
    resources: SaveData<'_>,
    ending: bool,
) -> Result<Save, Box<dyn Error>> {
    let SaveData {
        atlas,
        catalog,
        data,
    } = resources;
    // Match the highest recommended destination without inflating every
    // procedural encounter above the content's progression curve.
    let level = data
        .destinations
        .iter()
        .map(|d| d.recommended)
        .max()
        .unwrap_or(1);
    let land = if ending {
        "stable_pi_atk"
    } else {
        Journey::HOME
    };
    let mut runs = BTreeMap::new();
    if ending {
        let book = atlas.1.get(land).ok_or("missing finale")?;
        runs.insert(land.to_owned(), book.start(level, 0));
    }
    let baseline = || {
        let mut region = atlas.region(land, &runs, None)?;
        region.scale_land(crate::progression::land_difficulty(level));
        Ok::<_, String>(region)
    };
    let mut flags = std::collections::BTreeSet::new();
    let mut reputation = 0;
    if ending {
        flags.extend(
            [
                "storm=4",
                "fin=2",
                "dial_dialStorm5",
                "storyFbattle",
                "encounter_way",
                "encounter_post",
            ]
            .map(str::to_owned),
        );
        for q in data.quests.iter().filter(|q| q.id != "storyFbattle") {
            flags.insert(q.id.clone());
            flags.insert(format!("quest/{}/done", q.id));
            for stage in &q.stages {
                flags.insert(format!("quest/{}/{}", q.id, stage.id));
            }
            reputation += q.reputation;
        }
        if reputation < 70 {
            return Err("fixture cannot reach the good ending".into());
        }
    }
    let (mut journey, room) = Journey::enter_with_triggers(baseline()?, None, &flags)?;
    {
        let mut campaign = journey.campaign.write();
        campaign.triggers.extend(flags);
        campaign.objectives.reputation = reputation;
        campaign.triggers.insert("dial_dialCalam2".into());
        campaign.triggers.insert("firstroom".into());
        journey.land.loot_level = travel::loot_level(level, &campaign.triggers);
        for destination in &data.destinations {
            if atlas.includes(&destination.id) {
                campaign
                    .triggers
                    .insert(format!("openland_{}", destination.id));
            }
        }
    }
    let (actor, _) = arrival(&journey, &room, false)?;
    let mut sight = vision::Vision::default();
    sight.enter(&room, journey.scene.at, &actor);

    let mut stats = Vitals::new(data.physiology);
    stats.name = if ending { "Ending" } else { "Debug" }.into();
    stats.medical = true;
    let p = &mut stats.progress;
    p.rules.debug = true;
    while p.level < level {
        p.gain(p.remaining().try_into()?);
    }
    p.skill_points = 0;
    p.perk_points = 0;
    for ability in &data.progression.abilities {
        if !ability.reward_only {
            let tree = if ability.perk {
                &mut p.perks
            } else {
                &mut p.skills
            };
            tree.insert(ability.id.clone(), ability.limit);
        }
    }
    stats.recalculate(data);
    let bag = supplies(catalog, data, &game.decode("story")?)?;
    let world = JourneySave::snapshot_on_entry(&baseline()?, &journey, &room, &sight)?;
    let campaign = std::mem::take(&mut *journey.campaign.write());
    Ok(Save {
        timestamp: SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64,
        played: 0,
        hud: true,
        character: Character::snapshot(&stats),
        inventory: bag.snapshot(catalog),
        world,
        campaign: Campaign::snapshot(&stats),
        growth: default(),
        memory: Memory {
            routes: Routes {
                runs: campaign.runs,
                stages: default(),
                base: campaign.base,
                expedition: campaign.expedition,
            },

            objectives: campaign.objectives,
            ..default()
        },
    })
}

/// Called by the preview packer only. The game never regenerates this file
/// or treats it as a numbered slot.
pub fn write_debug_save(
    folder: &Path,
    catalog: &Catalog,
    data: &PipData,
) -> Result<(), Box<dyn Error>> {
    let game = Pack::game(folder)?;
    let (atlas, _) = read_regions(&game)?;
    let resources = SaveData {
        atlas: &atlas,
        catalog,
        data,
    };
    let ending = fixture(&game, resources, true)?;
    let path = folder.join("ending.rrsav");
    file::write(&path, &ending, None, resources)?;
    let restored = file::read(&path)?;
    let hall = atlas.region(crate::play::debug::QUEST_HALL, &default(), None)?;
    let (hub, lobby) = Journey::enter(hall, None)?;
    arrival(&hub, &lobby, false)?;
    let mut count = 0;
    for door in lobby
        .objects
        .iter()
        .filter(|obj| obj.kind == crate::room::Kind::Trial)
    {
        let at = hub
            .land
            .region
            .trial_destination(hub.scene.at, &door.label)
            .ok_or("unlinked trial door")?;
        let room = &hub.land.region.rooms[&at];
        if !data.loot_pools.contains_key(room.loot_region()) {
            return Err(format!("missing loot region for {}", door.label).into());
        }
        hub.difficulty_at(room, at, data);
        if room.spawn_point().is_none()
            || !room
                .objects
                .iter()
                .any(|o| o.kind == crate::room::Kind::Backtrack)
        {
            return Err(format!("missing trial route {}", door.label).into());
        }
        count += 1;
    }
    if count == 0 || count != hub.land.region.trial_origins.len() {
        return Err("incomplete trial hub".into());
    }
    println!("debug_quests: {count} trial doors");
    let region = atlas
        .region(&restored.world.region, &restored.memory.routes.runs, None)?
        .for_campaign(restored.campaign.difficulty);
    let (journey, room, ..) = restored.world.restore(region, catalog, data)?;
    arrival(&journey, &room, false)?;
    if journey.trigger_value("storm") != 4 || restored.memory.objectives.reputation < 70 {
        return Err("invalid ending start".into());
    }
    let save = fixture(&game, resources, false)?;
    if !save.character.valid(data) || !save.campaign.valid() {
        return Err("invalid debug character".into());
    }
    let path = folder.join("debug.rrsav");
    file::write(&path, &save, None, resources)?;
    println!(
        "debug.rrsav: level {}, {} map destinations",
        save.character.progress.level,
        save.world
            .triggers
            .iter()
            .filter(|key| key.starts_with("openland_"))
            .count()
    );
    Ok(())
}

#[cfg(test)]
pub(super) fn resources() -> SaveData<'static> {
    static ATLAS: std::sync::LazyLock<Atlas> =
        std::sync::LazyLock::new(|| read_regions(crate::content::test_game()).unwrap().0);
    let (catalog, data) = crate::content::inventory_tables();
    SaveData {
        atlas: &ATLAS,
        catalog,
        data,
    }
}

#[cfg(test)]
pub(super) fn campaign() -> Save {
    fixture(crate::content::test_game(), resources(), false).unwrap()
}

#[cfg(test)]
pub(super) fn staged_data() -> (&'static Pack, Catalog, PipData, Atlas) {
    let game = crate::content::test_game();
    let (catalog, data) = game.test_inventory();
    let (atlas, _) = read_regions(game).unwrap();
    (game, catalog, data, atlas)
}

#[cfg(test)]
pub(super) fn staged_fixture() -> (Save, Catalog, PipData, Atlas) {
    let (game, catalog, data, atlas) = staged_data();
    let resources = SaveData {
        atlas: &atlas,
        catalog: &catalog,
        data: &data,
    };
    let save = fixture(game, resources, false).unwrap();
    (save, catalog, data, atlas)
}

#[test]
#[ignore = "requires compiled gameplay data"]
fn debug_magic_preview_matches_out_of_combat_recovery() {
    use bevy::ecs::system::RunSystemOnce;
    let (save, catalog, data, atlas) = staged_fixture();
    let camp = atlas.region(&save.world.region, &default(), None).unwrap();
    let (_, room) = Journey::enter(camp, None).unwrap();
    let mut bare = Vitals::new(data.physiology);
    bare.medical = true;
    bare.magic_health = 0.;
    bare.strain(0., 1., false);
    assert_eq!(bare.magic_health, 9.);
    bare.strain(0., 20., false);
    assert_eq!(bare.magic_health, 80.);
    bare.max_magic_health = 500.;
    assert_eq!(bare.magic_recovery_target(false), 100.);
    bare.magic_health = 120.;
    bare.strain(0., 1., false);
    assert_eq!(bare.magic_health, 120.);
    let mut stats = save.character.restore(&data).unwrap();
    save.campaign.apply(&mut stats);
    let bag = save.inventory.restore(&catalog, &data).unwrap();
    let mut world = World::new();
    world.insert_resource(room);
    world.insert_resource(data);
    world.insert_resource(catalog);
    let id = world.spawn((stats, bag)).id();
    world.run_system_once(crate::play::health::carried).unwrap();
    let mut stats = world.get_mut::<Vitals>(id).unwrap();
    let target = stats.magic_recovery_target(false);
    assert_eq!((target, stats.max_magic_health), (200., 400.));
    for (cap, target) in [(40., 20.), (1000., 500.)] {
        stats.max_magic_health = cap;
        stats.magic_health = 1.;
        assert_eq!(stats.magic_recovery_target(false), target);
        stats.strain(0., 100., false);
        assert_eq!(stats.magic_health, target);
        assert!(stats.injury_stages()[4] <= 1);
    }
    stats.max_magic_health = 400.;
    stats.magic_health = 10.;
    assert_eq!(stats.magic_recovery_target(true), 0.);
    stats.strain(0., 1., true);
    assert_eq!(stats.magic_health, 10.);
    stats.strain(0., 1., false);
    assert_eq!(stats.magic_health, 19.);
    stats.strain(0., 21., false);
    assert_eq!(stats.magic_health, target);
}

#[test]
#[ignore = "requires compiled gameplay.rrpack"]
fn trial_gallery_entry_snapshot_has_no_camp_doors() {
    let atlas = resources().atlas;
    let gallery = || {
        let mut region = atlas
            .region(crate::play::debug::QUEST_HALL, &default(), None)
            .unwrap();
        region.scale_land(100);
        region
    };
    let (journey, lobby) = Journey::enter(gallery(), None).unwrap();
    assert!(lobby.tiles.iter().all(|tile| tile.door.is_none()));
    JourneySave::snapshot_on_entry(&gallery(), &journey, &lobby, &vision::Vision::default())
        .unwrap();
}

#[test]
#[ignore = "requires compiled gameplay data"]
fn debug_save_restores_without_completing_quests() {
    let save = campaign();
    let SaveData {
        catalog,
        data,
        atlas,
    } = resources();
    let Slot::Saved(preview) = save.preview(catalog) else {
        panic!("missing debug slot preview");
    };
    for code in crate::content::LANGUAGES {
        let lang: crate::room::Language = Pack::language(crate::content::TEST_ROOT, code)
            .unwrap()
            .decode("ui")
            .unwrap();
        let (mut summary, spans) = crate::pip::save_preview(&preview, &lang);
        for (text, _) in spans {
            summary.push_str(&text);
        }
        for key in [
            "pip/level",
            "pip/diff",
            "gui/version",
            "pip/tgame",
            "pip/saved",
        ] {
            let label = format!("{}: ", lang.0[key].0);
            assert!(
                summary
                    .lines()
                    .any(|line| line.starts_with(&label) && line.len() > label.len()),
                "{code} {key}"
            );
        }
    }
    let camp = atlas.region(&save.world.region, &default(), None).unwrap();
    let mut stats = save.character.restore(data).unwrap();
    save.campaign.apply(&mut stats);
    assert!(stats.progress.rules.debug && stats.medical);
    assert!(stats.progress.level >= 30 && stats.progress.perk("selflevit") > 0);
    let bag = save.inventory.restore(catalog, data).unwrap();
    let (mut journey, mut room, ..) = save.world.restore(camp, catalog, data).unwrap();
    assert!(room.base);
    assert_eq!(
        journey.land.region.scaled_level,
        Some(crate::progression::land_difficulty(stats.progress.level))
    );
    for land in data
        .destinations
        .iter()
        .filter(|land| atlas.includes(&land.id))
    {
        assert!(
            journey
                .campaign
                .read()
                .triggers
                .contains(&format!("openland_{}", land.id))
        );
    }
    assert!(
        !journey
            .campaign
            .read()
            .triggers
            .iter()
            .any(|id| id.starts_with("prob_"))
    );

    // An unlocked map still observes the finale's travel restrictions.
    use super::MapTravel::{Available, Finale, Unavailable};
    for (flag, expected) in [
        ("fin", [Available, Available, Finale]),
        ("fin=2", [Available, Finale, Available]),
        ("fin=3", [Finale, Finale, Available]),
    ] {
        journey.campaign.write().triggers.insert(flag.into());
        let destinations = ["covert", "art", "stable_pi"];
        assert_eq!(
            destinations.map(|land| atlas.map_travel(land, Journey::HOME, &journey, data)),
            expected,
            "{flag}"
        );
        journey.campaign.write().triggers.remove(flag);
    }
    assert_eq!(atlas.map_travel("art", "grave", &journey, data), Finale);
    assert_eq!(atlas.map_travel("art", "art", &journey, data), Unavailable);

    // The lobby is unmodified. Only the player rules grant entry.
    let ordinary = Vitals::new(data.physiology);
    let lobby = *journey.land.region.trial_origins.values().next().unwrap();
    let mut floor = journey.take_floor();
    journey.arrive_at(lobby, &mut room, &mut floor).unwrap();
    let mut targets = std::collections::BTreeSet::new();
    for door in room
        .objects
        .iter()
        .filter(|o| o.kind == crate::room::Kind::Trial)
    {
        let begin = |target, player| {
            Work::begin(
                Entity::PLACEHOLDER,
                Duration::ZERO,
                target,
                &journey,
                player,
                &bag,
                catalog,
            )
        };
        assert!(begin(door, &ordinary).is_none());
        begin(door, &stats).expect("debug trial entry without key");
        let (to, _) = journey.door_entry(&room, door, Vec2::ONE).unwrap();
        assert!(
            targets.insert(to),
            "duplicate destination for {}",
            door.label
        );
        assert_eq!(
            journey.land.region.rooms[&to].trial.as_ref().unwrap().id,
            door.label
        );
    }
    let expected = journey
        .land
        .region
        .trial_origins
        .iter()
        .filter_map(|(&at, &entry)| (entry == lobby).then_some(at))
        .collect();
    assert_eq!(targets, expected);
}
