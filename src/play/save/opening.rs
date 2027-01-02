//! MainMenu commands are committed in PreUpdate, with the virtual clock
//! paused until the whole destination has been validated and installed.
use super::*;
use crate::{client::title::Title, progression::Rules, room::Appearance};

#[derive(Default, Resource)]
pub(crate) struct Opening {
    // Own the session while the title or single-life memorial is active.
    pub active: bool,
    pub request: Option<Start>,
    pub failure: Option<&'static str>,
}

impl Opening {
    pub(crate) fn title() -> Self {
        Self {
            active: true,
            ..default()
        }
    }

    // Called before PreUpdate when a fresh menu press dismisses the memorial.
    // On a write error give the save system another attempt, keeping the
    // previous, still living slot out of the browser until publication succeeds.
    pub(crate) fn dismiss_memorial(&mut self) -> bool {
        self.active = self.failure.take().is_none();
        self.active
    }
}

pub(super) fn pending_death(
    opening: Res<Opening>,
    stats: crate::LocalActor<&Vitals, With<Player>>,
) -> bool {
    !opening.active && stats.health <= 0. && stats.progress.rules.hardcore.is_some()
}

pub(crate) enum Start {
    New(NewGame),
    Load(SaveTarget),
}

#[derive(Clone)]
pub(crate) enum SaveTarget {
    Slot(usize),
    File(PathBuf),
}

impl SaveTarget {
    pub(crate) fn choose(language: &Language) -> io::Result<Option<Self>> {
        Ok(platform::choose(None, language)?.map(Self::File))
    }
}

#[derive(Clone)]
pub struct NewGame {
    pub name: String,
    pub appearance: Appearance,
    pub difficulty: u8,
    pub options: [bool; 6],
    pub slot: Option<usize>,
}

impl Default for NewGame {
    fn default() -> Self {
        Self {
            name: String::new(),
            appearance: default(),
            difficulty: 2,
            options: [false; 6],
            slot: None,
        }
    }
}

/// The transient menu selection and skip-tutorial flag expire on entry.
#[derive(Serialize, Deserialize)]
pub(super) struct Campaign {
    pub(super) name: String,
    pub(super) appearance: Appearance,
    pub(super) difficulty: u8,
    pub(super) rules: Rules,
    pub(super) armor: Option<String>,
    pub(super) dead: bool,
}

impl Default for Campaign {
    fn default() -> Self {
        Self {
            name: String::new(),
            appearance: default(),
            difficulty: 2,
            rules: default(),
            armor: None,
            dead: false,
        }
    }
}

impl Campaign {
    /// Single-life characters keep a dedicated local slot, even on file import.
    pub(super) fn entry_slot(&self, shared: bool) -> Result<Option<usize>, &'static str> {
        if shared && self.rules.hardcore.is_some() {
            return Err("single-life campaigns cannot join multiplayer");
        }
        if self.dead {
            return Err("ended single-life campaign");
        }
        Ok(self.rules.hardcore.map(usize::from))
    }

    pub(super) fn snapshot(stats: &Vitals) -> Self {
        Self {
            name: stats.name.clone(),
            appearance: stats.appearance,
            difficulty: stats.difficulty,
            rules: stats.progress.rules,
            armor: stats.previous_armor.clone(),
            dead: stats.progress.rules.hardcore.is_some() && stats.health <= 0.,
        }
    }

    pub(super) fn valid(&self) -> bool {
        self.difficulty <= 4
            && self.appearance.valid()
            && self
                .rules
                .hardcore
                .is_none_or(|slot| (1..=10).contains(&slot))
            && (!self.dead || self.rules.hardcore.is_some())
            && (!self.rules.debug || self.rules.hardcore.is_none())
            && !self.name.chars().any(char::is_control)
    }

    pub(super) fn apply(self, stats: &mut Vitals) {
        stats.name = self.name;
        stats.appearance = self.appearance;
        stats.difficulty = self.difficulty;
        stats.progress.rules = self.rules;
        stats.previous_armor = self.armor;
    }
}

impl NewGame {
    pub(super) fn campaign(self) -> Result<Campaign, &'static str> {
        let [
            _,
            single_life,
            fast_xp,
            random_growth,
            slow_learning,
            limited_weight,
        ] = self.options;
        let hardcore = if single_life {
            Some(
                self.slot
                    .and_then(|i| u8::try_from(i).ok())
                    .ok_or("missing single-life slot")?,
            )
        } else {
            None
        };
        let campaign = Campaign {
            name: self.name,
            difficulty: self.difficulty,
            appearance: self.appearance,
            rules: Rules {
                hardcore,
                fast_xp,
                random_growth,
                slow_learning,
                limited_weight,
                debug: false,
            },
            armor: None,
            dead: false,
        };
        campaign
            .valid()
            .then_some(campaign)
            .ok_or("invalid campaign options")
    }
}

