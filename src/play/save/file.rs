//! Framed Postcard. A failed write must leave the previous slot usable.
use super::{Save, SaveData, VerifiedVisits, platform};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) struct SaveNames {
    pub(super) native: String,
    pub(super) flash: String,
}

impl SaveNames {
    pub(super) fn new(name: &str, level: u32) -> Self {
        // Imported character names need not be valid Windows file names.
        // Leave room for the suffix even when every scalar uses two UTF-16 units.
        let clean: String = name
            .trim()
            .chars()
            .take((255 - "-Lv4294967295.rrsav".len()) / 2)
            .map(|c| {
                if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let name = clean.trim_matches([' ', '.']);
        let name = if name.is_empty() { "Remains" } else { name };
        Self {
            native: format!("{name}-Lv{level}.rrsav"),
            flash: format!("{name}({level}).sav"),
        }
    }
}

pub(super) fn with_extension(mut path: PathBuf, save_filter: Option<u32>) -> io::Result<PathBuf> {
    if let Some(filter) = save_filter
        && path.extension().is_none_or(|ext| ext.is_empty())
    {
        path.set_extension(if filter == 2 { "sav" } else { "rrsav" });
    }
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rrsav") || ext.eq_ignore_ascii_case("sav"))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(path)
}

// Patch releases share the same Postcard layout.
const FORMAT: &[u8] = concat!(
    "RRSAV",
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR")
)
.as_bytes();
pub(super) const MAX_BYTES: u64 = 16 * 1024 * 1024;

pub(super) fn read(path: &Path) -> io::Result<Save> {
    decode(&platform::read_bytes(path)?)
}

fn decode(bytes: &[u8]) -> io::Result<Save> {
    let truncated = || io::Error::new(io::ErrorKind::InvalidData, "incomplete save header");
    let body = bytes
        .strip_prefix(FORMAT)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unsupported save format"))?;
    let (crc, data) = body.split_first_chunk::<4>().ok_or_else(truncated)?;
    if crc32fast::hash(data) != u32::from_le_bytes(*crc) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "save checksum mismatch",
        ));
    }
    decode_record(data)
}

fn decode_record(data: &[u8]) -> io::Result<Save> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid or incompatible save");
    let (mut save, tail) = postcard::take_from_bytes::<Save>(data).map_err(|_| invalid())?;
    if !tail.is_empty() || !save.campaign.valid() || !(0.0..=1.0).contains(&save.growth.pets.owl) {
        return Err(invalid());
    }
    // Restore the correct XP scale before validating character progress.
    save.character.progress.rules = save.campaign.rules;
    Ok(save)
}

pub(super) fn write(
    path: &Path,
    save: &Save,
    slot: Option<(usize, &mut VerifiedVisits)>,
    resources: SaveData<'_>,
) -> io::Result<()> {
    let data = postcard::to_allocvec(save).map_err(io::Error::other)?;
    if (FORMAT.len() + size_of::<u32>() + data.len()) as u64 > MAX_BYTES {
        return Err(io::Error::other("save too large"));
    }
    // Check the actual wire representation: in-session room changes are
    // deliberately absent on disk. A memorial must still be publishable.
    if !save.campaign.dead {
        let record = decode_record(&data)?;
        resources
            .prepare(record)
            .map_err(|error| io::Error::other(format!("save verification: {error}")))?;
    }
    let crc = crc32fast::hash(&data).to_le_bytes();
    let chunks: &[&[u8]] = &[FORMAT, &crc, &data];
    if let Some((index, verified)) = slot {
        return platform::publish(path, index, chunks, |previous| {
            verified_backup(previous, index, resources, verified)
        });
    }
    platform::replace(path, chunks).map_err(|e| io::Error::new(e.kind(), format!("publish: {e}")))
}

fn verified_backup(
    previous: &[u8],
    index: usize,
    resources: SaveData<'_>,
    verified: &mut VerifiedVisits,
) -> bool {
    let good = decode(previous).is_ok_and(|old| {
        old.campaign
            .rules
            .hardcore
            .is_none_or(|i| usize::from(i) == index)
            && resources.verify_backup(old, verified)
    });
    if !good {
        super::recovery::warn(format_args!(
            "slot-{index:02}: archived previous contents separately, kept last verified backup"
        ));
    }
    good
}

