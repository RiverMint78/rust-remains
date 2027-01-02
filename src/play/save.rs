//! A slot records character progress against the installed region. Entity
//! IDs, live input, battle timers and running scripts belong to one session.
#[cfg(not(target_arch = "wasm32"))]
mod debug;
#[cfg(not(target_arch = "wasm32"))]
pub use debug::write_debug_save;
mod file;
pub(crate) mod flash;
#[cfg(feature = "coop")]
mod guest;
#[cfg(feature = "coop")]
pub(super) use guest::GuestSave;
#[cfg(all(feature = "coop", test, not(target_arch = "wasm32")))]
pub(super) use guest::campaign_app;
#[cfg(feature = "coop")]
pub use guest::{CoopStart, export_player};
mod opening;
#[cfg_attr(target_arch = "wasm32", path = "save/web.rs")]
#[cfg_attr(not(target_arch = "wasm32"), path = "save/native.rs")]
mod platform;
pub(crate) mod recovery;
use opening::Campaign;
pub use opening::NewGame;
pub(crate) use opening::{Opening, SaveTarget, Start};
pub(super) mod travel;
pub(crate) use travel::MapTravel;
use travel::{arrival, departed, travel};

use super::*;
use crate::{
    content::Pack,
    inventory::{InventorySave, ItemKey},
    pip::Menu,
    pip_data::PipData,
    progression::Progress,
    room::{Language, Region, expedition::TrialPlan},
};
use bevy::ecs::system::{NonSendMarker, SystemParam};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use web_time::{Instant, SystemTime, UNIX_EPOCH};

/// A room projection can recreate an actor without starting a new game.
#[derive(Message, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Loaded {
    Campaign,
    Travel,
}

/// Installed by the interactive client so a blocking load waits for a drawn frame.
#[derive(Resource, Default)]
pub(crate) struct LoadScreen {
    pub ready: bool,
}

#[derive(Serialize, Deserialize)]
struct Save {
    timestamp: u64,
    played: u64,
    hud: bool,
    character: Character,
    inventory: InventorySave,
    world: JourneySave,
    memory: Memory,
    campaign: Campaign,
    growth: Growth,
}

/// Items use stable keys, never build-local indices.
#[derive(Default, Serialize, Deserialize)]
struct Growth {
    armor: Vec<(ItemKey, u8)>,
    addictions: BTreeMap<String, u16>,
    pets: Companions,
    defeats: BTreeMap<String, u32>,
}

impl Growth {
    fn snapshot(
        stats: &Vitals,
        bag: &Inventory,
        catalog: &Catalog,
        defeats: &BTreeMap<String, u32>,
    ) -> Self {
        Self {
            armor: bag.armor_upgrades(catalog),
            addictions: stats.addictions.clone(),
            pets: Companions::snapshot(stats),
            defeats: defeats.clone(),
        }
    }
}

// Pers.save only stores the selected permanent companion and owl health.
// Timed spells, temporary forms and the phoenix resurrection timer expire.
#[derive(Clone, Copy, Serialize, Deserialize)]
enum Follower {
    Phoenix,
    Owl,
}

#[derive(Serialize, Deserialize)]
struct Companions {
    selected: Option<Follower>,
    owl: f32,
}

impl Default for Companions {
    fn default() -> Self {
        Self {
            selected: None,
            owl: 1.,
        }
    }
}

impl Companions {
    fn snapshot(stats: &Vitals) -> Self {
        use summon::pet::Kind;
        let selected = match stats.pets.selected {
            Some(Kind::Owl) => Some(Follower::Owl),
            Some(Kind::Phoenix) => Some(Follower::Phoenix),
            Some(Kind::Moon) | None => None,
        };
        Self {
            selected,
            owl: stats.pets.fraction(Kind::Owl),
        }
    }