impl Browser {
    /// MainMenu.funContGame scans from the autosave, retaining the first
    /// slot on a tie. A dead single-life character is a record only.
    pub(crate) fn latest(&self) -> Option<usize> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| Some((slot.playable()?.timestamp, std::cmp::Reverse(i))))
            .max()
            .map(|(_, std::cmp::Reverse(i))| i)
    }
}

impl Region {
    /// Called on uninitialized region data before Journey::enter or restore.
    /// A later species substitution keeps the placement's difficulty.
    pub(super) fn for_campaign(mut self, difficulty: u8) -> Self {
        // Location.createObj grants return travel on easy settings, plus a
        // one-in-three roll on normal expeditions. Use a separate, stable
        // floor stream so a reload cannot change a lit return point.
        let mut returns = self
            .run
            .as_ref()
            .map(|run| fastrand::Rng::with_seed(run.seed).fork());
        for (&at, room) in &mut self.rooms {
            // Fixed maps also offer a way back at existing entrance terminals.
            let entrance = self.run.is_none() && at == self.start;
            for point in room
                .objects
                .iter_mut()
                .filter(|o| o.kind == Kind::Checkpoint)
            {
                point.teleporter |= difficulty <= 1
                    || entrance && !point.main && point.visible_checkpoint()
                    || difficulty == 2 && returns.as_mut().is_some_and(|rng| rng.f32() < 0.33);
            }
        }
        let delta = difficulty as i8 - 2;
        if delta != 0 {
            for object in self
                .rooms
                .values_mut()
                .flat_map(|r| &mut r.objects)
                .chain(self.encounters.values_mut())
            {
                if let Some(actor) = &mut object.actor {
                    actor.campaign = delta;
                }
            }
        }
        self
    }
}

#[test]
#[ignore = "requires the compiled fixed maps"]
fn fixed_entrance_checkpoints_offer_return_after_activation() {
    for id in ["raiders", "hql", "post"] {
        let region = crate::content::test_land(id).for_campaign(4);
        let (mut journey, mut room) = Journey::enter(region, None).unwrap();
        journey.reach_home();
        let point = room
            .objects
            .iter_mut()
            .find(|o| o.visible_checkpoint())
            .unwrap();
        assert!(point.checkpoint_destination(&journey).is_none());
        point.opened = true;
        journey.land.checkpoint = Some((journey.scene.at, point.checkpoint_feet()));
        assert_eq!(
            point.checkpoint_destination(&journey).as_deref(),
            Some(Journey::HOME)
        );

        // A regular save point gains the same return action as soon as the map clears.
        point.teleporter = false;
        assert!(!point.offers_action(&journey));
        journey
            .campaign
            .write()
            .triggers
            .insert(format!("passed_{id}"));
        assert_eq!(
            point.checkpoint_destination(&journey).as_deref(),
            Some(Journey::HOME)
        );
        journey.campaign.write().triggers.insert("noreturn".into());
        assert!(!point.offers_action(&journey));
    }
}

impl SaveData<'_> {
    pub(super) fn start(self, campaign: Campaign, skip: bool) -> Result<Prepared, String> {
        // Game.init: skipping starts at the Resistance itself, never a
        // later room in the underground training area.
        let id = if skip { Journey::HOME } else { "begin" };
        let region = self
            .atlas
            .region(id, &default(), None)?
            .for_campaign(campaign.difficulty);
        let (mut journey, room) = Journey::enter(region, None)?;
        if skip {
            journey
                .campaign
                .write()
                .triggers
                .insert("dial_dialCalam2".into());
        }
        let (player, down) = arrival(&journey, &room, false)?;
        let mut stats = Vitals::new(self.data.physiology);
        campaign.apply(&mut stats);
        stats.medical = room.base;
        if skip {
            stats.progress.perks.insert("levitation".into(), 1);
        }
        stats.recalculate(self.data);
        let bag = Inventory::new_game(self.catalog, skip);
        // The title pauses fixed time. Rendering can precede the first step.
        let mut vision = vision::Vision::default();
        vision.enter(&room, journey.scene.at, &player);
        Ok(Prepared {
            journey,
            room,
            vision,
            drops: Vec::new(),
            player,
            down,
            bag,
            stats,
        })
    }
}

impl Session<'_, '_> {
    pub(super) fn new_game(
        &mut self,
        commands: &mut Commands,
        storage: &mut Storage,
        setup: NewGame,
    ) -> Result<Option<usize>, String> {
        let multiplayer = self.party.is_some();
        let skip = multiplayer || setup.options[0];
        let campaign = setup.campaign()?;
        let slot = campaign.entry_slot(multiplayer)?;
        if let Some(i) = slot
            && platform::exists(&storage.path(i)).map_err(|e| e.to_string())?
        {
            return Err("single-life slot no longer empty".into());
        }
        let ready = self.resources().start(campaign, skip)?;
        let story = if skip {
            StoryState::arrived(true, &ready.room.region, ready.down, None)
        } else {
            StoryState::tutorial()
        };
        self.install_campaign(commands, storage, ready, story, 0);
        Ok(slot)
    }