#[test]
#[ignore = "requires compiled gameplay data"]
fn single_life_backup_recovers_corruption_but_cannot_replace_a_memorial() {
    use super::Storage;

    let build = Path::new(env!("CARGO_MANIFEST_DIR")).join(".build");
    let mut save = super::debug::campaign();
    let resources = super::debug::resources();
    let mut store = Storage::new(build.join("temp/tests/memorial"), save.world.region.clone());
    let slot = store.path(3);
    let backup = store.folder.join("backup/slot-03.rrsav");
    save.campaign.name = "远行".into();
    save.campaign.rules.debug = false;
    save.campaign.rules.hardcore = Some(3);
    write(&slot, &save, None, resources).unwrap();
    write(&slot, &save, Some((3, &mut store.verified)), resources).unwrap();
    let good = std::fs::read(&backup).unwrap();
    let (series, _) = env!("CARGO_PKG_VERSION").rsplit_once('.').unwrap();
    let magic = format!("RRSAV{series}");
    let body = good.strip_prefix(magic.as_bytes()).unwrap();
    assert_eq!(&body[..4], &crc32fast::hash(&body[4..]).to_le_bytes());
    let mut previous_format = good.clone();
    previous_format[FORMAT.len() - 1] ^= 1;
    assert!(decode(&previous_format).is_err());
    assert!(store.read(&backup, None, resources).is_err());

    // A correct CRC cannot prove that a quest still resolves. A normal
    // write must fail before rotation. Simulate a pre-existing bad slot too.
    save.memory.objectives.counts.insert("unmapped".into(), 1);
    assert!(write(&slot, &save, Some((3, &mut store.verified)), resources).is_err());
    assert_eq!(std::fs::read(&slot).unwrap(), good);
    let bad = postcard::to_allocvec(&save).unwrap();
    platform::replace(&slot, &[FORMAT, &crc32fast::hash(&bad).to_le_bytes(), &bad]).unwrap();
    assert!(store.read(&backup, None, resources).is_ok());
    save.memory.objectives.counts.remove("unmapped");
    save.campaign.dead = true;
    write(&slot, &save, Some((3, &mut store.verified)), resources).unwrap();
    assert_eq!(std::fs::read(&backup).unwrap(), good);

    let record = store.read(&slot, None, resources).unwrap();
    assert!(record.campaign.dead);
    assert_eq!(record.campaign.name, "远行");
    assert!(store.read(&backup, None, resources).is_err());
    std::fs::write(&slot, b"truncated").unwrap();
    let recovered = store.read(&backup, None, resources).unwrap();
    assert!(!recovered.campaign.dead);
    assert_eq!(recovered.campaign.rules.hardcore, Some(3));
}

#[test]
fn unspent_orb_and_quest_points_survive_character_restore() {
    use super::Character;
    use crate::{pip_data::PipData, play::Vitals, progression::SKILL_POINTS};

    let data = PipData::default();
    let mut stats = Vitals::new(data.physiology);
    stats.progress.gain(5000);
    stats.progress.grant_skill_points(6);
    let bytes = postcard::to_allocvec(&Character::snapshot(&stats)).unwrap();
    let record: Character = postcard::from_bytes(&bytes).unwrap();
    let mut restored = record.restore(&data).unwrap().progress;
    assert_eq!(restored.level, 2);
    assert_eq!(restored.skill_points, SKILL_POINTS + 6);
    restored.skill_points = i32::MAX as u32 - 1;
    assert_eq!(restored.grant_skill_points(2), 1);
    restored.gain(10000);
    assert_eq!(restored.skill_points, i32::MAX as u32);
    assert!(restored.valid(&data.progression));
}