    fn restore(&self, stats: &mut Vitals) {
        use summon::pet::Kind;
        let selected = self.selected.map(|pet| match pet {
            Follower::Owl => Kind::Owl,
            Follower::Phoenix => Kind::Phoenix,
        });
        stats.restore_pets(selected, self.owl);
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Routes {
    stages: BTreeMap<String, u8>,
    runs: BTreeMap<String, crate::room::expedition::Run>,
    base: Option<String>,
    expedition: Option<String>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Memory {
    pending_scripts: Vec<String>,
    vault: Vec<(ItemKey, u32)>,
    objectives: quests::QuestProgress,
    notes: Vec<String>,
    visited: BTreeMap<String, JourneySave>,
    vendors: super::trade::VendorLedger,
    routes: Routes,
}

fn vault_stacks(bag: &Inventory, catalog: &Catalog) -> Vec<(ItemKey, u32)> {
    bag.vault_stacks()
        .map(|(id, n)| (ItemKey::new(catalog, id), n))
        .collect()
}

fn timestamp() -> Result<u64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .map_err(|e| e.to_string())
}

#[derive(Serialize, Deserialize)]
struct Character {
    progress: Progress,
    organs: [f32; 3],
    blood: f32,
    magic: f32,
    medical: bool,
}

impl Character {
    fn snapshot(stats: &Vitals) -> Self {
        // Repeatedly scaling an uninjured organ on level-up can leave it
        // one floating-point step above the current maximum.
        let fraction = |hp: f32| (hp / stats.organ_hp).clamp(0., 1.);
        Self {
            progress: stats.progress.clone(),
            organs: stats.organs.map(fraction),
            blood: fraction(stats.blood),
            magic: stats.magic_health / stats.max_magic_health,
            medical: stats.medical,
        }
    }

    fn valid(&self, data: &PipData) -> bool {
        self.progress.valid(&data.progression)
            && self
                .organs
                .into_iter()
                .chain([self.blood, self.magic])
                .all(|v| (0.0..=1.).contains(&v))
    }

    fn restore(self, data: &PipData) -> Result<Vitals, &'static str> {
        if !self.valid(data) {
            return Err("invalid character progress");
        }
        // Pers.load restores permanent injury fractions. HP, breath and mana
        // start full, and temporary healing and bleeding do not carry over.
        let mut stats = Vitals::new(data.physiology);
        stats.progress = self.progress;
        stats.medical = self.medical;
        stats.recalculate(data);
        stats.organs = self.organs.map(|v| v * stats.organ_hp);
        stats.blood = self.blood * stats.organ_hp;
        stats.magic_health = self.magic * stats.max_magic_health;
        stats.update_trauma();
        stats.health = stats.max_health;
        Ok(stats)
    }
}

#[derive(Default)]
pub(crate) enum Slot {
    #[default]
    Empty,
    Invalid,
    Saved(Preview),
}

impl Slot {
    pub(crate) fn playable(&self) -> Option<&Preview> {
        match self {
            Self::Saved(p) if !p.dead => Some(p),
            _ => None,
        }
    }
}

pub(crate) struct Preview {
    pub name: String,
    pub difficulty: u8,
    pub appearance: crate::room::Appearance,
    pub hardcore: bool,
    pub dead: bool,
    pub random_growth: bool,
    pub limited_weight: bool,
    pub date: String,
    pub level: u32,
    pub played: String,
    pub land: String,
    pub outfit: Option<String>,
    timestamp: u64,
}

fn played_seconds(ms: u64) -> u64 {
    ms.saturating_add(500) / 1000
}

impl Save {
    fn preview(&self, catalog: &Catalog) -> Slot {
        let Some(date) = platform::date(self.timestamp) else {
            return Slot::Invalid;
        };
        let seconds = played_seconds(self.played);
        Slot::Saved(Preview {
            name: self.campaign.name.clone(),
            difficulty: self.campaign.difficulty,
            appearance: self.campaign.appearance,
            hardcore: self.campaign.rules.hardcore.is_some(),
            dead: self.campaign.dead,
            random_growth: self.campaign.rules.random_growth,
            limited_weight: self.campaign.rules.limited_weight,
            timestamp: self.timestamp,
            level: self.character.progress.level,
            date,
            played: format!(
                "{}:{:02}:{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            ),
            land: format!("map/{}", self.world.region),
            outfit: self.inventory.outfit(catalog).map(str::to_owned),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Load,
    Save,
}

pub(crate) enum SaveRequest {
    Save(Option<SaveTarget>),
    Browse,
    Load(SaveTarget),
    ReturnToTitle,
}

#[derive(Default)]
pub(crate) struct Browser {
    pub slots: [Slot; 11],
    pub hardcore: Option<usize>,
    pub rescan: bool,
    pub auto_requested: bool,
    pub played_secs: u64,
    pub page: Option<Page>,
    pub selected: Option<SaveTarget>,
    pub request: Option<SaveRequest>,
}

impl Browser {
    pub(crate) fn loading(&self) -> bool {
        matches!(self.request, Some(SaveRequest::Load(_)))
    }
}

// Autosaves can finish after a crossing or another level-up in the browser.
// Publish exactly the preview, position and save interval that went to disk.
struct SlotUpdate {
    index: usize,
    preview: Slot,
    manual: bool,
    region: String,
    checkpoint: Option<(crate::room::RoomKey, Vec2)>,
    tick: Duration,
}

impl SlotUpdate {
    fn commit(self, storage: &mut Storage, browser: &mut Browser) {
        browser.slots[self.index] = self.preview;
        if self.manual {
            browser.selected = None;
        }
        if self.index == browser.hardcore.unwrap_or(0) {
            storage.last_auto = self.tick;
            storage.last_auto_error = None;
            storage.region = self.region;
            storage.checkpoint = self.checkpoint;
        }
    }
}

#[derive(Resource, Default)]
pub(super) struct Storage {
    pending: Option<Pending>,
    folder: PathBuf,
    region: String,
    started: Duration,
    played: u64,
    last_auto: Duration,
    last_auto_error: Option<String>,
    verified: VerifiedVisits,
    checkpoint: Option<(crate::room::RoomKey, Vec2)>,
    unfocused: bool,
}

impl Storage {
    fn new(folder: PathBuf, region: String) -> Self {
        Self {
            folder,
            region,
            ..default()
        }
    }

    fn path(&self, slot: usize) -> PathBuf {
        self.folder.join(format!("slot-{slot:02}.rrsav"))
    }

    fn autosave_ready(&self, elapsed: f64, single_life: bool) -> bool {
        // World.saveGame exempts single-life slots from the normal interval.
        // A failed write still needs a delay before the next attempt.
        elapsed >= 100. || (single_life && self.last_auto_error.is_none())
    }

    // A single-life save will write back to its bound slot. Never let a
    // renamed file or an older backup replace a readable campaign there.
    fn read(&self, path: &Path, slot: Option<usize>, resources: SaveData<'_>) -> io::Result<Save> {
        let save = resources.read(path)?;
        let Some(bound) = save.campaign.rules.hardcore.map(usize::from) else {
            return Ok(save);
        };
        match slot.or_else(|| self.numbered_slot(path)) {
            Some(i) if i == bound => Ok(save),
            Some(_) => Err(io::Error::other("single-life slot mismatch")),
            None => match file::read(&self.path(bound)) {
                Ok(current) => {
                    // Only our own backup may replace a structurally readable
                    // but unplayable primary. Never bypass a death record.
                    if !current.campaign.dead
                        && current.campaign.rules.hardcore == save.campaign.rules.hardcore
                        && self.is_backup(path, bound)?
                        && resources.prepare(current).is_err()
                    {
                        recovery::warn(format_args!(
                            "slot-{bound:02}: restoring backup because the primary cannot load"
                        ));
                        Ok(save)
                    } else {
                        Err(io::Error::other("single-life slot already occupied"))
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                    ) =>
                {
                    Ok(save)
                }
                Err(e) => Err(e),
            },
        }
    }

    // Release builds have no console. Keep just the latest failure locally,
    // without the selected path or any serialized character data.
    fn report_failure(&self, action: &str, slot: Option<usize>, room: &Room, error: &str) {
        let target = slot.map_or_else(|| "file".to_owned(), |i| format!("slot-{i:02}"));
        let message = format!("{action} {target} {} {}: {error}\n", room.region, room.name);
        warn!("{}", message.trim());
        self.log_failure(&message);
    }

    fn played_ms(&self, now: Duration) -> u64 {
        self.played
            .saturating_add(now.saturating_sub(self.started).as_millis() as u64)
    }

    fn slots(&self, catalog: &Catalog, data: &PipData) -> [Slot; 11] {
        std::array::from_fn(|i| match file::read(&self.path(i)) {
            Ok(save)
                if save
                    .campaign
                    .rules
                    .hardcore
                    .is_none_or(|bound| usize::from(bound) == i)
                    && save.character.valid(data) =>
            {
                save.preview(catalog)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Slot::Empty,
            _ => Slot::Invalid,
        })
    }

    fn scan(&self, catalog: &Catalog, data: &PipData) -> Browser {
        Browser {
            slots: self.slots(catalog, data),
            ..default()
        }
    }
}

/// Only installed map IDs can select a region. The active map is mutable,
/// so keep the compiled baseline for computing deltas and restoring rooms.
pub(crate) type Atlas = crate::content::Table<MapData>;

#[derive(Default)]
pub(crate) struct MapData(
    BTreeMap<String, Vec<u8>>,
    BTreeMap<String, crate::room::expedition::Library>,
);

impl Atlas {
    pub(crate) fn library(&self, id: &str) -> Option<&crate::room::expedition::Library> {
        self.1.get(id)
    }

    /// Reconstruct the installed floor before applying any room-local deltas.
    /// Its seed, trial layout and scaling belong to the expedition, not to
    /// the player's current level.
    pub(super) fn baseline(
        &self,
        id: &str,
        journey: &Journey,
        difficulty: u8,
    ) -> Result<Region, String> {
        let campaign = journey.campaign.read();
        let mut base = self
            .region(id, &campaign.runs, campaign.trial_plans.get(id))?
            .for_campaign(difficulty);
        if let Some(level) = journey.land.region.scaled_level {
            base.scale_land(level);
        }
        Ok(base)
    }

    // Story regions can use the generator too. Only expeditions with
    // advancing floors lose their instance when the session ends.
    fn random_floor(&self, id: &str) -> bool {
        self.1
            .get(id)
            .is_some_and(|book| book.layout.exit.is_some())
    }

    fn temporary_land(&self, id: &str) -> bool {
        id == super::debug::QUEST_HALL || self.random_floor(id)
    }

    pub(crate) fn includes(&self, land: &str) -> bool {
        land == super::debug::QUEST_HALL || self.0.contains_key(land) || self.1.contains_key(land)
    }

    /// LandAct.calcProbs counts all installed trials, including those
    /// gated by later floors. The current roll is only a subset.
    pub(crate) fn trial_progress(
        &self,
        id: &str,
        flags: &std::collections::BTreeSet<String>,
    ) -> Option<(usize, usize)> {
        let mut total = 0;
        let mut done = 0;
        for trial in self
            .1
            .get(id)?
            .templates
            .iter()
            .filter_map(|t| t.room.trial.as_ref())
        {
            total += 1;
            done += usize::from(flags.contains(&format!("prob_{}", trial.id)));
        }
        (total > 0).then_some((done, total))
    }

    fn region(
        &self,
        id: &str,
        runs: &BTreeMap<String, crate::room::expedition::Run>,
        plan: Option<&TrialPlan>,
    ) -> Result<Region, String> {
        if id == super::debug::QUEST_HALL {
            let home = self.region(Journey::HOME, runs, None)?;
            return crate::room::expedition::trial_gallery(id, home, &self.1);
        }
        if let Some(book) = self.library(id) {
            let run = runs.get(id).ok_or("missing expedition seed")?;
            return if self.random_floor(id) {
                book.build_with_trials(run, plan.ok_or("missing live trial layout")?)
            } else {
                book.build_with_trials(run, &TrialPlan::new())
            };
        }
        let bytes = self
            .0
            .get(id)
            .ok_or_else(|| format!("unknown region {id}"))?;
        postcard::from_bytes(bytes).map_err(|e| e.to_string())
    }
}

fn read_regions(game: &Pack) -> Result<(Atlas, Region), Box<dyn std::error::Error>> {
    let primary = game.read("region")?;
    let region: Region = postcard::from_bytes(&primary)?;
    let first = &region
        .rooms
        .get(&region.start)
        .ok_or("missing start room")?
        .region;
    let mut lands = game.lands()?;
    if lands.insert(first.clone(), primary).is_some() {
        return Err("duplicate region".into());
    }
    let mut libraries = game.decode("libraries")?;
    crate::room::expedition::link_templates(&mut libraries)?;
    Ok((MapData(lands, libraries).into(), region))
}

pub fn install(app: &mut App, game: &Pack) -> Result<Region, Box<dyn std::error::Error>> {
    let (atlas, region) = read_regions(game)?;
    app.insert_resource(atlas);
    // Party maps change between world updates. A solo game keeps its
    // solver and applies the same travel rules at the start of the step.
    // Flush the new room before rebuilding destructible walls.
    app.add_systems(
        FixedFirst,
        travel
            .before(crate::breakable::enter)
            .in_set(Authority::Campaign)
            .run_if(not(resource_exists::<PartyRules>))
            .run_if(resource_exists::<Atlas>)
            .run_if(departed),
    );
    Ok(region)
}

/// Opt in explicitly. Training, captures and tests never touch the player's
/// profile by constructing a client.
pub fn enable(app: &mut App, folder: PathBuf) {
    let storage = Storage::new(folder, app.world().resource::<Room>().region.clone());
    let browser = storage.scan(
        app.world().resource::<Catalog>(),
        app.world().resource::<PipData>(),
    );
    app.world_mut()
        .resource_mut::<Menu>()
        .install_saves(browser);
    app.insert_resource(storage)
        .init_resource::<Opening>()
        // Persist a single-life death before its first visible frame. Ordinary
        // saves and explicit retries still run in PreUpdate.
        .add_systems(
            FixedLast,
            process.after(journey::cross).run_if(opening::pending_death),
        )
        .add_systems(PreUpdate, process);
}

type Scenery = Or<(With<Terrain>, With<Transient>)>;

#[derive(SystemParam)]
struct Session<'w, 's> {
    party: Option<Res<'w, PartyRules>>,
    #[cfg(feature = "coop")]
    rooms: Option<Res<'w, journey::active::Rooms>>,
    #[cfg(feature = "coop")]
    guests: Query<'w, 's, (), With<crate::RemotePlayer>>,
    rolls: ResMut<'w, LootRolls>,
    catalog: Res<'w, Catalog>,
    data: Res<'w, PipData>,
    story: ResMut<'w, StoryState>,
    atlas: Res<'w, Atlas>,
    vision: crate::LocalActor<'w, 's, &'static mut vision::Vision>,
    journey: ResMut<'w, Journey>,
    room: Res<'w, Room>,
    actor: crate::LocalActor<
        'w,
        's,
        (
            Entity,
            &'static mut Inventory,
            &'static mut Vitals,
            &'static Player,
        ),
    >,
    scenery: Query<'w, 's, Entity, Scenery>,
    props: Query<'w, 's, ActiveProp>,
    drops: loot::FloorItems<'w, 's>,
    fixed: Res<'w, Time<Fixed>>,
    real: Res<'w, Time<Real>>,
    loaded: MessageWriter<'w, Loaded>,
}

/// Reading, validating a write and admitting a backup all use the same
/// reconstruction. Only Session::restore can publish it to ECS.
#[derive(Clone, Copy)]
struct SaveData<'a> {
    atlas: &'a Atlas,
    catalog: &'a Catalog,
    data: &'a PipData,
}

// One exact on-disk input per inactive destination. Never cache a repair or
// depend on a checksum match to decide whether a backup is playable.
type VerifiedVisits = BTreeMap<String, Vec<u8>>;

struct Prepared {
    journey: Journey,
    room: Room,
    vision: vision::Vision,
    drops: Vec<Drop>,
    player: Player,
    down: bool,
    bag: Inventory,
    stats: Vitals,
}

impl SaveData<'_> {
    fn read(self, path: &Path) -> io::Result<Save> {
        if flash::matches(path) {
            let bytes = platform::read_bytes(path)?;
            flash::import(&bytes, self.catalog, self.data, self.atlas).map_err(io::Error::other)
        } else {
            file::read(path)
        }
    }

    fn write(
        self,
        path: &Path,
        save: &Save,
        slot: Option<(usize, &mut VerifiedVisits)>,
    ) -> Result<(), String> {
        if flash::matches(path) {
            flash::export(path, save, self.catalog, self.data, self.atlas)
        } else {
            file::write(path, save, slot, self).map_err(|e| e.to_string())
        }
    }

    fn restore_player(
        &self,
        character: Character,
        campaign: Campaign,
        inventory: InventorySave,
        growth: &mut Growth,
        vault: Vec<(ItemKey, u32)>,
        alicorn: bool,
    ) -> Result<(Vitals, Inventory), String> {
        let mut stats = character.restore(self.data)?;
        campaign.apply(&mut stats);
        if growth
            .addictions
            .keys()
            .any(|k| !self.data.timed_effects.contains_key(k) || !k.starts_with("post_"))
        {
            return Err("unknown saved withdrawal effect".into());
        }
        // UnitPlayer.load re-enters the form without restoring withdrawal.
        if !alicorn {
            stats.addictions = std::mem::take(&mut growth.addictions);
            stats.restore_addictions(self.data);
        }
        stats.recalculate(self.data);
        stats.health = stats.max_health;
        if !alicorn {
            growth.pets.restore(&mut stats);
        }
        let mut bag = inventory.restore(self.catalog, self.data)?;
        bag.restore_upgrades(std::mem::take(&mut growth.armor), self.catalog, self.data)?;
        for (key, count) in vault {
            let id = key.resolve(self.catalog, self.data)?;
            bag.restore_vault(id, count, self.catalog, self.data)?;
        }
        Ok((stats, bag))
    }

    fn prepare(&self, mut save: Save) -> Result<Prepared, String> {
        let routes = &save.memory.routes;
        if self.atlas.temporary_land(&save.world.region)
            || routes.stages.keys().any(|id| !self.atlas.random_floor(id))
            || routes
                .runs
                .keys()
                .any(|id| !self.atlas.1.contains_key(id) || self.atlas.random_floor(id))
        {
            return Err("invalid saved region progress".into());
        }
        let region = self
            .atlas
            .region(&save.world.region, &save.memory.routes.runs, None)?
            .for_campaign(save.campaign.difficulty);
        let home = save.world.region == Journey::HOME;
        save.character.medical |= home;
        let (mut stats, mut bag) = self.restore_player(
            save.character,
            save.campaign,
            save.inventory,
            &mut save.growth,
            save.memory.vault,
            save.world.triggers.contains("alicorn"),
        )?;
        save.memory.objectives.validate(self.data)?;
        if save.memory.visited.iter().any(|(id, past)| {
            id == &save.world.region
                || id != &past.region
                || !self.atlas.includes(id)
                || self.atlas.temporary_land(id)
        }) {
            return Err("unknown saved destination".into());
        }
        let (mut journey, room, vision, mut drops) =
            save.world.restore(region, self.catalog, self.data)?;
        let mut campaign = journey.campaign.write();
        if campaign.triggers.remove("alicorn") {
            bag.set_alicorn(self.catalog, true);
            stats.alicorn = true;
            stats.update_trauma();
            stats.recalculate(self.data);
        }
        if campaign.triggers.remove("curse") {
            stats.add_effect(self.data, "curse", 0.);
        }
        campaign.objectives = save.memory.objectives;
        campaign.visited = save.memory.visited;
        campaign.notes = save.memory.notes;
        campaign.defeats = save.growth.defeats;
        campaign.vendors = save.memory.vendors;
        campaign.stages = save.memory.routes.stages;
        campaign.runs = save.memory.routes.runs;
        campaign.base = save.memory.routes.base;
        campaign.expedition = save.memory.routes.expedition;
        drop(campaign);
        journey.restore_loot_limits(self.data, &mut drops, default());
        if home {
            journey.reach_home();
        }
        let (player, down) = arrival(&journey, &room, false)?;

        Ok(Prepared {
            journey,
            room,
            vision,
            drops,
            player,
            down,
            bag,
            stats,
        })
    }

    fn verify_backup(&self, save: Save, verified: &mut VerifiedVisits) -> bool {
        recovery::clean(|| {
            let Ok(mut prepared) = self.prepare(save) else {
                return false;
            };
            let mut campaign = prepared.journey.campaign.write();
            let difficulty = prepared.stats.difficulty;
            verified.retain(|id, _| campaign.visited.contains_key(id));
            std::mem::take(&mut campaign.visited)
                .into_iter()
                .all(|(id, visit)| {
                    let Ok(bytes) =
                        postcard::to_allocvec(&(difficulty, campaign.runs.get(&id), &visit))
                    else {
                        return false;
                    };
                    if verified.get(&id) == Some(&bytes) {
                        return true;
                    }
                    if !recovery::clean(|| {
                        self.atlas
                            .region(&id, &campaign.runs, None)
                            .is_ok_and(|base| {
                                visit
                                    .restore(base.for_campaign(difficulty), self.catalog, self.data)
                                    .is_ok()
                            })
                    }) {
                        return false;
                    }
                    verified.insert(id, bytes);
                    true
                })
        })
    }
}

impl Session<'_, '_> {
    fn resources(&self) -> SaveData<'_> {
        SaveData {
            atlas: &self.atlas,
            catalog: &self.catalog,
            data: &self.data,
        }
    }

    fn save_life(&self, storage: &mut Storage, slot: usize) -> Result<Slot, String> {
        let record = self.snapshot(storage)?;
        file::write(
            &storage.path(slot),
            &record,
            Some((slot, &mut storage.verified)),
            self.resources(),
        )
        .map_err(|e| format!("single-life save: {e}"))?;
        Ok(record.preview(&self.catalog))
    }

    fn autosave_failed(
        &self,
        storage: &mut Storage,
        focus: &mut Focus,
        slot: Option<usize>,
        error: String,
    ) {
        storage.last_auto = self.fixed.elapsed();
        if storage.last_auto_error.as_ref() != Some(&error) {
            storage.report_failure("autosave", slot, &self.room, &error);
            storage.last_auto_error = Some(error);
            focus.notify("info/noSaveGame");
        }
    }

    fn snapshot(&self, storage: &Storage) -> Result<Save, String> {
        let (_, bag, stats, _) = &*self.actor;
        let mut character = Character::snapshot(stats);
        if !character.valid(&self.data) {
            return Err("invalid character progress".into());
        }
        let campaign = self.journey.campaign.read();
        let mut visited = self
            .journey
            .saved_visits(|id| !self.atlas.temporary_land(id))?;
        #[cfg(feature = "coop")]
        if let Some(rooms) = &self.rooms {
            for (id, world) in &rooms.camps {
                visited.insert(
                    id.clone(),
                    self.atlas.capture_camp(id, world, None, stats.difficulty)?,
                );
            }
        }
        let mut world = if !self.atlas.temporary_land(&self.room.region) {
            let base = self
                .atlas
                .baseline(&self.room.region, &self.journey, stats.difficulty)?;
            self.capture_against(&base, None)?
        } else if let Some(home) = visited.remove(Journey::HOME) {
            home
        } else {
            // A direct start or console transfer may have skipped camp entirely.
            let home = || {
                self.atlas
                    .region(Journey::HOME, &campaign.runs, None)
                    .map(|map| map.for_campaign(stats.difficulty))
            };
            let (map, here) = Journey::enter_with_triggers(home()?, None, &campaign.triggers)?;
            JourneySave::snapshot_on_entry(&home()?, &map, &here, &vision::Vision::default())?
        };
        world.triggers.clone_from(&campaign.triggers);
        let mut vendors = campaign.vendors.clone();
        let mut routes = Routes {
            stages: campaign.stages.clone(),
            base: campaign.base.clone(),
            expedition: campaign.expedition.clone(),
            ..default()
        };
        for (id, run) in &campaign.runs {
            if self.atlas.random_floor(id) {
                routes.stages.insert(id.clone(), run.unlocked_stage());
                Journey::clear_floor(&mut vendors, &mut world.triggers, id);
            } else {
                routes.runs.insert(id.clone(), run.clone());
            }
        }
        // UnitPlayer.load restores the curse from a game trigger. Runtime
        // status remains authoritative when a purification potion is used.
        if stats.alicorn {
            world.triggers.insert("alicorn".into());
        }
        if stats.effects.iter().any(|e| e.id == "curse") {
            world.triggers.insert("curse".into());
        }
        // Restoring discards the trial. Settle prizes before taking the
        // snapshot while vault limits and the current hand still apply.
        let mut bag = std::borrow::Cow::<Inventory>::Borrowed(bag);
        let pending_scripts = if let Some(scale) = self.journey.trial_scale(&self.room, &self.data)
        {
            let (xp, scripts) = trials::settle(
                &self.room,
                self.drops.iter().map(|(_, d)| d),
                loot::Collector {
                    owner: PlayerId::HOST,
                    rolls: &mut self.rolls.snapshot(),
                    data: &self.data,
                    catalog: &self.catalog,
                    stats,
                    feet: Vec2::ZERO,
                },
                (bag.to_mut(), self.real.elapsed()),
                (&self.journey.land.region, scale),
                (&mut campaign.book_drops.clone(), &mut world.triggers),
                |_| {},
            );
            if xp > 0 {
                character
                    .progress
                    .gain_with(xp, Some(&self.data.progression));
            }
            scripts
        } else {
            Vec::new()
        };
        Ok(Save {
            timestamp: timestamp()?,
            played: storage.played_ms(self.real.elapsed()),
            hud: self.story.hud_after_scene(),
            campaign: Campaign::snapshot(stats),
            growth: Growth::snapshot(stats, &bag, &self.catalog, &campaign.defeats),
            character,
            inventory: bag.snapshot(&self.catalog),
            world,
            memory: Memory {
                pending_scripts,
                notes: campaign.notes.clone(),
                visited,
                vendors,
                vault: vault_stacks(&bag, &self.catalog),
                objectives: campaign.objectives.clone(),
                routes,
            },
        })
    }

    fn capture_against(
        &self,
        base: &Region,
        vision: Option<&vision::Vision>,
    ) -> Result<JourneySave, String> {
        let mut rooms = self.journey.room_states(vision);
        rooms.capture(
            self.journey.scene.at,
            &self.room,
            self.props.iter(),
            self.drops.iter().map(|(_, drop)| drop),
        )?;
        #[cfg(feature = "coop")]
        if let Some(other) = &self.rooms {
            rooms.occupied(other)?;
        }
        Ok(rooms.snapshot(base)?)
    }

    fn restore(
        &mut self,
        commands: &mut Commands,
        storage: &mut Storage,
        mut save: Save,
    ) -> Result<Option<usize>, String> {
        let slot = save.campaign.entry_slot(self.party.is_some())?;
        let (played, hud) = (save.played, save.hud);
        let scripts = std::mem::take(&mut save.memory.pending_scripts);
        let mut ready = self.resources().prepare(save)?;
        ready.journey.restore_quest_links(&self.data, commands);
        let region = &ready.room.region;
        let story = StoryState::arrived(hud, region, ready.down, ready.journey.floor(region));
        self.install_campaign(commands, storage, ready, story, played);
        trials::resume_scripts(commands, scripts);
        Ok(slot)
    }

    fn install_campaign(
        &mut self,
        commands: &mut Commands,
        storage: &mut Storage,
        ready: Prepared,
        story: StoryState,
        played: u64,
    ) {
        let Prepared {
            journey,
            room,
            vision,
            drops,
            player,
            bag,
            mut stats,
            ..
        } = ready;
        storage.region.clone_from(&room.region);
        storage.checkpoint = journey.land.checkpoint;
        storage.started = self.real.elapsed();
        storage.played = played;
        storage.last_auto = self.fixed.elapsed();
        storage.last_auto_error = None;
        // Both starting a game and loading a slot arrive with full combat
        // reserves, once the restored outfit and its upgrades are known.
        stats.replenish_for_travel(&bag, &self.catalog, &self.data);
        // A paused menu can outlive the last fixed step. Do not deliver its
        // pending title or script actions to the character we are loading.
        commands.queue(|world: &mut World| {
            world.resource_mut::<Messages<LevelUp>>().clear();
            world.resource_mut::<Messages<Trigger>>().clear();
            world.resource_mut::<Messages<StoryRequest>>().clear();
            world.resource_mut::<Messages<StoryCommand>>().clear();
        });
        commands.entity(self.actor.0).despawn();
        let actor = spawn_actor(commands, &room, player, bag, stats);
        self.install_world(commands, actor, (journey, room, vision, drops), story);
        self.loaded.write(Loaded::Campaign);
    }

    fn install_world(
        &mut self,
        commands: &mut Commands,
        actor: Entity,
        (mut journey, mut room, vision, drops): (Journey, Room, vision::Vision, Vec<Drop>),
        story: StoryState,
    ) {
        for entity in self
            .scenery
            .iter()
            .chain(self.props.iter().map(|t| t.entity))
            .chain(self.drops.iter().map(|t| t.0))
        {
            commands.entity(entity).despawn();
        }
        room.refresh_residents(&journey, false);
        let residents = journey.take_residents(journey.scene.at);
        commands.queue(crate::breakable::reset_marks);
        spawn_environment(commands, &room, &journey, residents);
        // On<Add<Drop>> reads the bounds of the room being loaded.
        commands.insert_resource(room);
        loot::restore_floor(commands, drops);
        loot::restore_floor(commands, journey.take_floor());
        commands.insert_resource(story);
        commands.insert_resource(journey);
        commands.entity(actor).insert((
            vision.after_load(&self.vision),
            Focus::default(),
            Pointer::default(),
            swing::Swing::default(),
            ranged::Aim::default(),
            ShortcutWait::default(),
        ));
        commands.queue(crate::input::reset_session);
        commands.insert_resource(ranged::Flights::default());
    }
}

enum Pending {
    Save { update: SlotUpdate, requested: bool },
    Switch { slot: usize, preview: Slot },
    Memorial(usize),
}

impl Storage {
    // The file backend returns the preview immediately. IndexedDB publishes
    // the same preview only after its transaction succeeds.
    fn after_write<T>(&mut self, value: T, pending: impl FnOnce(T) -> Pending) -> Option<T> {
        if platform::DEFERRED {
            self.pending = Some(pending(value));
            None
        } else {
            Some(value)
        }
    }
}

impl Session<'_, '_> {
    // A paused menu keeps its request while IndexedDB is writing. Autosaves
    // leave input alone and use the location captured when the write started.
    fn resume(
        &mut self,
        storage: &mut Storage,
        menu: &mut Menu,
        opening: &mut Opening,
        focus: &mut Focus,
        levels: &mut MessageReader<LevelUp>,
    ) -> Option<bool> {
        let now = self.real.elapsed_secs_f64();
        if storage.pending.is_none() {
            if !opening.active && menu.browsing_saves() {
                match SaveTarget::selected() {
                    Ok(Some(source)) => {
                        menu.saves.as_mut()?.request = Some(SaveRequest::Load(source));
                    }
                    Err(error) => {
                        warn!("Read browser file: {error}");
                        menu.report("info/noLoadGame", now);
                    }
                    Ok(None) => {}
                }
            }
            return Some(false);
        }
        let result = match platform::committed() {
            Ok(false) => {
                if let Some(browser) = &mut menu.saves {
                    browser.auto_requested |= levels.read().count() != 0;
                }
                return None;
            }
            Ok(true) => Ok(()),
            Err(error) => Err(error.to_string()),
        };
        let browser = menu.saves.as_mut()?;
        match storage.pending.take()? {
            Pending::Memorial(slot) => {
                self.memorial(storage, menu, opening, slot, result);
                None
            }
            Pending::Switch { slot, preview } => {
                if let Err(error) = result {
                    browser.request = None;
                    storage.report_failure("single-life", Some(slot), &self.room, &error);
                    menu.report("info/noSaveGame", now);
                    return None;
                }
                browser.slots[slot] = preview;
                Some(true)
            }
            Pending::Save { update, requested } => {
                let manual = update.manual;
                if manual {
                    browser.request = None;
                }
                if let Err(error) = result {
                    // Retain a failed level-up request across the retry cooldown.
                    browser.auto_requested |= requested;
                    if manual {
                        storage.report_failure("save", Some(update.index), &self.room, &error);
                        menu.report("info/noSaveGame", now);
                    } else {
                        self.autosave_failed(storage, focus, Some(update.index), error);
                    }
                } else {
                    update.commit(storage, browser);
                    if manual {
                        menu.report("info/SaveGame", now);
                    }
                    menu.refresh_saves(&self.data);
                }
                Some(false)
            }
        }
    }
}

// A crossing or late hit can queue a script after StoryStep.
fn script_requested(requests: &Messages<StoryRequest>) -> bool {
    requests
        .get_cursor()
        .read(requests)
        .any(|r| matches!(r, StoryRequest::Script { .. } | StoryRequest::FromRoom(_)))
}

fn can_export(
    stats: &Vitals,
    story: &StoryState,
    triggers: &Messages<Trigger>,
    requests: &Messages<StoryRequest>,
) -> bool {
    story.can_save() && stats.health > 0. && triggers.is_empty() && !script_requested(requests)
}

fn process(
    _: NonSendMarker,
    mut commands: Commands,
    mut session: Session,
    language: Res<Language>,
    mut storage: ResMut<Storage>,
    (mut menu, mut opening): (ResMut<Menu>, ResMut<Opening>),
    mut clock: ResMut<Time<Virtual>>,
    mut focus: crate::LocalActor<&mut Focus>,
    mut levels: MessageReader<LevelUp>,
    triggers: Res<Messages<Trigger>>,
    requests: Res<Messages<StoryRequest>>,
    screen: Option<Res<LoadScreen>>,
) {
    let Some(saved_life) = session.resume(
        &mut storage,
        &mut menu,
        &mut opening,
        &mut focus,
        &mut levels,
    ) else {
        return;
    };
    let lost_focus = menu.unfocused && !storage.unfocused;
    storage.unfocused = menu.unfocused;
    let elapsed =
        (session.fixed.elapsed() - storage.last_auto).as_secs_f64() * f64::from(REFERENCE_HZ);
    if let Some(browser) = &mut menu.saves
        && std::mem::take(&mut browser.rescan)
    {
        browser.slots = storage.slots(&session.catalog, &session.data);
        menu.refresh_saves(&session.data);
    }
    if session.handle_opening(&mut commands, &mut storage, &mut menu, &mut opening) {
        levels.clear();
        return;
    }
    let browsing = menu.browsing_saves();
    let Some(browser) = &mut menu.saves else {
        return;
    };
    browser.played_secs = played_seconds(storage.played_ms(session.real.elapsed()));
    let multiplayer = session.party.is_some();
    if multiplayer {
        levels.clear();
        browser.auto_requested = false;
        if browser.request.is_none() {
            return;
        }
        // A solo load replaces the local actor and invalidates every seat.
        if matches!(
            browser.request,
            Some(SaveRequest::Load(_) | SaveRequest::Browse)
        ) {
            browser.request = None;
            menu.report("info/noAct", session.real.elapsed_secs_f64());
            return;
        }
    }
    // Retain a level-up request while a script owns input or play is paused.
    browser.auto_requested |= levels.read().count() != 0;
    let blocked = !can_export(&session.actor.2, &session.story, &triggers, &requests);
    if browser.loading() && screen.is_some_and(|s| !s.ready) {
        return;
    }
    // World.comLoad saves a single-life character before switching,
    // including a request to reload its own slot.
    if !multiplayer
        && !saved_life
        && let Some(slot) = browser.hardcore
        && matches!(
            browser.request,
            Some(SaveRequest::ReturnToTitle | SaveRequest::Load(_))
        )
    {
        if blocked {
            browser.request = None;
            menu.report("info/noAct", session.real.elapsed_secs_f64());
            return;
        }
        match session.save_life(&mut storage, slot) {
            Ok(preview) => {
                let Some(preview) =
                    storage.after_write(preview, |preview| Pending::Switch { slot, preview })
                else {
                    return;
                };
                browser.slots[slot] = preview;
            }
            Err(error) => {
                browser.request = None;
                storage.report_failure("single-life", Some(slot), &session.room, &error);
                menu.report("info/noSaveGame", session.real.elapsed_secs_f64());
                return;
            }
        }
    }
    let manual = browser.request.is_some();
    let (page, index, file_path) = if let Some(request) = browser.request.take() {
        match request {
            SaveRequest::ReturnToTitle => {
                menu.loaded();
                menu.install_saves(storage.scan(&session.catalog, &session.data));
                menu.pause_title(&mut clock);
                **focus = default();
                *session.story = default();
                *opening = Opening::title();
                commands.write_message(crate::pip::button_cue(3));
                commands.insert_resource(crate::client::title::Title::new(&language));
                return;
            }
            SaveRequest::Save(None) => (Page::Save, None, None),
            SaveRequest::Save(Some(SaveTarget::Slot(i))) => (Page::Save, Some(i), None),
            SaveRequest::Save(Some(SaveTarget::File(path))) => (Page::Save, None, Some(path)),
            SaveRequest::Load(SaveTarget::Slot(i)) => (Page::Load, Some(i), None),
            SaveRequest::Load(SaveTarget::File(path)) => (Page::Load, None, Some(path)),
            SaveRequest::Browse => {
                let started = Instant::now();
                match SaveTarget::choose(&language) {
                    Ok(source) => browser.request = source.map(SaveRequest::Load),
                    Err(error) => {
                        warn!("Open save dialog: {error}");
                        menu.report(
                            "info/noLoadGame",
                            session.real.elapsed_secs_f64() + started.elapsed().as_secs_f64(),
                        );
                    }
                }
                return;
            }
        }
    } else {
        // Don't replace the autosave being previewed. In particular, switching
        // away from the window between selecting a row and confirming must
        // never change what the user is about to load.
        if session.actor.2.progress.rules.debug || (browsing && browser.page == Some(Page::Load)) {
            return;
        }
        // A tall checkpoint volume can be entered mid-fall, before the
        // shorter dialogue trigger below. Let the landing resolve first.
        let checkpoint_changed = storage.checkpoint != session.journey.land.checkpoint;
        let landing = checkpoint_changed
            && session.journey.land.checkpoint.is_some()
            && session.actor.3.support.is_none();
        // World.onDeactivate and the periodic save both spare the last slot
        // during the alicorn sequence. Explicit requests still work.
        let background_save = !session.actor.2.alicorn && (lost_focus || elapsed > 5000.);
        if blocked
            || landing
            || !storage.autosave_ready(elapsed, browser.hardcore.is_some())
            || (!browser.auto_requested
                && !background_save
                && storage.region == session.room.region
                && !checkpoint_changed)
        {
            return;
        }
        (Page::Save, Some(browser.hardcore.unwrap_or(0)), None)
    };
    let now = session.real.elapsed_secs_f64();
    if page == Page::Save && (blocked || browser.hardcore.is_some_and(|slot| index != Some(slot))) {
        menu.report("info/noAct", now);
        return;
    }
    let started = Instant::now();
    let mut target = index;
    let result = (|| -> Result<Option<&'static str>, String> {
        let path = if let Some(i) = index {
            storage.path(i)
        } else if let Some(path) = file_path {
            target = storage.numbered_slot(&path);
            path
        } else {
            let stats = &session.actor.2;
            let Some(path) = platform::choose(Some((&stats.name, stats.progress.level)), &language)
                .map_err(|e| e.to_string())?
            else {
                return Ok(None);
            };
            // Confirm the final name, including any extension supplied by the picker.
            if platform::export_exists(&path).map_err(|e| e.to_string())? {
                menu.saves.as_mut().unwrap().selected = Some(SaveTarget::File(path));
                return Ok(None);
            }
            target = storage.numbered_slot(&path);
            path
        };
        if page == Page::Load {
            let save = storage
                .read(&path, target, session.resources())
                .map_err(|e| e.to_string())?;
            let single_life = session
                .restore(&mut commands, &mut storage, save)
                .map_err(|e| format!("restore: {e}"))?;
            let browser = menu.saves.as_mut().unwrap();
            browser.auto_requested = false;
            browser.hardcore = single_life;
            browser.played_secs = played_seconds(storage.played);
            menu.loaded();
            return Ok(None);
        }
        if multiplayer && target.is_some() {
            return Ok(Some("info/noAct"));
        }
        let save = session
            .snapshot(&storage)
            .map_err(|e| format!("snapshot: {e}"))?;
        let slot = target.map(|index| (index, &mut storage.verified));
        session.resources().write(&path, &save, slot)?;
        if let Some(i) = target {
            let browser = menu.saves.as_mut().unwrap();
            let update = SlotUpdate {
                index: i,
                preview: save.preview(&session.catalog),
                manual,
                region: session.room.region.clone(),
                checkpoint: session.journey.land.checkpoint,
                tick: session.fixed.elapsed(),
            };
            let requested =
                i == browser.hardcore.unwrap_or(0) && std::mem::take(&mut browser.auto_requested);
            let Some(update) =
                storage.after_write(update, |update| Pending::Save { update, requested })
            else {
                if manual {
                    browser.request = Some(SaveRequest::Save(Some(SaveTarget::Slot(i))));
                }
                return Ok(None);
            };
            update.commit(&mut storage, browser);
        }
        Ok(manual.then_some("info/SaveGame"))
    })();
    // Account for time spent in a synchronous file dialog.
    let now = now + started.elapsed().as_secs_f64();
    if menu.browsing_saves() {
        if index.is_none() || result.is_err() {
            menu.saves.as_mut().unwrap().slots = storage.slots(&session.catalog, &session.data);
        }
        menu.refresh_saves(&session.data);
    }
    match result {
        Ok(Some(message)) => menu.report(message, now),
        Ok(None) => {}
        Err(err) if !manual => session.autosave_failed(&mut storage, &mut focus, target, err),
        Err(err) => {
            let (action, key) = match page {
                Page::Load => ("load", "info/noLoadGame"),
                Page::Save => ("save", "info/noSaveGame"),
            };
            storage.report_failure(action, target, &session.room, &err);
            menu.report(key, now);
        }
    }
}

#[test]
fn single_life_skips_the_autosave_interval_but_delays_retries() {
    let mut storage = Storage::new(default(), default());
    assert!(!storage.autosave_ready(1., false));
    assert!(storage.autosave_ready(1., true));
    storage.last_auto_error = Some("disk full".into());
    assert!(!storage.autosave_ready(1., true));
    assert!(storage.autosave_ready(100., true));
}
