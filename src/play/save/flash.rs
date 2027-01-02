//! External save interchange. Both formats feed the same player and world restoration.
use super::*;
use crate::progression::{GrowthData, Rules};
use crate::room::{DeviceKind, Object};
use std::{collections::BTreeSet, path::Path};
pub(crate) mod amf;
use amf::Value as V;
#[path = "flash/quests.rs"]
mod tasks;

pub(super) fn matches(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("sav"))
}
pub(super) fn export(
    path: &Path,
    save: &Save,
    c: &Catalog,
    d: &PipData,
    atlas: &Atlas,
) -> Result<(), String> {
    let bytes = encode(save, c, d, atlas)?;
    platform::replace(path, &[&bytes]).map_err(|e| e.to_string())
}
const COLORS: [&str; 5] = ["cFur", "cHair", "cHair1", "cEye", "cMagic"];

// Interact.setAct retains the result in saveLock/saveMine even after it
// clears the runtime difficulty. 102 denotes a jammed lock, not a level.
const RELEASED: i32 = 101;
const JAMMED: i32 = 102;

fn import_object(
    obj: &mut Object,
    original: &Object,
    encounters: &BTreeMap<String, Object>,
    record: &V,
) -> Result<(), &'static str> {
    let fields = record.fields()?;
    if obj.kind == Kind::Area {
        // Area.save persists the switch, never the current occupant.
        if let Some(enabled) = fields.get("enabled") {
            obj.enabled = enabled.yes();
        }
        return Ok(());
    }
    if obj.kind == Kind::Bonus {
        obj.opened = record.get("sost").num() == 2.;
        return Ok(());
    }
    let variant = match record.get("tr") {
        V::Number(n) => Some(*n as u8),
        v => v.text().parse().ok(),
    };
    let weapon = if obj
        .device
        .as_ref()
        .is_some_and(|d| d.kind == DeviceKind::Pulse)
    {
        // UnitDamager stores the gun in tr, as a one-based slot or item ID.
        match variant {
            Some(slot @ 1..=5) => {
                Some(["lshot", "hunt", "assr", "dartgun", "flamer"][usize::from(slot - 1)])
            }
            _ => Some(record.get("tr").text()),
        }
    } else {
        fields.get("weap").map(V::text)
    };
    obj.import_actor(encounters, variant, weapon);
    let dead = record.get("dead").yes();
    if dead && obj.hp > 0. {
        obj.hp = 0.;
    }
    if obj.is_turret() {
        if record.get("off").yes() {
            obj.power_down_turret();
        }
        if record.get("reprog").yes() {
            obj.actor.as_mut().unwrap().ai = "ally".into();
        }
    }
    if let Some(device) = &obj.device {
        if dead {
            // A spent trigger must not run its death action again on entry.
            obj.enabled = false;
            obj.interactive = false;
        } else if device.kind.is_trigger() && matches!(record.get("status").num(), 1. | 2.) {
            obj.interactive = false;
            obj.opened = record.get("status").num() == 1.;
            obj.revealed = true;
        }
    }
    if let Some(sign) = fields.get("sign") {
        obj.sign = sign.yes();
    }
    if let Some(lock) = fields.get("lock") {
        let level = lock.num() as i32;
        // Flash can retain a jammed terminal after its alarm was cleared.
        // The saved lock takes precedence over a fresh random alarm roll.
        if matches!(obj.kind, Kind::Terminal | Kind::Checkpoint)
            && (level == JAMMED || (1..100).contains(&level) && !record.get("mine").yes())
        {
            obj.trap = None;
            obj.lock.level = i32::from(obj.lock.initial);
        }
        match level {
            0 | RELEASED => obj.lock.level = 0,
            JAMMED => obj.lock.level = 100,
            1..=99 => {
                let mastery = record.get("lockLevel").num() as u8;
                obj.lock.import_roll(&original.lock, level, mastery);
            }
            _ => {}
        }
    }
    // Placed mines store their own lifetime in dead. A zero saveMine
    // is also the default on an untouched standalone mine.
    if obj.kind != Kind::Mine {
        if let Some(trap) = &mut obj.trap
            && let Some(mine) = fields.get("mine")
        {
            match mine.num() as i32 {
                0 => *trap = original.trap.unwrap_or_default(),
                RELEASED => trap.level = 0,
                level @ 1..=99 => trap.import_rank(level as u8),
                _ => {}
            }
            if record.get("expl").yes() {
                trap.level = 0;
            }
        }
        obj.select_terminal_security();
    }
    let looted = record.get("loot").yes();
    match obj.kind {
        _ if matches!(obj.kind, Kind::Door | Kind::Button) || obj.is_loot_container() => {
            if let Some(open) = fields.get("open") {
                obj.opened = open.yes();
            }
            // Looted boxes have a separate visual open state in Flash.
            if obj.is_loot_container() && looted {
                obj.opened = true;
            }
            if obj.opened && (obj.alarm_panel() || obj.restores_power()) {
                obj.interactive = false;
            }
        }
        Kind::Terminal if looted => obj.interactive = false,
        Kind::Snare if dead => crate::play::hazards::retire(obj, obj.center.into()),
        Kind::Snare if record.get("rearm").yes() => {
            obj.rearmed = true;
            obj.revealed = true;
        }
        Kind::Captive => obj.opened = record.get("statusCapt").yes(),
        Kind::Checkpoint if record.get("act").yes() => {
            obj.lock.level = 0;
            obj.opened = true;
            obj.triggered = record.get("used").yes();
            obj.trap = None;
        }
        _ => {}
    }
    if looted {
        obj.take_loot();
    }
    Ok(())
}