#[test]
#[ignore = "requires compiled region packs"]
fn installed_routes_roundtrip_on_entry() {
    use super::*;
    let mut campaign = debug::campaign();
    let resources = debug::resources();
    let SaveData {
        atlas,
        data: pip,
        catalog,
    } = resources;
    // Random floors can be revisited in the same session. The other regions
    // must also pass disk reconstruction, including every inactive room.
    let mut verify = |name: &str, stage: u8, seed: u64| -> Result<(), String> {
        fastrand::seed(seed);
        let mut runs = BTreeMap::new();
        let mut plan = None;
        if let Some(book) = atlas.1.get(name) {
            let mut run = book.start(15, stage);
            run.seed = seed;
            if atlas.random_floor(name) {
                plan = Some(book.draw_trials(&run, &default()));
            } else {
                assert!(book.templates.iter().all(|t| t.room.trial.is_none()));
            }
            runs.insert(name.to_owned(), run);
        }
        let base = || atlas.region(name, &runs, plan.as_ref());
        let (journey, here) = Journey::enter(base()?, None)?;
        let mut sight = vision::Vision::default();
        sight.enter(
            &here,
            journey.scene.at,
            &Player::new(here.spawn_point().unwrap()),
        );
        let snapshot = JourneySave::snapshot_on_entry(&base()?, &journey, &here, &sight)?;
        let sample = stage == 0 && name != campaign.world.region;
        let (loaded, room, _, _) = if atlas.random_floor(name) {
            if sample {
                campaign.memory.routes.stages.insert(name.to_owned(), stage);
            }
            snapshot.resume_visit(base()?, catalog, pip)?
        } else {
            let bytes = postcard::to_allocvec(&snapshot).unwrap();
            let saved: JourneySave = postcard::from_bytes(&bytes).unwrap();
            let restored = saved.restore(base()?, catalog, pip)?;
            if sample {
                campaign.memory.visited.insert(name.to_owned(), snapshot);
                campaign.memory.routes.runs.extend(runs);
            }
            restored
        };
        assert_eq!(loaded.scene.at, journey.scene.at);
        assert_eq!(room.name, here.name);
        Ok(())
    };
    for name in atlas.0.keys().chain(atlas.1.keys()) {
        let stages = atlas
            .1
            .get(name)
            .map_or(0, |b| b.layout.alternate_exit_from.unwrap_or(1));
        for stage in 0..=stages {
            let seed = if stage == 0 { 3 } else { 17 };
            assert!(
                super::recovery::clean(|| {
                    verify(name, stage, seed)
                        .unwrap_or_else(|err| panic!("{name} {stage}/{seed}: {err}"));
                    true
                }),
                "unexpected recovery on {name} {stage}/{seed}"
            );
        }
    }
    let mut verified = VerifiedVisits::new();
    let bytes = postcard::to_allocvec(&campaign).unwrap();
    for _ in 0..2 {
        assert!(resources.verify_backup(decode_record(&bytes).unwrap(), &mut verified));
        assert_eq!(verified.len(), campaign.memory.visited.len());
    }
    // A change to one checkpoint must invalidate that visit, even after a
    // successful cached pass. A repairable slot cannot displace a clean backup.
    let visit = campaign.memory.visited.values_mut().next().unwrap();
    visit.checkpoint = Some(("missing".into(), "missing".into()));
    assert!(!resources.verify_backup(campaign, &mut verified));
}

#[cfg(test)]
pub(super) fn session_world(
    atlas: super::Atlas,
    catalog: super::Catalog,
    data: super::PipData,
    save: Save,
) -> super::World {
    use super::*;
    let state = SaveData {
        atlas: &atlas,
        catalog: &catalog,
        data: &data,
    }
    .prepare(save)
    .unwrap();
    let mut world = World::new();
    spawn_room_props(
        &mut world.commands(),
        &state.room,
        &state.journey,
        &mut default(),
    );
    world.flush();
    world.insert_resource(atlas);
    world.insert_resource(catalog);
    world.insert_resource(data);
    world.insert_resource(state.journey);
    world.insert_resource(state.room);
    world.init_resource::<Time<Fixed>>();
    world.init_resource::<Time<Real>>();
    world.init_resource::<Language>();
    world.init_resource::<StoryState>();
    world.init_resource::<Messages<Loaded>>();
    journey::init_transfer(&mut world);
    world.spawn((state.player, state.bag, state.stats, state.vision));
    world.spawn_batch(state.drops);
    world
}