    fn open(
        &mut self,
        commands: &mut Commands,
        storage: &mut Storage,
        menu: &mut Menu,
        request: Start,
    ) -> Result<(), String> {
        let slot = match request {
            Start::New(setup) => self.new_game(commands, storage, setup)?,
            Start::Load(source) => {
                let (path, slot) = match source {
                    SaveTarget::Slot(i) if i <= 10 => (storage.path(i), Some(i)),
                    SaveTarget::Slot(_) => return Err("unknown slot".into()),
                    SaveTarget::File(path) => (path, None),
                };
                let save = storage
                    .read(&path, slot, self.resources())
                    .map_err(|e| e.to_string())?;
                self.restore(commands, storage, save)?
            }
        };
        if let Some(browser) = &mut menu.saves {
            browser.hardcore = slot;
            browser.played_secs = played_seconds(storage.played);
            browser.auto_requested = slot.is_some() && storage.played == 0;
        }
        menu.loaded();
        storage.unfocused = false;
        commands.remove_resource::<Title>();
        commands.queue(|world: &mut World| world.resource_mut::<Opening>().active = false);
        Ok(())
    }

    pub(super) fn handle_opening(
        &mut self,
        commands: &mut Commands,
        storage: &mut Storage,
        menu: &mut Menu,
        opening: &mut Opening,
    ) -> bool {
        if opening.active {
            if let Some(request) = opening.request.take() {
                let target = match &request {
                    Start::Load(SaveTarget::Slot(index)) => Some(*index),
                    Start::Load(_) => None,
                    Start::New(setup) => setup.slot,
                };
                opening.failure = None;
                if let Err(error) = self.open(commands, storage, menu, request) {
                    storage.report_failure("open", target, &self.room, &error);
                    opening.failure = Some("info/noLoadGame");
                    if let Some(browser) = &mut menu.saves {
                        browser.slots = storage.slots(&self.catalog, &self.data);
                    }
                }
            }
            return true;
        }
        let stats = &self.actor.2;
        if self.party.is_none()
            && let Some(slot) = stats.progress.rules.hardcore.filter(|_| stats.health <= 0.)
        {
            // UnitPlayer.die saves a memorial in the only permitted slot.
            // Never overwrite another slot or perform a checkpoint revival.
            let index = usize::from(slot);
            let result = self.save_life(storage, index).map(|_| ());
            menu.loaded();
            if result.is_ok() && storage.after_write(index, Pending::Memorial).is_none() {
                return true;
            }
            self.memorial(storage, menu, opening, index, result);
            return true;
        }
        false
    }

    pub(super) fn memorial(
        &mut self,
        storage: &Storage,
        menu: &mut Menu,
        opening: &mut Opening,
        index: usize,
        result: Result<(), String>,
    ) {
        opening.active = true;
        opening.failure = result.err().map(|error| {
            storage.report_failure("single-life", Some(index), &self.room, &error);
            "info/noSaveGame"
        });
        let notice = if self.actor.2.emergency() {
            "hardDie2"
        } else {
            "hardDie"
        };
        self.story.show_memorial(opening.failure.unwrap_or(notice));
        if opening.failure.is_none()
            && let Some(browser) = &mut menu.saves
        {
            browser.slots = storage.slots(&self.catalog, &self.data);
            browser.hardcore = None;
            browser.selected = Some(SaveTarget::Slot(index));
            browser.auto_requested = false;
        }
    }
}

#[test]
#[ignore = "requires the compiled game data"]
fn return_to_title_pauses_the_session_and_discards_pending_saves() {
    use bevy::ecs::system::RunSystemOnce;

    let (mut world, ..) = strike::mortal_target();
    world.init_resource::<Time<Real>>();
    world.init_resource::<Time<Virtual>>();
    world.init_resource::<Language>();
    world.init_resource::<StoryState>();
    world.init_resource::<Opening>();
    world.init_resource::<Messages<Loaded>>();
    world.init_resource::<Messages<Cue>>();
    world.init_resource::<Messages<LevelUp>>();
    world.init_resource::<Messages<StoryRequest>>();
    world.init_resource::<Atlas>();
    let profile = std::env::temp_dir().join(format!("remains-title-{}", std::process::id()));
    world.insert_resource(Storage::new(profile, default()));
    let mut menu = Menu::default();
    menu.open = true;
    menu.install_saves(Browser {
        request: Some(SaveRequest::ReturnToTitle),
        auto_requested: true,
        selected: Some(SaveTarget::Slot(2)),
        ..default()
    });
    world.insert_resource(menu);
    world.run_system_once(process).unwrap();
    assert!(world.contains_resource::<Title>());
    assert!(world.resource::<Opening>().active);
    assert!(world.resource::<Time<Virtual>>().is_paused());
    let menu = world.resource::<Menu>();
    assert!(!menu.open);
    let slots = menu.saves.as_ref().unwrap();
    assert!(slots.request.is_none() && slots.selected.is_none() && !slots.auto_requested);
}