fn import_progress(p: &V, rules: Rules, data: &GrowthData) -> Result<Progress, &'static str> {
    let read = |key| {
        p.get(key)
            .unsigned(i32::MAX as u32)
            .ok_or("invalid Flash progress")
    };
    let mut progress = Progress {
        rules,
        skill_points: read("skillPoint")?,
        perk_points: read("perkPoint")?,
        ..default()
    };
    if !progress.set_level(read("level")?) {
        return Err("invalid Flash level");
    }
    let gained = u64::from(read("xp")?)
        .checked_sub(progress.xp)
        .ok_or("Flash XP below saved level")?;
    for (key, tree, perk) in [
        ("skills", &mut progress.skills, false),
        ("perks", &mut progress.perks, true),
    ] {
        for (id, v) in p.get(key).fields()? {
            if let Some(a) = data.find(id)
                && a.perk == perk
                && v.yes()
            {
                tree.insert(id.clone(), (v.num() as u16).min(a.limit));
            }
        }
    }
    // Pers.expa grants at most one level per reward. Resolve any further
    // levels against the saved skills, without re-awarding earlier points.
    progress.gain_with(gained as u32, Some(data));
    Ok(progress)
}

pub(super) fn import(
    bytes: &[u8],
    c: &Catalog,
    d: &PipData,
    atlas: &Atlas,
) -> Result<Save, String> {
    let root = amf::decode(bytes)?;
    let game = root.get("game");
    let p = root.get("pers");
    let app = root.get("app");
    let inv = root.get("invent");
    if root.get("est").num() != 1.
        || p.get("dead").yes()
        || !matches!(root.get("ver").text(), "1.0.4" | "1.0.2")
    {
        return Err("unsupported Flash save or ended campaign".into());
    }
    let mut campaign = Campaign {
        name: p.get("persName").text().to_owned(),
        difficulty: game.get("dif").num() as u8,
        ..default()
    };
    campaign.rules.limited_weight = root.get("hardInv").yes();
    campaign.rules.slow_learning = p.get("levelSkAdd").num() == 3.;
    campaign.rules.fast_xp = p.get("xpDelta").num() == 3000.;
    campaign.rules.random_growth = p.get("rndpump").yes();
    campaign.rules.hardcore = p.get("hardcore").yes().then(|| root.get("n").num() as u8);
    if app.fields().is_ok() {
        campaign.appearance.colors = COLORS.map(|k| app.get(k).num() as u32);
        campaign.appearance.hair = app.get("fHair").num() as u8;
        campaign.appearance.eyes = app.get("fEye").num() as u8;
        campaign.appearance.streak = app.get("visHair1").yes();
    }
    if !campaign.valid() || campaign.name.len() > 256 {
        return Err("invalid Flash campaign".into());
    }
    let progress = import_progress(p, campaign.rules, &d.progression)?;
    let level = progress.level;
    let fraction = |k| match p.get(k) {
        V::Number(n) => *n as f32,
        _ => 1.,
    };
    let mut memory = Memory::default();
    let mut growth = Growth::default();
    memory.vendors.import_flash(game.get("vendors"), d);
    memory.objectives.reputation = p.get("rep").num() as i32;
    let mut flags = tasks::read(game, d, &mut memory.objectives, &mut growth.defeats)?;
    if p.get("alicorn").yes() {
        flags.insert("alicorn".into());
    }
    let character = Character {
        progress,
        organs: ["headHP", "torsHP", "legsHP"].map(fraction),
        blood: fraction("bloodHP"),
        magic: fraction("manaHP"),
        medical: !flags.contains("nomed"),
    };
    if !character.valid(d) {
        return Err("invalid Flash character".into());
    }
    growth.pets.selected = match p.get("pet").text() {
        "phoenix" => Some(Follower::Phoenix),
        "owl" => Some(Follower::Owl),
        _ => None,
    };
    growth.pets.owl = fraction("owlhp").clamp(0., 1.);
    if let Ok(effects) = p.get("addictions").fields() {
        for (k, v) in effects {
            if k.starts_with("post_") && d.timed_effects.contains_key(k) {
                growth.addictions.insert(k.clone(), v.num() as u16);
            }
        }
    }
    let inventory = InventorySave::import_flash(inv, c, d, &mut memory.vault, &mut growth.armor)?;
    let previous = inv.get("prevArmor").text();
    campaign.armor = c
        .find(crate::catalog::Kind::Armor, previous, 0)
        .filter(|&id| c.get(id).role == crate::catalog::Role::Outfit)
        .map(|_| previous.to_owned());
    let mut ordered = BTreeMap::new();
    for (i, v) in game.get("notes").fields()? {
        if !v.text().is_empty() {
            ordered.insert(
                i.parse::<u32>().map_err(|_| "invalid note index")?,
                v.text().to_owned(),
            );
        }
    }
    memory.notes = ordered.into_values().collect();
    let lands = game.get("lands").fields()?;
    for (id, land) in lands {
        if !atlas.includes(id) {
            continue;
        }
        if land.get("access").yes() {
            flags.insert(format!("openland_{id}"));
        }
        if land.get("passed").yes() {
            flags.insert(format!("passed_{id}"));
        }
        if land.get("visited").yes() {
            flags.insert(format!("{id}_visited"));
            let stage = land.get("st").num() as u8;
            if atlas.random_floor(id) {
                // LandAct.st survives a load. The return trip generates the map.
                memory.routes.stages.insert(id.clone(), stage);
            } else if let Some(book) = atlas.1.get(id) {
                memory
                    .routes
                    .runs
                    .insert(id.clone(), book.start(level, stage));
            }
        }
    }
    let source = game.get("land").text();
    if d.destinations
        .iter()
        .any(|land| land.id == source && !land.base)
        && atlas.includes(source)
    {
        memory.routes.expedition = Some(source.to_owned());
    }
    let current = if atlas.1.contains_key(source) {
        Journey::HOME
    } else {
        source
    };
    if !atlas.0.contains_key(current) {
        return Err(format!("unknown Flash location {source}"));
    }
    if current == Journey::HOME || flags.contains("rbl_visited") {
        memory.routes.base = Some(Journey::HOME.into());
    }
    let objects = game.get("objs").fields()?;
    let loot_level = travel::loot_level(level, &flags);
    for id in atlas.0.keys() {
        let active = id == current;
        let info = game.get("lands").get(id);
        if !active && !info.get("visited").yes() {
            continue;
        }
        let baseline = || {
            let mut region = atlas
                .region(id, &default(), None)?
                .for_campaign(campaign.difficulty);
            region.scale_land(crate::progression::land_difficulty(level));
            Ok::<_, String>(region)
        };
        let base = baseline()?;
        let (mut journey, mut room) = Journey::enter_with_triggers(baseline()?, None, &flags)?;
        journey.land.loot_level = loot_level;
        let mut pending = Vec::new();
        let mut checkpoint = None;
        let mut priority = 0;
        for (&key, r) in journey
            .land
            .region
            .rooms
            .iter_mut()
            .chain(std::iter::once((&journey.scene.at, &mut room)))
            .filter(|(_, r)| r.trial.is_none())
        {
            for (obj, original) in r.objects.iter_mut().zip(&base.rooms[&key].objects) {
                if obj.code.is_empty() {
                    continue;
                }
                if let Some(record @ V::Record(..)) = objects.get(&obj.code) {
                    import_object(obj, original, &base.encounters, record)?;
                    // Interact.loot(true) replays only explicit @imp rewards
                    // awaiting pickup, even if their owner is already dead.
                    if record.get("loot").num() == 2. {
                        let mut rng = fastrand::Rng::new();
                        for spec in &original.contents {
                            if matches!(spec.origin, crate::room::LootOrigin::Important(_)) {
                                pending.push((
                                    key,
                                    Drop::spill(spec.clone(), obj.center.into(), &mut rng),
                                ));
                            }
                        }
                    }
                    if obj.kind == Kind::Checkpoint && obj.opened {
                        // Location.createObj also checks prevCPCode. A main
                        // terminal starts powered, so act=2 alone does not
                        // mean the player has registered its return point.
                        let rank = if active && p.get("cp").text() == obj.code {
                            4
                        } else if info.get("cp").text() == obj.code {
                            3
                        } else if p.get("cp").text() == obj.code
                            || p.get("prevcp").text() == obj.code
                        {
                            2
                        } else {
                            u8::from(!obj.main && record.get("act").num() == 2.)
                        };
                        if rank > priority {
                            priority = rank;
                            checkpoint = Some((r.name.clone(), obj.code.clone()));
                        }
                    }
                }
            }
        }
        let mut world = JourneySave::from_flash(&base, journey, room, pending)?;
        world.checkpoint = checkpoint;
        if active {
            world.triggers.clone_from(&flags);
        }
        world.clone().restore(base, c, d)?;
        memory.visited.insert(id.clone(), world);
    }
    let world = memory
        .visited
        .remove(current)
        .ok_or("missing active region")?;
    Ok(Save {
        timestamp: root.get("date").num() as u64,
        played: game.get("t_save").num() as u64,
        hud: true,
        character,
        inventory,
        world,
        memory,
        campaign,
        growth,
    })
}
pub(super) fn encode(
    save: &Save,
    c: &Catalog,
    d: &PipData,
    atlas: &Atlas,
) -> Result<Vec<u8>, String> {
    let mut root = V::object();
    let mut p = V::object();
    let mut game = V::object();
    let mut app = V::object();
    let campaign = &save.campaign;
    let ch = &save.character;
    let progress = &ch.progress;
    let rules = campaign.rules;
    if rules.hardcore.is_some() || campaign.dead {
        return Err("single-life export disabled".into());
    }
    root.put("est", 1);
    root.put("ver", "1.0.4");
    root.put("date", save.timestamp);
    root.put("n", 0);
    root.put("hardInv", rules.limited_weight);
    p.put("dead", false);
    p.put(
        "pet",
        match save.growth.pets.selected {
            Some(Follower::Phoenix) => "phoenix",
            Some(Follower::Owl) => "owl",
            None => "",
        },
    );
    p.put("owlhp", save.growth.pets.owl);
    p.put("hardcore", false);
    p.put("persName", &campaign.name);
    p.put("level", progress.level);
    p.put("xp", progress.xp);
    p.put("xpVer", 1);
    p.put("xpDelta", if rules.fast_xp { 3000 } else { 5000 });
    p.put("levelSkAdd", if rules.slow_learning { 3 } else { 5 });
    p.put("rndpump", rules.random_growth);
    p.put("skillPoint", progress.skill_points);
    p.put("perkPoint", progress.perk_points);
    p.put("perkPointExtra", progress.rank("knowl"));
    p.put("rep", save.memory.objectives.reputation);
    p.put("alicorn", save.world.triggers.contains("alicorn"));
    for (key, hp) in ["headHP", "torsHP", "legsHP"].into_iter().zip(ch.organs) {
        p.put(key, hp)
    }
    p.put("bloodHP", ch.blood);
    p.put("manaHP", ch.magic);
    for (key, tree) in [("skills", &progress.skills), ("perks", &progress.perks)] {
        let mut v = V::array();
        for (id, n) in tree {
            v.put(id, *n)
        }
        p.put(key, v);
    }
    let mut effects = V::array();
    for (k, n) in &save.growth.addictions {
        effects.put(k, *n)
    }
    p.put("addictions", effects);
    let look = campaign.appearance;
    for (key, color) in COLORS.into_iter().zip(look.colors) {
        app.put(key, color)
    }
    app.put("visHair1", look.streak);
    app.put("fHair", look.hair);
    app.put("fEye", look.eyes);
    let mut notes = V::array();
    for (i, id) in save.memory.notes.iter().enumerate() {
        notes.put(&i.to_string(), id)
    }
    game.put("notes", notes);
    game.put("vendors", save.memory.vendors.export_flash(d));
    game.put("dif", campaign.difficulty);
    game.put("t_save", save.played);
    tasks::write(save, d, &mut game);
    let mut lands = V::array();
    let mut objects = V::array();
    let routes = &save.memory.routes;
    let current = if atlas.includes(&save.world.region)
        && save.world.region != crate::play::debug::QUEST_HALL
    {
        save.world.region.as_str()
    } else {
        Journey::HOME
    };
    // Game.init redirects every generated land to camp, including story
    // layouts without a next floor. Preserve the mission in both directions.
    let source = if current == Journey::HOME {
        routes
            .expedition
            .as_deref()
            .filter(|id| atlas.1.contains_key(*id))
            .unwrap_or(current)
    } else {
        current
    };
    game.put("land", source);
    let delivery_items: BTreeSet<_> = d
        .quests
        .iter()
        .filter(|q| q.vendor.is_some())
        .flat_map(|q| &q.stages)
        .filter(|s| s.pay.is_some())
        .filter_map(|s| s.collection_item())
        .filter(|id| d.entries[&GoodKind::Item][*id].category == "spec")
        .collect();
    let mut deliveries = Vec::new();
    for id in atlas.0.keys().chain(atlas.1.keys()) {
        let mut land = V::object();
        let flags = &save.world.triggers;
        let snapshot = if id == &save.world.region {
            Some(&save.world)
        } else {
            save.memory.visited.get(id)
        };
        let stage = if atlas.random_floor(id) {
            routes.stages.get(id).copied()
        } else {
            routes.runs.get(id).map(|run| run.unlocked_stage())
        };
        let visited = snapshot.is_some()
            || stage.is_some()
            || flags.contains(&format!("{id}_visited"))
            || id == current;
        land.put("visited", visited);
        land.put(
            "access",
            visited || flags.contains(&format!("openland_{id}")),
        );
        land.put("passed", flags.contains(&format!("passed_{id}")));
        land.put("st", stage.unwrap_or(0));
        if let Some(world) = snapshot
            && atlas.0.contains_key(id)
        {
            let base = atlas
                .region(id, &default(), None)?
                .for_campaign(campaign.difficulty);
            let mut pending = BTreeSet::new();
            for drop in world.floor_drops() {
                if let crate::room::LootOrigin::Important(code) = &drop.origin {
                    // Flash has one receipt for the whole group, even after a partial pickup.
                    pending.insert(code.as_str());
                } else if let Some((id, count)) = drop.ordinary_stack()
                    && delivery_items.contains(id)
                {
                    // Interact.loot(true) cannot replay deliveries without @imp.
                    // Carry them only in the exported inventory, still unpaid.
                    deliveries.push((id, count));
                }
            }
            let (journey, room) = world.clone().flash_objects(base, d)?;
            // Land.saveObjs traverses locs only. The lobby doors live there,
            // while challenge enemies and prizes belong to separate interiors.
            for r in journey
                .land
                .region
                .rooms
                .values()
                .chain(std::iter::once(&room))
                .filter(|r| r.trial.is_none())
            {
                for o in &r.objects {
                    if o.code.is_empty() || o.code.contains('/') {
                        continue;
                    }
                    let mut item = V::object();
                    if o.kind == Kind::Area {
                        item.put("enabled", o.enabled);
                    }
                    if o.kind == Kind::Checkpoint {
                        if !o.opened {
                            continue;
                        }
                        let active = journey
                            .land
                            .checkpoint
                            .is_some_and(|(at, _)| at == journey.scene.at)
                            && r.name == room.name
                            && world.checkpoint.as_ref().map(|(_, key)| key.as_str())
                                == Some(o.code.as_str());
                        item.put("act", if active { 2 } else { 1 });
                        item.put("used", o.triggered);
                        if active {
                            land.put("cp", &o.code);
                            if id == current {
                                p.put("cp", &o.code);
                                p.put("prevcp", &o.code)
                            }
                        }
                    }
                    // UnitDamager.disarm retires an intact mount, including
                    // after its final shot. Unit.save records that as dead.
                    if o.hp <= 0. && (o.has_health() || o.kind == Kind::Mine && o.broken)
                        || o.is_trap_weapon() && !o.enabled
                    {
                        item.put("dead", true);
                    }
                    if o.kind == Kind::Captive {
                        item.put("statusCapt", u8::from(o.opened));
                    }
                    if o.kind == Kind::Bonus {
                        item.put("sost", if o.opened { 2 } else { 1 });
                    }
                    if o.kind == Kind::Snare && o.rearmed {
                        item.put("rearm", true);
                    }
                    if let Some(actor) = &o.actor {
                        if let Some(mount) = actor.mount {
                            item.put("off", mount.powered_down);
                            item.put("reprog", o.reprogrammed());
                            if let Some(tr) = mount.variant {
                                item.put("tr", tr);
                            }
                        } else if let Some(person) = &actor.captive {
                            item.put("tr", person.variant);
                            item.put("sr", person.cage);
                        } else if !actor.variants.is_empty()
                            && let Some(tr) = Object::flash_species_variant(&o.id)
                        {
                            item.put("tr", tr);
                        }
                        if let Some(id) = actor.gear_code() {
                            item.put(if o.is_trap_weapon() { "tr" } else { "weap" }, &id);
                        }
                    }
                    if o.device.as_ref().is_some_and(|d| d.kind.is_trigger()) {
                        item.put(
                            "status",
                            if o.interactive {
                                0
                            } else if o.opened {
                                1
                            } else {
                                2
                            },
                        );
                    }
                    // Both doors and switches can start open in the map.
                    // A missing field means "keep the authored state".
                    if matches!(o.kind, Kind::Door | Kind::Button) || o.opened {
                        item.put("open", u8::from(o.opened));
                    }
                    // Interact.save has no script "off" bit. A spent paid
                    // script can use loot=1, which disables without unlocking.
                    // Ordinary controllers can be switched back on.
                    let spent = match o.kind {
                        _ if o.is_loot_container() => o.opened,
                        Kind::Terminal => {
                            let paid_script = !o.consumes.is_empty() && !o.script.is_empty();
                            o.opened || paid_script && !o.interactive
                        }
                        _ => false,
                    };
                    if pending.contains(o.code.as_str()) {
                        item.put("loot", 2);
                    } else if spent && !o.has_loot() {
                        item.put("loot", 1);
                    }
                    if o.lock.kind != 0 || o.lock.initial != 0 || !o.lock_key.is_empty() {
                        let lock = match o.lock.level {
                            0 if o.lock.initial > 0 => RELEASED,
                            100 if o.lock.initial < 100 => JAMMED,
                            level => level,
                        };
                        item.put("lock", lock);
                        item.put("lockLevel", o.lock.mastery);
                        item.put("dif", o.challenge());
                    }
                    if let Some(trap) = &o.trap {
                        item.put(
                            "mine",
                            if trap.level == 0 && trap.initial > 0 {
                                RELEASED
                            } else {
                                i32::from(trap.level)
                            },
                        );
                    }
                    if o.sign || o.interactive || o.opened {
                        item.put("sign", u8::from(o.sign));
                    }
                    if !item.fields()?.is_empty() {
                        objects.put(&o.code, item);
                    }
                }
            }
        }
        lands.put(id, land);
    }
    game.put("lands", lands);
    game.put("objs", objects);
    root.put("game", game);
    root.put("pers", p);
    root.put("app", app);
    root.put(
        "invent",
        save.inventory.export_flash(
            c,
            d,
            &save.memory.vault,
            &save.growth.armor,
            campaign.armor.as_deref(),
            &deliveries,
        )?,
    );
    Ok(root.encode())
}

#[cfg(test)]
#[path = "../../../tests/unit/play/save/flash.rs"]
mod tests;