#[test]
#[ignore = "requires compiled trial and inventory data"]
fn saving_a_cleared_trial_collects_only_the_copy_until_departure() {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    for (field, challenge, reward, kind) in [
        ("random_stable", "doors", "cryo", GoodKind::Weapon),
        ("random_sewer", "camp", "diary", GoodKind::Item),
    ] {
        let (game, catalog, _, atlas) = debug::staged_data();
        let book = &atlas.1[field];
        let mut run = book.start(12, 2);
        run.seed = 17;
        let plan = BTreeMap::from([([3, 0], challenge.into())]);
        let base = book.build_with_trials(&run, &plan).unwrap();
        let at = [3, 0, 3];
        let (journey, room) = Journey::enter(base, Some(at)).unwrap();
        let goal = room.trial.as_ref().unwrap().goals[0];
        let exit = room.objects.iter().position(|o| o.uid == "begin").unwrap();
        let id = catalog.find(kind, reward, 0).unwrap();
        let mut world = trials::trial_world(game, room, journey);
        world.insert_resource(atlas);
        world.init_resource::<Messages<LevelUp>>();
        world.init_resource::<Language>();
        world.init_resource::<Messages<Loaded>>();
        journey::init_transfer(&mut world);
        let actor = world
            .query_filtered::<Entity, With<Player>>()
            .single(&world)
            .unwrap();
        world
            .entity_mut(actor)
            .insert((Position(Vec2::ZERO), Collider::rectangle(1., 1.)));
        let owned = |bag: &Inventory| bag.quantity(id) > 0 || bag.durability(id).is_some();
        interaction::activate_trial_object(&mut world, goal);
        world.run_system_once(events::resolve).unwrap();
        assert!(world.resource::<Room>().cleared_trial());
        // The cryo comes with ammunition. The vault is already full and
        // the spray can occupies the hand even though no gun is selected.
        let ammo = catalog.find(GoodKind::Item, "pcryo", 0).unwrap();
        if reward == "cryo" {
            let paint = catalog.find(GoodKind::Item, "p_red", 0).unwrap();
            let mut bag = world.get_mut::<Inventory>(actor).unwrap();
            bag.take(&catalog, paint, default()).unwrap();
            bag.equip_paint(paint);
            bag.finish_switch();
            bag.add_stack(ammo, u32::MAX);
            bag.set_stored(ammo, u32::MAX);
        }
        let check_payout = |bag: &Inventory| {
            assert!(owned(bag));
            if reward == "cryo" {
                assert_eq!(bag.selected(), None);
                assert_eq!(bag.quantity(ammo), 0);
                assert_eq!(bag.stored(ammo), i32::MAX as u32);
            }
        };
        let mut storage = Storage::new(".build/temp/tests/claims".into(), field.into());
        let mut state = bevy::ecs::system::SystemState::<Session>::new(&mut world);
        let disk = {
            let session = state.get_mut(&mut world).unwrap();
            let save = session.snapshot(&storage).unwrap();
            let bytes = flash::encode(&save, &catalog, &session.data, &session.atlas).unwrap();
            let imported = flash::import(&bytes, &catalog, &session.data, &session.atlas).unwrap();
            let imported = session.resources().prepare(imported).unwrap();
            assert!(owned(&imported.bag));
            assert!(!owned(&session.actor.1));
            save
        };
        // A pickup during a map fade must not start a dialogue in a scene
        // which is being discarded. A refused transfer leaves it collectible.
        if reward == "diary" {
            world.resource_mut::<Journey>().land.travel =
                Some((Journey::HOME.into(), LandEntry::ReturnRune));
            interaction::take_trial_drop(&mut world, reward);
            assert!(!owned(world.get::<Inventory>(actor).unwrap()));
            world.resource_mut::<Journey>().land.travel = None;

            // A manual pickup can still be in flight when an injury sends
            // the player home, before the blackout queues the transfer.
            let mut stats = world.get_mut::<Vitals>(actor).unwrap();
            stats.medical = true;
            stats.apply_injury(10_000., 7);
            assert!(stats.emergency());
            interaction::take_trial_drop(&mut world, reward);
            assert!(!owned(world.get::<Inventory>(actor).unwrap()));
            world.get_mut::<Vitals>(actor).unwrap().resurrect();
        }
        interaction::activate_trial_object(&mut world, exit);
        world.run_system_once(journey::cross).unwrap();
        assert_ne!(world.resource::<Journey>().scene.at, at);
        check_payout(world.get::<Inventory>(actor).unwrap());

        let mut restore = bevy::ecs::system::SystemState::<(Session, Commands)>::new(&mut world);
        let (mut session, mut commands) = restore.get_mut(&mut world).unwrap();
        session.restore(&mut commands, &mut storage, disk).unwrap();
        restore.apply(&mut world);
        check_payout(world.query::<&Inventory>().single(&world).unwrap());
        let requests = world.resource::<Messages<StoryRequest>>();
        let scripts = requests
            .get_cursor()
            .read(requests)
            .filter(
                |r| matches!(r, StoryRequest::Script { id, .. } if id == "random_sewer/take/diary"),
            )
            .count();
        assert_eq!(scripts, usize::from(reward == "diary"));
    }
}