#[test]
fn single_life_retries_a_failed_memorial_before_opening_load() {
    use bevy::ecs::system::RunSystemOnce;

    let mut world = World::new();
    world.init_resource::<Opening>();
    let mut stats = Vitals::new(PipData::default().physiology);
    stats.progress.rules.hardcore = Some(3);
    let player = world.spawn((Player::new(Vec2::ZERO), stats)).id();
    assert!(!world.run_system_once(pending_death).unwrap());
    world.get_mut::<Vitals>(player).unwrap().health = 0.;
    assert!(world.run_system_once(pending_death).unwrap());

    // A failed write stays on screen without hammering the disk every tick.
    *world.resource_mut::<Opening>() = Opening {
        active: true,
        failure: Some("info/noSaveGame"),
        ..default()
    };
    assert!(!world.run_system_once(pending_death).unwrap());
    assert!(!world.resource_mut::<Opening>().dismiss_memorial());
    assert!(world.run_system_once(pending_death).unwrap());
    world.resource_mut::<Opening>().active = true;
    assert!(world.resource_mut::<Opening>().dismiss_memorial());
    assert!(!world.run_system_once(pending_death).unwrap());
}

#[test]
fn character_rules_apply_to_starting_health_and_level_growth() {
    let mut data = PipData::default();
    for (difficulty, (start, increment)) in [
        (200., 25.),
        (150., 25.),
        (100., 20.),
        (70., 15.),
        (40., 10.),
    ]
    .into_iter()
    .enumerate()
    {
        let mut stats = Vitals::new(data.physiology);
        let setup = NewGame {
            difficulty: difficulty as u8,
            ..default()
        };
        setup.campaign().unwrap().apply(&mut stats);
        stats.recalculate(&data);
        assert_eq!((stats.health, stats.max_health), (start, start));
        assert_eq!(stats.progress.remaining(), 5000);
        stats.progress.gain(5000);
        stats.recalculate(&data);
        assert_eq!(stats.health, start + increment);
        assert_eq!(stats.progress.skill_points, 5);
    }

    let mut setup = NewGame {
        options: [true; 6],
        ..default()
    };
    for slot in [None, Some(0), Some(11)] {
        setup.slot = slot;
        assert!(setup.clone().campaign().is_err());
    }
    setup.slot = Some(10);
    let mut stats = Vitals::new(data.physiology);
    setup.campaign().unwrap().apply(&mut stats);
    let p = &mut stats.progress;
    assert_eq!(p.remaining(), 3000);
    assert_eq!(p.rules.hardcore, Some(10));
    assert!(p.rules.limited_weight);
    for (name, perk) in [("medic", false), ("levitation", true)] {
        data.progression
            .abilities
            .push(crate::progression::Ability {
                id: name.into(),
                perk,
                reward_only: false,
                advanced: false,
                limit: if perk { 1 } else { 20 },
                requirements: vec![],
                curves: vec![],
            });
    }
    p.gain_with(3000, Some(&data.progression));
    assert_eq!((p.level, p.skill_points, p.perk_points), (2, 0, 0));
    assert_eq!((p.points("medic"), p.perk("levitation")), (3, 1));
    assert!(p.valid(&data.progression));
    stats.health = 0.;
    assert!(Campaign::snapshot(&stats).dead);
}

#[test]
fn continue_skips_ended_or_invalid_slots_and_prefers_autosave_on_ties() {
    let mut browser = Browser::default();
    let slot = |timestamp, dead| {
        Slot::Saved(Preview {
            timestamp,
            dead,
            hardcore: dead,
            name: String::new(),
            difficulty: 2,
            appearance: default(),
            random_growth: false,
            limited_weight: false,
            date: String::new(),
            level: 1,
            played: String::new(),
            land: String::new(),
            outfit: None,
        })
    };
    browser.slots[3] = Slot::Invalid;
    browser.slots[1] = slot(42, true);
    assert_eq!(browser.latest(), None);
    browser.slots[7] = slot(21, false);
    assert_eq!(browser.latest(), Some(7));
    browser.slots[0] = slot(21, false);
    assert_eq!(browser.latest(), Some(0));
}