#[test]
#[ignore = "requires compiled gameplay data"]
fn random_floor_returns_to_camp_only_on_disk() {
    use super::*;
    use crate::room::LootSpec;
    use bevy::ecs::system::RunSystemOnce;

    const FIELD: &str = "random_plant";
    let (mut save, catalog, data, atlas) = debug::staged_fixture();
    save.memory.routes.stages.insert(FIELD.into(), 2);
    save.memory.routes.expedition = Some(FIELD.into());
    let mut world = session_world(atlas, catalog, data, save);
    let leave_stack = |world: &mut World, count| {
        let spec = LootSpec::item(world.resource(), "potHP", count);
        let feet = world.resource::<Room>().spawn_point().unwrap();
        world.spawn(Drop::discarded(
            spec,
            feet,
            &mut fastrand::Rng::with_seed(3),
        ));
    };
    let checkpoint = |world: &mut World, id: &str| {
        world.resource_mut::<Journey>().land.travel = Some((id.into(), LandEntry::Checkpoint));
        world.run_system_once(travel).unwrap();
        assert_eq!(world.resource::<Room>().region, id);
    };
    leave_stack(&mut world, 27);
    fastrand::seed(17);
    checkpoint(&mut world, FIELD);
    leave_stack(&mut world, 39);
    let seed = {
        let mut journey = world.resource_mut::<Journey>();
        let mut campaign = journey.campaign.write();
        campaign.triggers.insert("prob_buttons1".into());
        campaign.triggers.insert(format!("refill/{FIELD}"));
        let run = campaign.runs.get_mut(FIELD).unwrap();
        assert_eq!(run.stage, 2);
        run.cleared = true;
        run.seed
    };

    // The same slot must restore the camp whether the expedition was active
    // or parked when it was written. Saving must leave the live floor intact.
    let check_slot = |world: &mut World| {
        let mut system = bevy::ecs::system::SystemState::<Session>::new(world);
        let session = system.get_mut(world).unwrap();
        let storage = Storage::new(
            ".build/temp/tests/random-floor".into(),
            session.room.region.clone(),
        );
        let save = session.snapshot(&storage).unwrap();
        write(&storage.path(0), &save, None, session.resources()).unwrap();
        let saved = read(&storage.path(0)).unwrap();
        assert_eq!(saved.world.region, Journey::HOME);
        assert!(saved.memory.routes.runs.is_empty());
        let loaded = session.resources().prepare(saved).unwrap();
        let campaign = loaded.journey.campaign.read();
        assert_eq!(campaign.expedition.as_deref(), Some(FIELD));
        assert!(campaign.visited_land(FIELD));
        assert_eq!(campaign.unlocked_stage(FIELD), Some(3));
        assert!(campaign.triggers.contains("prob_buttons1"));
        assert!(!campaign.triggers.contains(&format!("refill/{FIELD}")));
        let has_stack = |count| {
            loaded
                .drops
                .iter()
                .any(|d| d.id == "potHP" && d.count == count)
        };
        assert!(has_stack(27));
        assert!(!has_stack(39));
    };
    check_slot(&mut world);
    checkpoint(&mut world, Journey::HOME);
    check_slot(&mut world);
    checkpoint(&mut world, FIELD);
    {
        let campaign = world.resource::<Journey>().campaign.read();
        assert_eq!(campaign.runs[FIELD].seed, seed);
        assert_eq!(campaign.runs[FIELD].stage, 2);
        assert!(campaign.triggers.contains(&format!("refill/{FIELD}")));
    }
    assert!(
        world
            .query::<&Drop>()
            .iter(&world)
            .any(|d| d.id == "potHP" && d.count == 39)
    );
}

#[test]
#[ignore = "requires compiled gameplay data"]
fn failed_encounter_exit_keeps_the_detour_available_for_retry() {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    let (save, catalog, data, atlas) = debug::staged_fixture();
    let mut world = session_world(atlas, catalog, data, save);
    let enter = |world: &mut World, via| {
        world.resource_mut::<Journey>().land.travel = Some(("random_encl".into(), via));
        world.run_system_once(travel).unwrap();
    };
    enter(&mut world, LandEntry::WorldMap);
    assert_eq!(world.resource::<Room>().region, "post");

    let exit = LandEntry::Encounter {
        flag: "encounter_post".into(),
        passed: true,
    };
    let destination = world
        .resource_mut::<Atlas>()
        .1
        .remove("random_encl")
        .unwrap();
    enter(&mut world, exit.clone());
    let journey = world.resource::<Journey>();
    assert_eq!(travel::encounter("random_encl", journey), "post");
    assert!(!journey.campaign.read().triggers.contains("passed_post"));

    world
        .resource_mut::<Atlas>()
        .1
        .insert("random_encl".into(), destination);
    enter(&mut world, exit);
    assert_eq!(world.resource::<Room>().region, "random_encl");
    let journey = world.resource::<Journey>();
    assert_eq!(travel::encounter("random_encl", journey), "random_encl");
    assert!(journey.campaign.read().triggers.contains("passed_post"));
}

#[test]
#[ignore = "requires compiled gameplay data"]
fn map_travel_keeps_base_loot_and_releases_abandoned_floor_rolls() {
    use super::*;
    use crate::room::LootSpec;
    use bevy::ecs::system::RunSystemOnce;

    const BASE: &str = "stable_pi";
    const FIELD: &str = "random_plant";
    const BOOK: &str = "book_cm";
    let (mut save, catalog, data, atlas) = debug::staged_fixture();
    save.world.triggers.insert(BOOK.into());
    let mut world = session_world(atlas, catalog, data, save);
    let enter = |world: &mut World, id: &str, via| {
        world.resource_mut::<Journey>().land.travel = Some((id.into(), via));
        world.run_system_once(travel).unwrap();
        assert_eq!(world.resource::<Room>().region, id);
    };
    let leave_book = |world: &mut World| {
        let spec = LootSpec::test_item(BOOK, world.resource::<PipData>().pickup_sizes[BOOK]);
        let feet = world.resource::<Room>().spawn_point().unwrap();
        let mut book = Drop::spill(spec, feet, &mut fastrand::Rng::with_seed(3));
        book.origin = crate::room::LootOrigin::Limited(BOOK.into());
        world.spawn(book);
        *world
            .resource_mut::<Journey>()
            .campaign
            .write()
            .book_drops
            .get_mut(BOOK)
            .unwrap() += 1;
    };

    fastrand::seed(17);
    enter(&mut world, BASE, LandEntry::WorldMap);
    leave_book(&mut world);
    enter(&mut world, FIELD, LandEntry::WorldMap);
    leave_book(&mut world);
    world
        .resource_mut::<Journey>()
        .campaign
        .write()
        .runs
        .get_mut(FIELD)
        .unwrap()
        .cleared = true;
    enter(&mut world, FIELD, LandEntry::NextFloor);
    // The collected book and the one parked in the base are still reserved.
    assert_eq!(
        world.resource::<Journey>().campaign.read().book_drops[BOOK],
        2
    );
    leave_book(&mut world);
    enter(&mut world, BASE, LandEntry::WorldMap);
    assert!(world.query::<&Drop>().iter(&world).any(|d| d.id == BOOK));
    assert_eq!(
        world.resource::<Journey>().campaign.read().book_drops[BOOK],
        3
    );
    enter(&mut world, FIELD, LandEntry::WorldMap);
    assert_eq!(
        world.resource::<Journey>().campaign.read().book_drops[BOOK],
        2
    );
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled gameplay data, optionally RRSAVE_SAMPLE"]
fn native_checkpoint_can_be_saved_and_exported_after_recovery() {
    use super::*;
    let (record, catalog, data, atlas) = match std::env::var_os("RRSAVE_SAMPLE") {
        Some(path) => {
            let (_, catalog, data, atlas) = debug::staged_data();
            (read(Path::new(&path)).unwrap(), catalog, data, atlas)
        }
        None => debug::staged_fixture(),
    };
    let mut world = session_world(atlas, catalog, data, record);
    let mut system = bevy::ecs::system::SystemState::<Session>::new(&mut world);
    let session = system.get_mut(&mut world).unwrap();
    let resources = session.resources();
    let path = Path::new(".build/temp/tests/checkpoint.rrsav");
    let mut storage = Storage::new(path.with_extension("slots"), session.room.region.clone());
    let record = session.snapshot(&storage).unwrap();
    let flash_path = path.with_extension("sav");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    for existing in [path, &flash_path] {
        std::fs::write(existing, b"previous file").unwrap();
    }
    write(path, &record, None, resources).unwrap();
    let saved = read(path).unwrap();
    flash::export(
        &flash_path,
        &saved,
        resources.catalog,
        resources.data,
        resources.atlas,
    )
    .unwrap();
    flash::import(
        &std::fs::read(&flash_path).unwrap(),
        resources.catalog,
        resources.data,
        resources.atlas,
    )
    .unwrap();
    assert!(resources.verify_backup(saved, &mut default()));
    let slot = storage.path(0);
    for with_backup in [false, true, true] {
        let backup = with_backup.then_some((0, &mut storage.verified));
        write(&slot, &record, backup, resources).unwrap();
    }
    assert_eq!(
        storage.verified.len(),
        session.journey.campaign.read().visited.len()
    );
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled gameplay data"]
fn permanent_items_survive_save_roundtrip() {
    use super::*;
    use crate::catalog::Kind;
    let mut save = debug::campaign();
    let SaveData {
        catalog, data: pip, ..
    } = debug::resources();
    let mut bag = save.inventory.restore(catalog, pip).unwrap();
    let mut stats = save.character.restore(pip).unwrap();
    let magic = stats.max_magic_health;
    for name in ["potHP", "potMP"] {
        let id = catalog.find(Kind::Item, name, 0).unwrap();
        bag.take(catalog, id, default()).unwrap();
        stats.consume(&mut bag, catalog, pip, id, false).unwrap();
    }
    let card = catalog.find(Kind::Item, "card3", 0).unwrap();
    bag.take(catalog, card, default()).unwrap();
    stats.consume(&mut bag, catalog, pip, card, false).unwrap();
    let hard_hp = stats.max_health;
    let armor = catalog.find(Kind::Armor, "kombu", 0).unwrap();
    assert!(bag.upgrade_armor(armor));
    save.character = Character::snapshot(&stats);
    save.inventory = bag.snapshot(catalog);
    save.campaign.difficulty = stats.difficulty;
    save.growth.armor = bag.armor_upgrades(catalog);
    save.growth.addictions.insert("post_mint".into(), 251);
    save.growth.pets = super::Companions {
        selected: Some(super::Follower::Owl),
        owl: 0.375,
    };
    let saved = decode_record(&postcard::to_allocvec(&save).unwrap()).unwrap();
    assert_eq!(saved.growth.addictions["post_mint"], 251);
    assert_eq!(saved.growth.pets.owl, 0.375);
    assert!(matches!(
        saved.growth.pets.selected,
        Some(super::Follower::Owl)
    ));
    let Prepared { stats, bag, .. } = debug::resources().prepare(saved).unwrap();
    assert_eq!(bag.armor_level(armor), 1);
    assert_eq!(stats.difficulty, 3);
    assert_eq!(
        (stats.max_health, stats.max_magic_health),
        (hard_hp, magic + 20.)
    );
}
