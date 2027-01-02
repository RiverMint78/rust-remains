//! Inventory owns its input. Only a solo campaign also pauses the world.
use crate::{
    catalog::{Catalog, Id, Kind, Role},
    client::title::{Control as MirrorControl, Editor as Mirror},
    input::{Action, Bindings, Controls, InputButton, UiCapture},
    inventory::{Inventory, SelectionRules, SelectionSource},
    motor::Player,
    pip_data::{CraftStation, Entry, PipData},
    play::save::{Browser, MapTravel, Page, SaveRequest, SaveTarget},
    play::summon::pet::Kind as Pet,
    play::{
        Cue, Drop, Focus, Journey, LandEntry, NumberKind, PlayerId, QuestUpdate, Vitals,
        items::{Activation, ItemData, ItemEffects, ItemUse, Remedy, can_manage, weapon_rules},
    },
    room::{Language, LootSpec, Quantity, Room},
    story::{Lessons, StoryCommand, StoryState},
};
use bevy::{
    app::FixedMain,
    ecs::{schedule::ScheduleLabel, system::SystemParam},
    prelude::*,
    window::WindowEvent,
};
use std::collections::{BTreeMap, HashSet};

mod bestiary;
mod clinic;
mod controls;
mod journal;
mod maps;
mod options;
mod scroll;
mod selector;
pub(crate) use selector::Selector;
mod stand;
mod status;
mod trade;
pub(crate) use crate::play::trade::OpenTrade;
mod vault;
mod view;
pub(crate) use view::{FitLine, save_preview};
mod surface;
#[cfg(feature = "coop")]
mod window;
mod work;
pub(crate) use crate::play::items::WorkAt;
#[cfg(feature = "coop")]
pub(crate) use {view::stand::Silhouette, window::PipBuck};

#[derive(Clone, Copy)]
pub(crate) enum Panel {
    Station(CraftStation, WorkAt),
    Map,
    Stand,
    Terminal(u8),
}

#[derive(Message, Clone)]
pub(crate) struct OpenPanel(pub PlayerId, pub Panel);

impl OpenPanel {
    pub(crate) fn portable(owner: PlayerId, id: Id, station: CraftStation) -> Self {
        Self(owner, Panel::Station(station, WorkAt::Portable(id)))
    }
}

#[derive(Message, Clone)]
pub(crate) struct OpenReturnRune(pub PlayerId, pub Id);

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct PipInput;

// Share message cursors between fixed steps and frames with no simulation
// (including trades and crafting while the Pip-Buck is already open).
#[derive(ScheduleLabel, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct OpenPanels;

pub(crate) fn open_panels(world: &mut World) {
    world.run_schedule(OpenPanels);
}

fn pause_between_steps(world: &mut World) {
    if world.contains_resource::<crate::play::PartyRules>() {
        return;
    }
    let fixed = world.resource::<Time<Fixed>>();
    let whole_steps = fixed.timestep() * fixed.overstep_fraction_f64() as u32;
    if whole_steps.is_zero() {
        return;
    }
    // FixedLast has settled the room and rewards. Pausing virtual time alone
    // cannot stop the steps Bevy already accumulated for this display frame.
    open_panels(world);
    if world.resource::<Menu>().open || world.resource::<Lessons>().active() {
        world
            .resource_mut::<Time<Fixed>>()
            .discard_overstep(whole_steps);
    }
}

#[test]
fn a_panel_stops_the_fixed_batch_and_consumes_each_request_once() {
    let fixed = Time::<Fixed>::from_hz(f64::from(crate::SIMULATION_HZ));
    let step = fixed.timestep();
    let mut app = App::new();
    app.init_resource::<Time>()
        .init_resource::<Time<Virtual>>()
        .insert_resource(fixed)
        .init_resource::<Menu>()
        .init_resource::<Lessons>()
        .add_message::<OpenPanel>()
        .add_systems(
            FixedLast,
            |clock: Res<Time<Fixed>>, mut pages: MessageWriter<OpenPanel>| {
                if clock.elapsed() == clock.timestep() * 2 {
                    pages.write(OpenPanel(PlayerId::HOST, Panel::Map));
                }
            },
        )
        .add_systems(
            FixedMain,
            pause_between_steps.after(FixedMain::run_fixed_main),
        )
        .add_systems(
            OpenPanels,
            |mut pages: MessageReader<OpenPanel>, mut menu: ResMut<Menu>| {
                if pages.read().count() > 0 {
                    menu.open = true;
                }
            },
        )
        .add_systems(RunFixedMainLoop, open_panels);
    let world = app.world_mut();
    world
        .resource_mut::<Time<Virtual>>()
        .advance_by(step * 4 + step / 2);
    bevy::time::run_fixed_main_schedule(world);
    let fixed = world.resource::<Time<Fixed>>();
    assert_eq!(fixed.elapsed(), step * 2);
    assert_eq!(fixed.overstep(), step / 2);
    assert!(world.resource::<Menu>().open);
    world.resource_mut::<Menu>().close();
    world.run_schedule(RunFixedMainLoop);
    assert!(!world.resource::<Menu>().open);
    world.write_message(OpenPanel(PlayerId::HOST, Panel::Map));
    world.run_schedule(RunFixedMainLoop);
    assert!(world.resource::<Menu>().open);
    {
        world.init_resource::<crate::play::PartyRules>();
        world.resource_mut::<Time<Virtual>>().advance_by(step * 4);
        bevy::time::run_fixed_main_schedule(world);
        assert_eq!(world.resource::<Time<Fixed>>().elapsed(), step * 6);
    }
}

// Weapon.avail drives the picker, inventory and HUD tint. Directly equipping a
// weapon is still allowed, even if the player cannot fire it yet.
pub(crate) fn weapon_restricted(data: &PipData, item: &Entry, stats: &Vitals) -> bool {
    item.weapon_restriction(&stats.progress, data.toss.get(&item.id))
        .is_some()
}

pub(crate) struct PipPlugin {
    pub watch_focus: bool,
}

pub(crate) fn install_layout(app: &mut App) {
    app.add_systems(
        PostUpdate,
        view::fit_lines
            .after(bevy::ui::UiSystems::Content)
            .before(bevy::ui::UiSystems::Layout),
    );
}

impl Plugin for PipPlugin {
    fn build(&self, app: &mut App) {
        install_layout(app);
        material(app);
        install_menu(app, self.watch_focus);
    }
}

pub(crate) use view::stand::install as material;
fn menu_systems(schedule: &mut Schedule) {
    schedule.add_systems((
        (view::draw, view::sync_rows, view::inspect, scroll::sync).chain(),
        (maps::populate, maps::position).chain().after(view::draw),
        options::sync.after(view::draw),
        view::animate_signs.after(view::draw),
        selector::draw,
    ));
}

#[cfg(feature = "coop")]
pub(crate) fn install_session(app: &mut App) {
    app.init_resource::<Menu>()
        .init_resource::<crate::client::console::Console>()
        .edit_schedule(Update, menu_systems)
        .add_systems(Update, maps::party::show.after(maps::position))
        .add_systems(Update, scroll::measure.after(scroll::sync))
        .add_systems(
            RunFixedMainLoop,
            open_panels.after(RunFixedMainLoopSystems::AfterFixedMainLoop),
        );
}

fn install_menu(app: &mut App, watch_focus: bool) {
    app.insert_resource(Menu {
        tab: 1,
        watch_focus,
        ..default()
    })
    .init_resource::<crate::client::console::Console>()
    .add_systems(FixedPreUpdate, work::rewards)
    .add_systems(OpenPanels, scripted_page)
    .edit_schedule(OpenPanels, crate::serial_executor)
    .add_systems(
        FixedMain,
        pause_between_steps.after(FixedMain::run_fixed_main),
    )
    .add_systems(
        First,
        process.in_set(PipInput).before(bevy::time::TimeSystems),
    )
    // Resolve the final step's requests before any view samples the menu.
    // This also runs on paused frames when gear can still change.
    .add_systems(
        RunFixedMainLoop,
        (
            (crate::magazine::initialize, crate::play::health::carried)
                .run_if(|menu: Res<Menu>| menu.open),
            open_panels,
        )
            .chain()
            .after(RunFixedMainLoopSystems::AfterFixedMainLoop),
    )
    .edit_schedule(Update, menu_systems)
    .add_systems(
        PostUpdate,
        scroll::measure.after(bevy::ui::UiSystems::Layout),
    );
}

// PipPageInv.tips. The first name of each group is also the filter glyph.
const FILTERS: [&[&[&str]]; 5] = [
    &[&[], &["w1"], &["w2"], &["w4"], &["w5"], &["w6"], &["w3"]],
    &[&[], &["armor1"], &["armor3"]],
    &[
        &[],
        &["med"],
        &["him", "pot"],
        &["food"],
        &["equip", "spell"],
        &["book", "sphera", "note"],
        &["paint"],
    ],
    &[
        &[],
        &["valuables", "money"],
        &["spec", "key"],
        &["impl", "art", "instr", "equip"],
        &["stuff", "compa", "compw", "compe", "compm"],
        &["compp", "food"],
        &["scheme"],
    ],
    &[&[], &["a"], &["e"]],
];
const ROWS: usize = 18;
// PipPageOpt places logText at (20,85) inside the page. The text field
// measures 850 x 550 with 12-point type and two pixels of leading.
const LOG_LINE: f32 = 16.;
const LOG_ROWS: usize = (550. / LOG_LINE) as usize;
const ROW_HEIGHT: f32 = 30.;
const TAB_WIDTH: f32 = 140.;
const FILTER_WIDTH: f32 = 32.;
const INVENTORY: Vec2 = vec2(0., 78.);
const CLOSE: Vec2 = vec2(13., 557.95);
// PipPage.setStyle also styles journal notes and the S.A.T.S. command strip.
pub(crate) const YELLOW: Color = Color::srgb_u8(255, 255, 51);

fn batch_size(ctrl: bool, shift: bool) -> Option<u32> {
    ctrl.then_some(if shift { 100 } else { 10 })
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Section {
    #[default]
    Status,
    Inventory,
    Journal,
    Work,
    Trade,
    Vault,
    Appearance,
    Stand,
    Options,
    AutoTake,
    Controls,
    Log,
}

// The row identity is shared by the painter, hit testing, inspection and
// activation. Use a catalog identity where changing the list can reorder it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Line {
    Item(Id),
    Vault(Id),
    Trade(Id),
    Task(trade::Task),
    Recipe(usize),
    Maintain(Id),
    Stat(usize),
    Journal(usize),
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Target {
    #[default]
    Outside,
    Section(Section),
    Row(Line),
    Exhibit(Id),
    ChoosePerk,
    CancelPerk,
    SpendPoints,
    AcceptAll,
    Travel,
    MapButton(&'static str),
    Mirror(MirrorControl),
    Saves,
    SaveTab(Page),
    Binding(Action, bool),
    Fullscreen,
    Preference(options::Toggle, bool),
    Selector(options::Selector, Option<crate::options::Step>),
    Volume(crate::sound::Channel),
    Slot(usize),
    ConfirmSlot,
    File,
    ReturnTitle,
    ResetBindings,
    Close,
    Tab(u8),
    TradeTab(trade::Tab),
    Clinic(clinic::Service, clinic::Treatment),
    SelectValuables,
    Transaction,
    Filter(usize),
    VaultCount(Id, vault::Part),
    StoreAll,
    ShowHidden,
    ReturnRune,
    Discard,
    Help,
    Mass,
}

// The inventory has a single confirmation button. Changing the pending
// action must never leave a previous discard attached to a return rune.
#[derive(Default)]
enum InventoryAction {
    #[default]
    None,
    Discard(BTreeMap<Id, u32>),
    ReturnRune,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum MenuMode {
    #[default]
    Game,
    Title,
    Defeat,
}

// A live window addresses a specific actor. Its shell handles console,
// fullscreen shortcuts and S.A.T.S. input while simulation continues.
#[derive(Clone, Copy)]
struct LiveWindow {
    actor: Entity,
    window: WindowSample,
    frame_delta: f32,
}

// Input carries no camera, window entity or image handles across worlds.
#[derive(Clone, Copy, Default)]
struct WindowSample {
    size: Vec2,
    scale: f32,
    cursor: Option<Vec2>,
    windowed: bool,
}

impl From<&Window> for WindowSample {
    fn from(window: &Window) -> Self {
        Self {
            size: window.size(),
            scale: window.scale_factor(),
            cursor: window.cursor_position(),
            windowed: matches!(window.mode, bevy::window::WindowMode::Windowed),
        }
    }
}

#[derive(Default, Resource)]
pub(crate) struct Menu {
    live: Option<LiveWindow>,
    pub(crate) owner: PlayerId,
    pub(crate) camera: Option<Entity>,
    pub(crate) saves: Option<Browser>,
    watch_focus: bool,
    mode: MenuMode,
    paused_here: bool,
    pub(crate) unfocused: bool,
    pub(crate) open: bool,
    dirty: bool,
    section: Section,
    status: status::Status,
    journal: journal::Journal,
    work: work::Station,
    trade: trade::TradePage,
    vault: vault::Vault,
    stand: stand::Stand,
    mirror: Option<Mirror>,
    pub(crate) new_game_appearance: crate::room::Appearance,
    received: Vec<(Id, u32)>,
    scroll: scroll::State,
    played_secs: u64,
    tab: u8,
    filters: [usize; 5],
    offset: usize,
    hidden: bool,
    limited_weight: bool,
    access_hidden: bool,
    inspected: Target,
    detail: scroll::Detail,
    mark_timer: Option<(Id, f64)>,
    keys: HashSet<InputButton>,
    listening: Option<(Action, bool)>,
    stage: view::Stage,
    frame_images: BTreeMap<String, Handle<Image>>,
    cursor: Option<Vec2>,
    hover: Target,
    pressed: Option<(Target, MouseButton)>,
    rows: Vec<Id>,
    changed_items: HashSet<Id>,
    show_hidden_button: bool,
    inventory_action: InventoryAction,
    log_len: usize,
    notice: Option<(&'static str, f64)>,
    confirm_title: bool,
    toggle_fullscreen: bool,
}

impl ItemData<'_> {
    fn rune_target(
        &self,
        atlas: &crate::play::save::Atlas,
        bag: &Inventory,
    ) -> Result<String, &'static str> {
        atlas
            .rune_target(&self.journey, &self.room.region, bag, &self.catalog)
            .map(|(base, _)| base)
    }

    pub(crate) fn confirm_return(
        &self,
        atlas: &crate::play::save::Atlas,
        bag: &Inventory,
        focus: &mut Focus,
    ) -> bool {
        if let Err(reason) = self.rune_target(atlas, bag) {
            focus.notify(reason);
            return false;
        }
        true
    }
}

#[derive(SystemParam, Deref)]
pub(crate) struct Content<'w, 's> {
    #[deref]
    items: ItemData<'w>,
    atlas: Res<'w, crate::play::save::Atlas>,
    lang: Res<'w, Language>,
    pub(crate) keys: Res<'w, Bindings>,
    story: Res<'w, crate::story::Content>,
    history: Query<'w, 's, &'static crate::hud::info::History>,
}

impl Content<'_, '_> {
    fn history(&self, menu: &Menu) -> &[crate::hud::info::Line] {
        let history = match menu.camera {
            Some(id) => self.history.get(id).unwrap(),
            None => self.history.single().unwrap(),
        };
        &history.0
    }

    fn owned_owl(&self, bag: &Inventory) -> Option<Id> {
        self.catalog
            .find(Kind::Item, "owl", 0)
            .filter(|&id| bag.quantity(id) > 0)
    }

    fn map_travel(&self, id: &str) -> MapTravel {
        self.atlas
            .map_travel(id, &self.room.region, &self.journey, &self.data)
    }

    fn character<'a>(&'a self, name: &'a str) -> &'a str {
        if name.is_empty() {
            self.text("unit/littlepip")
        } else {
            name
        }
    }
    pub(crate) fn text(&self, key: &str) -> &str {
        self.lang.0.get(key).map_or("", |(s, _)| s)
    }
    fn pip(&self, key: &str) -> &str {
        self.text(&format!("pip/{key}"))
    }
    fn unavailable(&self, id: Id, bag: &Inventory, stats: &Vitals) -> bool {
        let item = self.entry(id);
        if item.kind != Kind::Weapon || self.catalog.get(id).role == Role::Spell {
            return false;
        }
        bag.durability(id).is_some_and(|hp| hp <= 0.) || weapon_restricted(&self.data, item, stats)
    }
    pub(crate) fn name(&self, id: Id) -> &str {
        let key = self.key(id);
        let variant = self.catalog.get(id).variant;
        if variant > 0 {
            let variant_name = self.text(&format!("{key}^{variant}"));
            if !variant_name.is_empty() {
                return variant_name;
            }
        }
        self.text(&key)
    }
    fn gear_name(&self, id: Id, bag: &Inventory) -> std::borrow::Cow<'_, str> {
        let name = self.name(id);
        match bag.armor_level(id) {
            0 => name.into(),
            level => format!("{name} - {level}").into(),
        }
    }
    fn category(&self, item: &Entry) -> &str {
        let cat = self.pip(&item.category);
        if cat.is_empty() {
            self.pip("stuff")
        } else {
            cat
        }
    }
    /// Index only the ammunition families used by the displayed weapons.
    /// A weapon can consume crafting parts or scrap, so use the same
    /// base-to-ammo relation as magazine compatibility, independent of tab.
    pub(crate) fn item_counts<'a>(
        &'a self,
        bag: &'a Inventory,
        visible: impl Iterator<Item = Id> + 'a,
    ) -> impl Fn(Id) -> Option<u32> + 'a {
        let reserves = std::cell::LazyCell::new(move || {
            let mut totals = BTreeMap::<&str, u32>::new();
            for id in visible {
                let ammo = self.entry(id).ammo.as_str();
                if !ammo.is_empty() {
                    totals.insert(ammo, 0);
                }
            }
            for (id, n) in bag.stacks() {
                if let Some(total) = totals.get_mut(self.entry(id).base.as_str()) {
                    *total = total.saturating_add(n);
                }
            }
            totals
        });
        move |id| {
            let entry = self.entry(id);
            if entry.kind == Kind::Item {
                Some(bag.quantity(id))
            } else if self.data.toss.contains_key(&entry.id) {
                self.catalog
                    .find(Kind::Item, &entry.id, 0)
                    .map(|id| bag.quantity(id))
            } else if !entry.ammo.is_empty() {
                let reserve = reserves
                    .get(entry.ammo.as_str())
                    .copied()
                    .unwrap_or_default();
                Some(bag.loaded(id).saturating_add(reserve))
            } else {
                None
            }
        }
    }
}

impl Browser {
    fn file_allowed(&self) -> bool {
        self.page
            .is_some_and(|page| page == Page::Load || self.hardcore.is_none())
    }

    fn selectable(&self, index: usize) -> bool {
        // PipPageOpt permits overwriting any slot in a normal game, including
        // the autosave. Loading requires an actual save at that index.
        match (self.page, self.slots.get(index)) {
            (Some(Page::Save), Some(_)) => self.hardcore.is_none_or(|slot| slot == index),
            (Some(Page::Load), Some(slot)) => slot.playable().is_some(),
            _ => false,
        }
    }

    fn selection(&self) -> Option<&SaveTarget> {
        self.selected.as_ref().filter(|target| match target {
            SaveTarget::Slot(i) => self.selectable(*i),
            SaveTarget::File(_) => self.page == Some(Page::Save) && self.file_allowed(),
        })
    }

    fn request_for(&self, target: Target) -> Option<SaveRequest> {
        let selection = match target {
            Target::File if self.file_allowed() => None,
            Target::ConfirmSlot => Some(self.selection()?.clone()),
            _ => return None,
        };
        Some(match (self.page?, selection) {
            (Page::Save, target) => SaveRequest::Save(target),
            (Page::Load, Some(source)) => SaveRequest::Load(source),
            (Page::Load, None) => SaveRequest::Browse,
        })
    }
}

impl Menu {
    fn actor<'w, 's, D: bevy::ecs::query::IterQueryData>(
        &self,
        query: Query<'w, 's, D>,
    ) -> Option<D::Item<'w, 's>> {
        match self.live {
            Some(view) => query.get_inner(view.actor).ok(),
            None => query.single_inner().ok(),
        }
    }

    pub(crate) fn open_for(&self, seat: PlayerId) -> bool {
        self.open && self.owner == seat
    }

    pub(crate) fn covers_for(&self, seat: PlayerId) -> bool {
        self.covers_gameplay_hud() && self.owner == seat
    }

    pub(crate) fn install_saves(&mut self, browser: Browser) {
        self.saves = Some(browser);
    }
    pub(crate) fn refresh_saves(&mut self, data: &PipData) {
        if !self.browsing_saves() {
            return;
        }
        if let Some(browser) = &mut self.saves
            && browser.selection().is_none()
        {
            browser.selected = None;
        }
        // A write or rescan can remove the row preview or the OK button
        // without a CursorMoved event.
        self.inspect(Target::Outside);
        self.point(data);
        if self.pressed.is_some_and(|(target, _)| target != self.hover) {
            self.pressed = None;
        }
        self.dirty = true;
    }
    pub(crate) fn report(&mut self, message: &'static str, now: f64) {
        self.notice = Some((message, now + 2.));
        self.dirty = true;
    }
    pub(crate) fn loaded(&mut self) {
        self.mode = MenuMode::Game;
        self.section = default();
        self.status = default();
        self.journal = default();
        self.work = default();
        self.trade = default();
        self.vault = default();
        self.stand = default();
        self.mirror = None;
        self.received.clear();
        self.keys.clear();
        self.hover = Target::Outside;
        self.reset(false);
    }
    fn reset(&mut self, open: bool) {
        self.open = open;
        self.hidden = false;
        self.mark_timer = None;
        self.pressed = None;
        self.page((self.mode == MenuMode::Defeat).then_some(Page::Load));
    }
    fn reset_list(&mut self) {
        // Row numbers and pending actions belong to the outgoing list.
        self.inventory_action = default();
        self.status.cancel();
        self.offset = 0;
        self.inspect(Target::Outside);
    }
    fn page(&mut self, page: Option<Page>) {
        self.confirm_title = false;
        self.trade.clear();
        self.vault.editing = None;
        self.journal.destination = None;
        self.journal.map.release();
        self.listening = None;
        if let Some(browser) = &mut self.saves {
            browser.page = page;
            browser.rescan = page.is_some();
            browser.selected = None;
            browser.request = None;
        }
        self.scroll = default();
        self.reset_list();
        self.notice = None;
        self.dirty = true;
    }
    fn save_page(&self) -> Option<Page> {
        self.saves.as_ref()?.page
    }
    fn visible_section(&self) -> Option<Section> {
        self.save_page().is_none().then_some(self.section)
    }
    // PipBuck.noAct leaves navigation, settings and loading available.
    // Check the live form on every click, including the instant a potion
    // is used in the paused menu, before the motor swaps the collider.
    fn requires_control(&self) -> bool {
        match self.hover {
            Target::Row(Line::Stat(_)) => matches!(self.status.page, 2 | 5 | 6),
            Target::Row(Line::Journal(_)) => self.journal.travel,
            Target::Row(_)
            | Target::Exhibit(_)
            | Target::ChoosePerk
            | Target::SpendPoints
            | Target::Travel
            | Target::AcceptAll
            | Target::Clinic(..)
            | Target::SelectValuables
            | Target::Transaction
            | Target::ReturnRune
            | Target::Discard
            | Target::StoreAll
            | Target::VaultCount(..) => true,
            Target::Slot(_) | Target::File | Target::ConfirmSlot => {
                self.save_page() == Some(Page::Save)
            }
            _ => false,
        }
    }
    pub(crate) fn browsing_saves(&self) -> bool {
        self.open && self.save_page().is_some()
    }

    /// Stand, title options and defeat recovery replace the gameplay view.
    /// In-game Pip-Buck pages (including save/load) are behind the live HUD.
    pub(crate) fn covers_gameplay_hud(&self) -> bool {
        self.open && (self.mode != MenuMode::Game || self.showing(Section::Stand))
    }

    fn open_defeat_load(&mut self, c: &Content, bag: &Inventory, stats: &Vitals) {
        self.mode = MenuMode::Defeat;
        self.section = Section::Options;
        self.open(c, bag, stats);
    }

    pub(crate) fn open_title_options(&mut self) {
        self.mode = MenuMode::Title;
        self.section = Section::Options;
        self.reset(true);
        self.keys.clear();
        self.hover = Target::Outside;
    }
    fn inventory_kind(&self) -> Kind {
        match self.tab {
            1 => Kind::Weapon,
            2 => Kind::Armor,
            _ => Kind::Item,
        }
    }
    fn groups(&self) -> &'static [&'static [&'static str]] {
        FILTERS[self.tab as usize - 1]
    }
    fn filter(&self) -> usize {
        self.filters[self.tab as usize - 1]
    }
    fn filter_buttons(&self) -> impl Iterator<Item = (usize, Vec2, Option<&'static str>)> {
        self.groups().iter().enumerate().map(|(i, group)| {
            (
                i,
                Vec2::X * (i as f32 * FILTER_WIDTH),
                group.first().copied(),
            )
        })
    }
    fn showing(&self, section: Section) -> bool {
        self.visible_section() == Some(section)
    }
    fn list_limit(&self) -> usize {
        self.list_len().saturating_sub(self.row_layout().0)
    }
    fn row_layout(&self) -> (usize, f32) {
        if self.showing(Section::Log) {
            (LOG_ROWS, LOG_LINE)
        } else {
            (ROWS, ROW_HEIGHT)
        }
    }
    fn main_open(&self) -> bool {
        matches!(
            self.visible_section(),
            None | Some(Section::Log | Section::Controls | Section::Options | Section::AutoTake)
        )
    }
    fn drag_swatch(&mut self) {
        if let (
            Some((Target::Mirror(MirrorControl::Channel(i)), MouseButton::Left)),
            Some(p),
            Some(editor),
        ) = (self.pressed, self.cursor, self.mirror.as_mut())
        {
            self.dirty |= editor.slide(i, p.x);
        }
    }
    fn system_error(&self, stats: &Vitals) -> bool {
        self.open && self.mode == MenuMode::Game && !self.showing(Section::Stand) && stats.pip_off()
    }
    fn inventory_scope(&self) -> Option<(u8, usize, bool)> {
        (self.open && self.showing(Section::Inventory))
            .then(|| (self.tab, self.filter(), self.hidden))
    }
    fn shows_help(&self) -> bool {
        self.showing(Section::Inventory)
            || self.save_page().is_some()
            || self.showing(Section::Journal) && self.journal.tab == journal::Tab::World
    }

    // The fourth selector is one shared socket. Resolve the service in
    // input priority order, so the visible shortcut always opens its owner.
    fn section_buttons(&self) -> impl Iterator<Item = (Section, Vec2, &'static str, &'static str)> {
        let service = if self.work.at.is_some() {
            Some((Section::Work, "main7"))
        } else if !self.trade.vendor.is_empty() {
            Some((
                Section::Trade,
                if self.trade.treating() {
                    "main6"
                } else {
                    "main4"
                },
            ))
        } else if self.mirror.is_some() {
            Some((Section::Appearance, "main8"))
        } else if self.vault.available {
            Some((Section::Vault, "main9"))
        } else {
            None
        };
        [
            (Section::Status, Vec2::ZERO, "main", "main1"),
            (Section::Inventory, INVENTORY, "main", "main2"),
            (Section::Journal, Vec2::ZERO, "journal", "main3"),
        ]
        .into_iter()
        .chain(service.map(|(section, label)| (section, Vec2::ZERO, "work_main", label)))
    }

    fn numbered_tabs(&self) -> impl Iterator<Item = (u8, Vec2)> {
        let range = match self.section {
            Section::Work => self.work.tabs(),
            Section::Vault => 1..=3,
            Section::Journal => 1..=journal::TABS.len() as u8,
            _ => 1..=5,
        };
        range.map(|tab| (tab, Vec2::X * (f32::from(tab - 1) * TAB_WIDTH)))
    }

    fn visible_rows(&self) -> impl ExactSizeIterator<Item = (usize, Vec2)> {
        let (count, height) = self.row_layout();
        (self.offset..self.list_len())
            .take(count)
            .enumerate()
            .map(move |(i, index)| (index, Vec2::Y * (i as f32 * height)))
    }

    fn list_len(&self) -> usize {
        match self.visible_section() {
            Some(Section::Log) => self.log_len,
            Some(Section::Controls) => crate::input::rebind::EDITABLE.len(),
            Some(Section::Status) => self.status.rows.len(),
            Some(Section::Journal) => self.journal.list().len(),
            Some(Section::Work) if self.work.page == 1 => self.work.recipes.len(),
            Some(Section::Work) => self.work.jobs.len(),
            Some(Section::Trade) if self.trade.tab == trade::Tab::Tasks => self.trade.tasks.len(),
            Some(Section::Inventory | Section::Vault | Section::Trade) => self.rows.len(),
            _ => 0,
        }
    }

    fn line(&self, index: usize) -> Line {
        match self.section {
            Section::Status => Line::Stat(index),
            Section::Journal => Line::Journal(index),
            Section::Work if self.work.page == 1 => Line::Recipe(self.work.recipes[index]),
            Section::Work => Line::Maintain(self.work.jobs[index].id),
            Section::Trade if self.trade.tab == trade::Tab::Tasks => {
                Line::Task(self.trade.tasks[index])
            }
            Section::Trade => Line::Trade(self.rows[index]),
            Section::Vault => Line::Vault(self.rows[index]),
            Section::Inventory => Line::Item(self.rows[index]),
            _ => unreachable!("page without selectable rows"),
        }
    }

    fn refresh(&mut self, c: &Content, bag: &Inventory, stats: &Vitals) {
        self.dirty = true;
        self.limited_weight = stats.progress.rules.limited_weight;
        self.access_hidden = !self.limited_weight || c.room.base || c.room.practice();
        if !self.access_hidden {
            self.hidden = false;
        }
        self.rows.clear();
        self.journal.rows.clear();
        if self.system_error(stats) {
            return;
        }
        let section = self.visible_section();
        match section {
            Some(Section::Status) => self.status.refresh(c, bag, stats),
            Some(Section::Journal) => {
                if let Some(index) = self.journal.refresh(c, self.owner, stats) {
                    self.inspect(Target::Row(Line::Journal(index)));
                }
            }
            Some(Section::Work) => self.work.refresh(c, bag, stats),
            Some(Section::Vault) => self.vault.rows(c, bag, &mut self.rows),
            Some(Section::Stand) => self.stand.refresh(c, bag),
            Some(Section::Trade) => self.trade.refresh(c, bag, stats, &mut self.rows),
            Some(Section::Inventory) => self.inventory_rows(c, bag, stats),
            Some(Section::Log) => {
                if self.live.is_none() {
                    self.log_len = c.history(self).len();
                }
                self.offset = self.list_limit();
            }
            _ => {}
        }
        self.offset = self.offset.min(self.list_limit());
        match self.inspected {
            Target::Row(Line::Item(id) | Line::Trade(id)) if !self.rows.contains(&id) => {
                self.inspect(Target::Outside)
            }
            Target::Row(Line::Task(task)) if !self.trade.tasks.contains(&task) => {
                self.inspect(Target::Outside)
            }
            _ => {}
        }
        self.point(&c.data);
    }

    // Right-clicking a weapon and revealing it by selection both repaint
    // the existing rows. Re-sorting here would move a second click to a neighbor.
    fn redraw_equipment(&mut self, catalog: &Catalog, bag: &Inventory) {
        self.dirty = true;
        self.show_hidden_button = self.inventory_kind() == Kind::Weapon
            && self.access_hidden
            && bag.pip_gear(catalog).any(|(_, hidden)| hidden);
    }

    fn inventory_rows(&mut self, c: &Content, bag: &Inventory, stats: &Vitals) {
        self.redraw_equipment(&c.catalog, bag);
        let kind = self.inventory_kind();
        let group = self.groups()[self.filter()];
        let keep = |it: &Entry| group.is_empty() || group.contains(&it.category.as_str());
        if kind == Kind::Item {
            for (id, _) in bag.stacks() {
                let def = c.catalog.get(id);
                let it = c.data.entry(def);
                if it.tab != self.tab || !keep(it) {
                    continue;
                }
                // A spell scroll and its cast are the same selectable entry.
                // Hidden casts remain manageable on the weapons tab only.
                if def.role == Role::SpellItem
                    && let Some(cast) = c.catalog.find(Kind::Weapon, &def.name, 0)
                    && bag.hidden(cast)
                {
                    continue;
                }
                self.rows.push(id);
            }
        } else {
            for (id, hidden) in bag.pip_gear(&c.catalog) {
                let def = c.catalog.get(id);
                if def.role.kind() == kind
                    && (!hidden || self.hidden)
                    && bag.available_in_form(def)
                    && keep(c.data.entry(def))
                {
                    self.rows.push(id);
                }
            }
        }
        let ammo = bag.selected().map(|id| &c.entry(id).ammo);
        self.rows.sort_by_cached_key(|&id| {
            let it = c.entry(id);
            let group = match kind {
                Kind::Weapon if bag.hidden(id) => 2,
                Kind::Weapon => u8::from(c.unavailable(id, bag, stats)),
                Kind::Item if it.tab == 5 => {
                    u8::from(!ammo.is_some_and(|a| a == &it.base || a == &it.id))
                }
                _ => 0,
            };
            let category = match kind {
                Kind::Weapon => "",
                Kind::Armor => it.category.as_str(),
                Kind::Item => c.category(it),
            };
            // Within each school, active attack spells precede defense spells.
            let defense = c.catalog.get(id).role == Role::Spell;
            let rank = if kind == Kind::Weapon && matches!(it.skill, 6 | 7) {
                it.required_level as i32
            } else {
                it.rank
            };
            (group, it.skill, category, defense, rank, c.name(id))
        });
    }

    fn inspect(&mut self, target: Target) {
        if self.inspected != target {
            self.inspected = target;
            self.detail = default();
        }
    }

    fn point(&mut self, data: &PipData) {
        let next = self.hit(data);
        let previous = std::mem::replace(&mut self.hover, next);
        if self.showing(Section::Appearance) {
            self.dirty |= previous != next;
            return;
        }
        // Stand cards follow the pointer strictly. List details stay put over
        // help and scroll bars, and a selected destination keeps its own text.
        let inspected = match next {
            _ if self.showing(Section::Stand) => next,
            Target::VaultCount(id, _) => Target::Row(Line::Vault(id)),
            Target::Row(Line::Journal(_)) if self.journal.destination.is_some() => return,
            Target::Slot(_) if self.saves.as_ref().is_some_and(|s| s.selection().is_none()) => next,
            Target::Row(_)
            | Target::Clinic(..)
            | Target::Binding(_, _)
            | Target::Preference(..)
            | Target::Selector(..)
            | Target::Fullscreen
            | Target::Section(Section::AutoTake)
            | Target::Volume(_) => next,
            _ => return,
        };
        self.inspect(inspected);
    }
    fn hit(&self, data: &PipData) -> Target {
        if self.scroll.grabbed() || self.detail.grabbed() {
            return Target::Outside;
        }
        let Some(pos) = self.cursor else {
            return Target::Outside;
        };
        if self.showing(Section::Stand) {
            return self.stand.hit(data, pos);
        }
        let contains = |key: &str, offset: Vec2| {
            let [x, y, w, h] = data.layout[key];
            Rect::new(x, y, x + w, y + h).contains(pos - offset)
        };
        if contains("main", CLOSE) {
            return Target::Close;
        }
        if self.mode == MenuMode::Game {
            for (section, by, field, _) in self.section_buttons() {
                if contains(field, by) {
                    return Target::Section(section);
                }
            }
        }
        if self.showing(Section::Inventory) && self.limited_weight && contains("mass", Vec2::ZERO) {
            return Target::Mass;
        }
        if self.shows_help() && contains("help", Vec2::ZERO) {
            return Target::Help;
        }
        if let Some((target, _)) = self.confirmation()
            && contains("ok", Vec2::ZERO)
        {
            return target;
        }
        if self.mode == MenuMode::Game && contains("save_main", Vec2::ZERO) {
            return if self.saves.is_some() {
                Target::Saves
            } else {
                Target::Section(Section::Options)
            };
        }
        if self.main_open() {
            for (by, target, _) in self.main_tabs() {
                if contains("tab", by) {
                    return target;
                }
            }
            if matches!(
                self.visible_section(),
                Some(Section::Options | Section::AutoTake)
            ) {
                return options::hit(data, pos, self.showing(Section::AutoTake));
            } else if self.showing(Section::Controls) {
                for (by, action, _) in self.control_rows() {
                    if contains("save_row", by) {
                        return Target::Binding(action, pos.x >= data.layout["key2"][0]);
                    }
                }
            } else if !self.showing(Section::Log)
                && let Some(browser) = &self.saves
            {
                if browser.file_allowed() && contains("save_file", Vec2::ZERO) {
                    return Target::File;
                }
                for i in 0..browser.slots.len() {
                    if contains("save_row", Vec2::Y * (i as f32 * ROW_HEIGHT)) {
                        return Target::Slot(i);
                    }
                }
            }
            return Target::Outside;
        }
        if self.showing(Section::Appearance) {
            return self
                .mirror
                .as_ref()
                .and_then(|e| e.hit(pos))
                .map_or(Target::Outside, Target::Mirror);
        }
        if self.showing(Section::Trade) {
            for (by, tab, _) in self.trade.tabs() {
                if contains("tab", by) {
                    return Target::TradeTab(tab);
                }
            }
        } else {
            for (tab, by) in self.numbered_tabs() {
                if contains("tab", by) {
                    return Target::Tab(tab);
                }
            }
        }
        if self.showing(Section::Journal) {
            match self.journal.tab {
                journal::Tab::Local => {
                    return maps::BUTTONS
                        .into_iter()
                        .find(|key| contains(key, Vec2::ZERO))
                        .map_or(Target::Outside, Target::MapButton);
                }
                journal::Tab::World => {
                    for (row, entry) in self.journal.rows.iter().enumerate().rev() {
                        if let journal::Body::Land {
                            area: [x, y, w, h], ..
                        } = entry.body
                            && Rect::new(x, y, x + w, y + h).contains(pos)
                        {
                            return Target::Row(Line::Journal(row));
                        }
                    }
                    return Target::Outside;
                }
                _ => {}
            }
        }
        if self.showing(Section::Status)
            && self.status.page == 6
            && contains("save_file", Vec2::ZERO)
        {
            return Target::CancelPerk;
        }
        if self.showing(Section::Inventory) {
            for (i, by, _) in self.filter_buttons() {
                if contains("filter", by) {
                    return Target::Filter(i);
                }
            }
        }
        let field = match self.section {
            Section::Status => "save_row",
            Section::Journal => "journal_row",
            _ => "row",
        };
        let [x, y, width, height] = data.layout[field];
        let rect = Rect::new(x, y, x + width, y + height);
        if self.showing(Section::Trade)
            && let trade::Tab::Clinic(service) = self.trade.tab
        {
            return clinic::rows()
                .find(|(by, _)| rect.contains(pos - *by))
                .and_then(|(_, treatment)| treatment)
                .map_or(Target::Outside, |t| Target::Clinic(service, t));
        }
        for (index, by) in self.visible_rows() {
            let local = pos - by;
            if self.showing(Section::Vault)
                && let Some(part) = vault::count_part(local)
            {
                return Target::VaultCount(self.rows[index], part);
            }
            if rect.contains(local) {
                return Target::Row(self.line(index));
            }
        }
        Target::Outside
    }

    fn queue_discard(&mut self, id: Id, available: u32) {
        let count = if self.shift() { available } else { 1 };
        let InventoryAction::Discard(items) = &mut self.inventory_action else {
            self.inventory_action = InventoryAction::Discard(BTreeMap::from([(id, count)]));
            self.dirty = true;
            return;
        };
        // Using the last marked item can leave an empty list with no OK button.
        self.dirty |= items.is_empty();
        let n = items.entry(id).or_default();
        let next = n.saturating_add(count).min(available);
        if *n != next {
            *n = next;
            self.changed_items.insert(id);
        }
    }

    fn return_title(&self) -> (Target, &'static str) {
        let label = if self.confirm_title {
            "confirmTitle"
        } else {
            "returnTitle"
        };
        (Target::ReturnTitle, label)
    }

    // A single OK button serves many actions. Resolve its target with its
    // label so a press cannot confirm a different action on release.
    fn confirmation(&self) -> Option<(Target, &'static str)> {
        if let Some(page) = self.save_page() {
            let label = match self.saves.as_ref()?.selection()? {
                SaveTarget::File(_) => "accept",
                SaveTarget::Slot(_) if page == Page::Load => "opt1",
                SaveTarget::Slot(_) => "opt2",
            };
            return Some((Target::ConfirmSlot, label));
        }
        Some(match self.section {
            Section::Options if self.mode == MenuMode::Title => (Target::Close, "returnTitle"),
            Section::Options if self.mode == MenuMode::Game => self.return_title(),
            Section::Controls => (Target::ResetBindings, "default"),
            Section::Status => match self.status.page {
                2 | 6 if !self.status.pending.is_empty() => (Target::SpendPoints, "accept"),
                3 if self.status.can_choose_perk => (Target::ChoosePerk, "choose"),
                _ => return None,
            },
            Section::Trade => return self.trade.confirmation(),
            Section::Vault if self.vault.tab >= 2 => (Target::StoreAll, "tovault"),
            Section::Journal => return self.journal.confirmation(),
            Section::Inventory => match &self.inventory_action {
                InventoryAction::ReturnRune => (Target::ReturnRune, "retr"),
                InventoryAction::Discard(items) if !items.is_empty() => (Target::Discard, "drop"),
                _ if self.show_hidden_button => (Target::ShowHidden, "showhidden"),
                _ => return None,
            },
            _ => return None,
        })
    }
    fn shift(&self) -> bool {
        self.keys.contains(&InputButton::Key(KeyCode::ShiftLeft))
            || self.keys.contains(&InputButton::Key(KeyCode::ShiftRight))
    }
    fn control(&self) -> bool {
        self.keys.contains(&InputButton::Key(KeyCode::ControlLeft))
            || self.keys.contains(&InputButton::Key(KeyCode::ControlRight))
    }
    fn run_held(&self, bindings: &Bindings) -> bool {
        self.keys
            .iter()
            .any(|key| bindings.0.get(key) == Some(&Action::Run))
    }
    fn script_page(&mut self, page: u8, subpage: u8) -> bool {
        let section = match page {
            1 if subpage <= 5 => Section::Status,
            2 if subpage <= 5 => Section::Inventory,
            3 if subpage <= journal::TABS.len() as u8 => Section::Journal,
            5 if subpage == 3 => Section::Options,
            5 if subpage == 4 => Section::Controls,
            5 if subpage == 5 => Section::Log,
            5 if subpage == 6 => Section::AutoTake,
            7 if subpage <= 3 => {
                self.work.at.get_or_insert(CraftStation::Workbench);
                Section::Work
            }
            8 if subpage <= 1 => Section::Appearance,
            9 if subpage <= 3 => Section::Vault,
            _ => return false,
        };
        if matches!(section, Section::Vault | Section::Appearance) {
            self.work = default();
            self.trade = default();
        }
        self.select_page(section, subpage);
        true
    }

    // PipBuck.onoff(page, 0) keeps the last tab except at a workbench.
    fn select_page(&mut self, section: Section, tab: u8) {
        self.section = section;
        match section {
            Section::Status if tab != 0 => self.status.page = tab,
            Section::Inventory if tab != 0 => self.tab = tab,
            Section::Journal if tab != 0 => self.journal.tab = journal::TABS[usize::from(tab - 1)],
            Section::Work => self.work.page = tab.max(1),
            Section::Vault => self.vault.open(tab),
            _ => {}
        }
    }

    fn open(&mut self, c: &Content, bag: &Inventory, stats: &Vitals) {
        // PipBuck.onoff enables travel anywhere in a base. An explicit
        // travel dialogue or a wall map may also open it in the field.
        self.journal.travel |= c.room.base;
        self.reset(true);
        self.refresh(c, bag, stats);
    }

    fn close(&mut self) {
        if self.main_open() {
            self.section = default();
            self.status = default();
        } else if matches!(
            self.section,
            Section::Work | Section::Trade | Section::Vault | Section::Appearance | Section::Stand
        ) {
            self.section = Section::Inventory;
        }
        self.work = default();
        self.trade = default();
        self.vault.available = false;
        self.mirror = None;
        self.journal.travel = false;
        self.journal.map.button("map_center");
        self.rows.clear();
        self.journal.rows.clear();
        self.mode = MenuMode::Game;
        self.reset(false);
    }
    pub(crate) fn pause_title(&mut self, clock: &mut Time<Virtual>) {
        self.pause(clock, true);
    }

    fn pause(&mut self, clock: &mut Time<Virtual>, other_overlay: bool) {
        if self.live.is_some() {
            return;
        }
        if self.open || self.unfocused || other_overlay {
            if !clock.is_paused() {
                clock.pause();
                self.paused_here = true;
            }
        } else if self.paused_here {
            clock.unpause();
            self.paused_here = false;
        }
    }
}

#[test]
fn selecting_a_linked_throwable_reveals_it_only_if_the_order_succeeds() {
    use SelectionSource::EquipmentList;
    let catalog = Catalog::fixture(&[("frag", Role::Throwable), ("frag", Role::Equipment)]);
    let stack = |name| catalog.find(Kind::Item, name, 0).unwrap();
    let grenade = catalog.find(Kind::Weapon, "frag", 0).unwrap();
    let data = PipData::default();
    let mut bag = Inventory::default();
    bag.take(&catalog, stack("frag"), default()).unwrap();
    bag.set_hidden(&catalog, grenade, true).unwrap();
    let mut menu = Menu {
        section: Section::Inventory,
        tab: 1,
        access_hidden: true,
        rows: vec![grenade],
        ..default()
    };
    menu.redraw_equipment(&catalog, &bag);
    assert!(menu.confirmation() == Some((Target::ShowHidden, "showhidden")));
    let (linked, ItemUse::Weapon(source)) = data.item_use(&catalog, stack("frag"), EquipmentList)
    else {
        panic!("throwable row must select its weapon");
    };
    assert_eq!(linked, grenade);
    assert_eq!(
        bag.select_weapon(
            &catalog,
            linked,
            SelectionRules {
                action_blocked: true
            },
            source
        ),
        Err(crate::inventory::Refused::ActionBlocked)
    );
    assert!(bag.hidden(grenade));
    bag.select_weapon(&catalog, linked, default(), source)
        .unwrap();
    assert!(!bag.hidden(grenade));
    menu.redraw_equipment(&catalog, &bag);
    assert!(menu.confirmation().is_none());
    bag.bind_shortcut(grenade, 1);
    assert!(bag.consume_one(stack("frag")));
    assert!(!bag.gear().any(|(id, _)| id == grenade));
    assert!(
        bag.pip_gear(&catalog)
            .any(|(id, hidden)| id == grenade && !hidden)
    );
    assert!(!bag.stacks().any(|(id, _)| id == stack("frag")));
    bag.take(&catalog, stack("frag"), default()).unwrap();
    assert_eq!(bag.gear().filter(|(id, _)| *id == grenade).count(), 1);
    assert_eq!(bag.shortcut(grenade), Some(1));
    bag.take(&catalog, stack("frag"), default()).unwrap();
    assert!(bag.contents().eq([(stack("frag"), 2)]));
    assert_eq!(bag.shortcut(stack("frag")), Some(1));
}

#[test]
#[ignore = "requires compiled inventory and Pip-Buck"]
fn inventory_tabs_read_the_correct_source_for_every_catalog_entry() {
    let (catalog, data) = crate::content::inventory_tables();
    let mut menu = Menu::default();
    for (_, def) in catalog.entries() {
        let item = data.entry(def);
        menu.tab = item.tab;
        assert_eq!(menu.inventory_kind(), def.role.kind(), "{}", item.id);
    }
}

#[test]
#[ignore = "requires compiled inventory and Pip-Buck"]
fn inventory_actions_distinguish_linked_equipment_and_usable_stacks() {
    use ItemUse::*;
    let (catalog, data) = crate::content::inventory_tables();
    for (name, action) in [
        ("p32", Ammo),
        ("recharg", Inspect),
        ("p_black", Paint),
        ("sp_moon", SpellBook),
        ("whistle", Companion(Pet::Phoenix)),
        ("mworklab", Station(CraftStation::Lab)),
        ("retr", ReturnRune),
        ("diary", Read),
        ("medic", SkillBook),
        ("meat", Inspect),
        ("radcookie", Consume),
    ] {
        let id = catalog.find(Kind::Item, name, 0).unwrap();
        assert_eq!(
            data.item_use(catalog, id, SelectionSource::Ordinary),
            (id, action),
            "{name}"
        );
    }
}

#[test]
fn confirming_a_cleared_slot_cannot_open_the_file_dialog() {
    let mut browser = Browser {
        page: Some(Page::Save),
        selected: Some(SaveTarget::Slot(0)),
        ..default()
    };
    assert!(matches!(
        browser.request_for(Target::ConfirmSlot),
        Some(SaveRequest::Save(Some(SaveTarget::Slot(0))))
    ));
    browser.selected = None;
    assert!(browser.request_for(Target::ConfirmSlot).is_none());
    assert!(matches!(
        browser.request_for(Target::File),
        Some(SaveRequest::Save(None))
    ));
    browser.selected = Some(SaveTarget::File("chosen.sav".into()));
    assert!(matches!(
        browser.request_for(Target::ConfirmSlot),
        Some(SaveRequest::Save(Some(SaveTarget::File(path)))) if path == std::path::Path::new("chosen.sav")
    ));
    browser.page = Some(Page::Load);
    assert!(browser.request_for(Target::ConfirmSlot).is_none());
    browser.selected = Some(SaveTarget::Slot(0));
    assert!(browser.request_for(Target::ConfirmSlot).is_none());
    browser.request = browser.request_for(Target::File);
    assert!(matches!(browser.request, Some(SaveRequest::Browse)));
    assert!(!browser.loading());
    browser.request = Some(SaveRequest::Load(SaveTarget::File("chosen.rrsav".into())));
    assert!(browser.loading());
}

pub(crate) fn button_cue(n: u8) -> Cue {
    Cue(format!("pip{n}"), 0.25)
}

#[derive(SystemParam, Deref, DerefMut)]
struct Interaction<'w, 's> {
    #[deref]
    items: ItemEffects<'w, 's>,
    props: Query<'w, 's, crate::play::TargetBody>,
    story: Res<'w, StoryState>,
    mix: ResMut<'w, crate::sound::Mix>,
    options: ResMut<'w, crate::options::GameOptions>,
}

impl Interaction<'_, '_> {
    fn depart(&mut self, owner: PlayerId, destination: String, via: LandEntry) {
        self.commands.queue(move |world: &mut World| {
            world.resource_scope(|world, mut story: Mut<StoryState>| {
                if story.for_actor(owner).is_none_or(StoryState::can_travel) {
                    world
                        .resource_mut::<Journey>()
                        .depart(owner, destination, via, &mut story);
                }
            });
        });
    }

    fn cue(&mut self, n: u8) {
        self.sound.write(button_cue(n));
    }
}

impl Interaction<'_, '_> {
    fn fullscreen(&mut self, menu: &mut Menu) {
        if menu.live.is_some() {
            menu.toggle_fullscreen = !menu.toggle_fullscreen;
        } else {
            self.commands
                .run_system_cached(crate::client::toggle_fullscreen);
        }
    }

    fn toggle_menu(&mut self, c: &Content, m: &mut Menu, bag: &Inventory, stats: &Vitals) {
        if !m.showing(Section::Stand) {
            self.cue(3);
        }
        if m.open {
            m.close();
        } else {
            m.open(c, bag, stats);
        }
    }

    fn inventory_row(
        &mut self,
        c: &Content,
        m: &mut Menu,
        id: Id,
        secondary: bool,
        (player, bag, stats): (&Player, &mut Inventory, &mut Vitals),
        (focus, sats): (&mut Focus, &mut crate::play::sats::Sats),
    ) {
        let role = c.catalog.get(id).role;
        if secondary {
            if role.kind() == Kind::Weapon {
                let hide = !bag.hidden(id);
                if (hide || m.access_hidden) && bag.set_hidden(&c.catalog, id, hide).is_ok() {
                    m.redraw_equipment(&c.catalog, bag);
                    self.cue(1);
                }
                return;
            }
            if role.kind() != Kind::Item || bag.alicorn() {
                return;
            }
            if c.room.base {
                focus.notify("info/noDrop1");
            } else if !c.data.floor.contains_key(&c.entry(id).id) {
                focus.notify("info/noDrop2");
            } else {
                m.queue_discard(id, bag.quantity(id));
            }
            return;
        }

        // A throwable stack can reveal its weapon even where a concealed
        // weapon row cannot. Shortcuts never grant access.
        let source = if m.access_hidden || role == Role::Throwable {
            SelectionSource::EquipmentList
        } else {
            SelectionSource::Ordinary
        };
        let request = c.data.item_use(&c.catalog, id, source);
        let result = self.activate(c, request, (m.owner, player), bag, stats, focus);
        if (matches!(request.1, ItemUse::Weapon(_)) || matches!(result, Activation::Painted))
            && sats.queued() > 0
        {
            sats.clear();
        }
        match result {
            Activation::Unavailable => return,
            Activation::ConfirmReturn => {
                if c.confirm_return(&c.atlas, bag, focus) {
                    m.inventory_action = InventoryAction::ReturnRune;
                    m.dirty = true;
                }
                return;
            }
            Activation::OpenStation(station) => {
                self.commands
                    .write_message(OpenPanel::portable(m.owner, id, station));
            }
            Activation::Story => return m.close(),
            Activation::Handled | Activation::Painted => {}
        }
        bag.read_mark(id);
        if m.tab <= 3 {
            self.cue(1);
        }
        if role.kind() != Kind::Item {
            return m.redraw_equipment(&c.catalog, bag);
        }
        match &mut m.inventory_action {
            InventoryAction::Discard(items) => items.retain(|id, n| {
                *n = (*n).min(bag.quantity(*id));
                *n > 0
            }),
            InventoryAction::ReturnRune => m.inventory_action = default(),
            InventoryAction::None => {}
        }
        m.refresh(c, bag, stats);
    }

    fn click(
        &mut self,
        c: &Content,
        m: &mut Menu,
        button: MouseButton,
        actor: (&Player, &mut Inventory, &mut Vitals),
        (focus, sats): (&mut Focus, &mut crate::play::sats::Sats),
    ) {
        let (player, bag, stats) = actor;
        let right = button == MouseButton::Right || m.control();
        let live = m.live.map(|_| (m.owner, &*self.story));
        if m.requires_control() && !can_manage(bag, stats, live) {
            focus.notify("info/noAct");
            return;
        }
        // A live character or service can move between opening a page and
        // confirming it. The campaign can also grant a workbench by script.
        let available = match m.hover {
            Target::Row(Line::Maintain(_) | Line::Recipe(_)) => match m.work.source {
                Some(at) => at
                    .resolve(c, &self.props, m.owner, None, bag)
                    .is_some_and(|station| Some(station) == m.work.at),
                None => m.owner == PlayerId::HOST && m.work.at == Some(CraftStation::Workbench),
            },
            Target::Row(Line::Trade(_) | Line::Task(_))
            | Target::Transaction
            | Target::Clinic(..) => m.trade.valid_for(c, &self.props, m.owner),
            _ => true,
        };
        if !available {
            focus.notify("info/noAct");
            m.close();
            return;
        }
        match m.hover {
            Target::Row(Line::Stat(index)) => {
                match m.status.page {
                    2 => m.status.adjust_skill(
                        &c.data.progression,
                        &stats.progress,
                        index,
                        right,
                        focus,
                    ),
                    _ if button != MouseButton::Left => return,
                    5 => {
                        if let Some(remedy) = m.status.rows[index].remedy(c, bag, stats) {
                            self.treat(c, remedy, (m.owner, player, bag, stats), focus);
                        }
                    }
                    6 => m.status.toggle_perk(index, &stats.progress),
                    _ => return,
                }
                self.cue(1);
                if m.status.page != 5 {
                    // Pending points change the preview and OK button, never row order.
                    m.point(&c.data);
                    m.dirty = true;
                    return;
                }
            }
            Target::Row(Line::Vault(id)) => {
                m.vault_transfer(bag, id, button);
                m.dirty = true;
                self.cue(1);
                return;
            }
            Target::Row(Line::Trade(id)) => return self.trade_item(c, m, bag, stats, id, button),
            Target::TradeTab(tab) => {
                m.trade.tab = tab;
                m.page(None);
                self.cue(2);
            }
            Target::Row(Line::Task(task)) => {
                if m.trade.offers_tasks()
                    && button == MouseButton::Left
                    && task.state.action().is_some()
                {
                    self.commands.write_message(crate::play::VendorQuest {
                        vendor: m.trade.vendor.clone(),
                        quest: c.data.quests[task.index].id.clone(),
                    });
                }
                self.cue(1);
                return;
            }
            Target::Clinic(service, treatment) => {
                if button == MouseButton::Left {
                    let (paid, recovery) = treatment.treat(service, &c.catalog, bag, stats);
                    m.trade.collect(paid, &mut self.commands);
                    if let Some((kind, amount)) = recovery {
                        let center = player.center(&c.room);
                        self.recovery_number(center, kind, amount);
                    }
                    self.cue(1);
                }
            }
            Target::Binding(action, second) => {
                m.notice = None;
                m.dirty = true;
                if right {
                    self.bind((action, second), None);
                } else {
                    m.listening = Some((action, second));
                }
                self.cue(1);
                return;
            }
            Target::Row(Line::Item(id)) => {
                return self.inventory_row(c, m, id, right, (player, bag, stats), (focus, sats));
            }
            Target::Tab(_) if m.showing(Section::Status) && button == MouseButton::Right => {
                m.inspect(Target::Outside);
            }
            _ if button != MouseButton::Left => return,
            Target::Tab(tab) if m.showing(Section::Stand) => m.stand.page = tab,
            Target::Exhibit(id) => m.stand.toggle(c, bag, id),
            Target::Mirror(control) => {
                let editor = m.mirror.as_mut().expect("mirror control");
                if editor.press(control, &mut stats.appearance) {
                    if control == MirrorControl::Confirm {
                        m.new_game_appearance = stats.appearance;
                    }
                    self.cue(3);
                    m.close();
                } else {
                    m.dirty = true;
                }
                return;
            }
            Target::ChoosePerk | Target::CancelPerk => {
                m.reset_list();
                if m.hover == Target::ChoosePerk {
                    m.status.page = 6;
                }
                self.cue(2);
            }
            Target::SpendPoints => {
                let new_perk = m.status.page == 6;
                let applied =
                    stats.invest_points(&c.data, &m.status.pending, focus, &mut self.sound);
                if new_perk || !applied {
                    m.reset_list();
                } else {
                    m.status.cancel();
                }
                if applied {
                    if let Some(browser) = &mut m.saves {
                        browser.auto_requested = true;
                    }
                    self.cue(3);
                } else if !new_perk {
                    focus.notify("info/noSkillPoint");
                }
            }
            Target::VaultCount(id, part) => {
                let count = batch_size(m.control(), m.shift()).unwrap_or(1);
                m.vault.step(bag, id, part, count);
                if part == vault::Part::Value {
                    m.changed_items.insert(id);
                } else {
                    m.dirty = true;
                }
                return;
            }
            Target::StoreAll => {
                for &id in &m.rows {
                    if !vault::keep(c, bag, id) {
                        bag.set_stored(id, u32::MAX);
                    }
                }
                m.dirty = true;
                return;
            }
            Target::SelectValuables => {
                self.cue(3);
                return m.select_valuables(c);
            }
            Target::Transaction => {
                if let Err(key) = m.trade.transact(
                    c,
                    bag,
                    stats,
                    self.real.elapsed(),
                    &mut self.commands,
                    &mut m.received,
                    focus,
                ) {
                    m.report(key, self.real.elapsed_secs_f64());
                }
                self.cue(3);
            }
            Target::Row(Line::Maintain(id)) => {
                if m.work.apply(c, id, bag, stats, focus) {
                    self.cue(1);
                }
                // PipPageWork updates repairs in place. A second click on
                // a completed line must never spend parts on its neighbor.
                if m.work.page == 3 {
                    m.dirty = true;
                    return;
                }
            }
            Target::Row(Line::Recipe(index)) => {
                if m.work.page == 1
                    && let Some(station) = m.work.at
                    && let Some(product) =
                        station.make(c, index, bag, stats, focus, self.real.elapsed())
                {
                    m.received.push(product);
                    self.cue(1);
                }
            }
            Target::Section(section) => {
                m.section = section;
                m.page(None);
                self.cue(2);
            }
            Target::MapButton(key) => {
                if !right {
                    m.journal.map.button(key);
                    self.cue(1);
                }
                return;
            }
            Target::Row(Line::Journal(i)) => {
                let journal::Body::Land { index, travel, .. } = m.journal.rows[i].body else {
                    return;
                };
                let id = &c.data.destinations[index].id;
                if c.journey.at_destination(id, &c.room.region) {
                    return;
                }
                if travel == MapTravel::Available || !m.journal.travel {
                    m.journal.destination =
                        (m.journal.destination.as_ref() != Some(id)).then(|| id.clone());
                    m.notice = None;
                } else if travel == MapTravel::Finale {
                    m.journal.destination = None;
                    focus.notify("info/noTravel");
                } else {
                    return;
                }
                self.cue(1);
            }
            Target::AcceptAll => {
                if m.owner == PlayerId::HOST {
                    self.commands.write_message(crate::play::AcceptAllQuests);
                }
                return;
            }
            Target::Travel => {
                let Some(id) = m.journal.destination.take() else {
                    return;
                };
                if !m.journal.travel || c.map_travel(&id) != MapTravel::Available {
                    return;
                }
                let impediment =
                    stats.departure_error(&id, c.journey.campaign.read().base.as_deref(), || {
                        bag.mass(&c.catalog, &c.data)
                    });
                match impediment {
                    Some(key) if m.owner == PlayerId::HOST => {
                        self.commands
                            .write_message(crate::story::StoryRequest::Message {
                                id: key.into(),
                                down: false,
                            });
                    }
                    Some(_) => {
                        focus.notify("info/noTravel");
                    }
                    None => self.depart(m.owner, id, LandEntry::WorldMap),
                }
                m.close();
                self.cue(3);
            }
            Target::Saves | Target::SaveTab(_) => {
                let page = match m.hover {
                    Target::SaveTab(page) => page,
                    _ => Page::Load,
                };
                m.page(Some(page));
                self.cue(2);
            }
            Target::Slot(i) => {
                if let Some(browser) = &mut m.saves
                    && browser.selectable(i)
                {
                    browser.selected = Some(SaveTarget::Slot(i));
                    m.notice = None;
                }
            }
            Target::File | Target::ConfirmSlot => {
                if let Some(browser) = &mut m.saves {
                    browser.request = browser.request_for(m.hover);
                    if matches!(browser.selected, Some(SaveTarget::File(_))) {
                        browser.selected = None;
                    }
                }
                return;
            }
            Target::Tab(tab) => {
                if matches!(m.section, Section::Inventory | Section::Work) {
                    m.reset_list();
                } else {
                    m.page(None);
                }
                m.select_page(m.section, tab);
                self.cue(2);
            }
            Target::Filter(index) => {
                m.filters[m.tab as usize - 1] = index;
                m.reset_list();
            }
            Target::Fullscreen => {
                self.fullscreen(m);
                self.cue(2);
            }
            Target::Preference(option, true) => option.toggle(&mut self.options),
            Target::Preference(_, false) | Target::Selector(_, None) => return,
            Target::Selector(selector, Some(step)) => {
                selector.change(&mut self.options, step);
                self.cue(2);
            }
            Target::ReturnTitle => {
                m.confirm_title = !m.confirm_title;
                if m.confirm_title {
                    m.dirty = true;
                    self.cue(2);
                } else if let Some(browser) = &mut m.saves {
                    browser.request = Some(SaveRequest::ReturnToTitle);
                }
                return;
            }
            Target::ResetBindings => {
                self.commands.queue(|world: &mut World| {
                    crate::input::rebind::reset(&mut world.resource_mut::<Bindings>());
                });
                m.notice = None;
                self.cue(2);
            }
            Target::ShowHidden => {
                m.inspect(Target::Outside);
                m.hidden = !m.hidden;
                self.cue(2);
            }
            Target::ReturnRune => {
                if let Ok(target) = c.rune_target(&c.atlas, bag) {
                    self.depart(m.owner, target, LandEntry::ReturnRune);
                    m.close();
                } else {
                    m.inventory_action = default();
                }
            }
            Target::Discard => {
                let InventoryAction::Discard(items) = &m.inventory_action else {
                    return;
                };
                if bag.alicorn() || c.room.base {
                    m.inventory_action = default();
                    m.refresh(c, bag, stats);
                    return;
                }
                let pos = player.center(&c.room);
                for (&id, &count) in items {
                    let it = c.entry(id);
                    let n = bag.remove_up_to(id, count);
                    if n == 0 {
                        continue;
                    }
                    let spec = LootSpec {
                        origin: Default::default(),
                        kind: Kind::Item,
                        variant: 0,
                        id: it.id.clone(),
                        size: c.data.floor[&it.id],
                        fall_sound: it.fall.clone(),
                        quantity: Quantity::Fixed(n),
                    };
                    let drop = Drop::discarded(spec, pos, &mut self.rolls.rng());
                    self.commands.spawn(drop);
                }
                m.close();
            }
            Target::Close => self.toggle_menu(c, m, bag, stats),
            Target::Volume(_) | Target::Help | Target::Mass | Target::Outside => return,
        }
        if m.open {
            m.refresh(c, bag, stats);
        }
    }
}

#[derive(SystemParam)]
struct WorldInput<'w, 's> {
    sats: crate::play::sats::Planner<'w, 's>,
    events: MessageReader<'w, 's, WindowEvent>,
    window: Query<'w, 's, &'static Window>,
    capture: ResMut<'w, UiCapture>,
    console: ResMut<'w, crate::client::console::Console>,
    lessons: ResMut<'w, Lessons>,
    clock: ResMut<'w, Time<Virtual>>,
    title: Option<Res<'w, crate::client::title::Title>>,
}

// Read the fixed-step script commands after the player and journey have
// received their rewards, before drawing this frame's Pip-Buck.
#[derive(SystemParam)]
struct PageRequests<'w, 's> {
    commands: Commands<'w, 's>,
    story: MessageReader<'w, 's, StoryCommand>,
    quests: MessageReader<'w, 's, QuestUpdate>,
    panels: MessageReader<'w, 's, OpenPanel>,
    trades: MessageReader<'w, 's, OpenTrade>,
    vendors: Query<'w, 's, &'static crate::play::Prop>,
    runes: MessageReader<'w, 's, OpenReturnRune>,
}

fn scripted_page(
    mut requests: PageRequests,
    mut menu: ResMut<Menu>,
    mut clock: ResMut<Time<Virtual>>,
    c: Content,
    actor: Query<(&Inventory, &Vitals, &mut Selector)>,
) {
    let Some((bag, stats, mut selector)) = menu.actor(actor) else {
        return;
    };
    let owner = menu.owner;
    let mut requested = false;
    // A display frame can run before the request settles or several steps
    // later. Only a settled quest changes the host's page.
    for &update in requests.quests.read() {
        if owner != PlayerId::HOST || !menu.open {
            continue;
        }
        match update {
            QuestUpdate::Dialogue if menu.showing(Section::Trade) => {
                menu.close();
                menu.pause(&mut clock, false);
            }
            QuestUpdate::Trade if menu.showing(Section::Trade) => menu.refresh(&c, bag, stats),
            QuestUpdate::Journal if menu.showing(Section::Journal) => {
                // Accepting jobs re-sorts the journal.
                menu.inspect(Target::Outside);
                menu.refresh(&c, bag, stats);
            }
            _ => {}
        }
    }
    let panel = requests
        .panels
        .read()
        .filter(|m| m.0 == owner)
        .last()
        .map(|m| m.1);
    let terminal = match panel {
        Some(Panel::Terminal(page)) => Some((page, 0)),
        _ => None,
    };
    let scripts = requests
        .story
        .read()
        .filter(|_| owner == PlayerId::HOST)
        .filter_map(|cmd| match *cmd {
            StoryCommand::Pip(page, subpage) => Some((page, subpage)),
            _ => None,
        });
    for (page, subpage) in scripts.chain(terminal) {
        if (page, subpage) == (5, 1) {
            selector.close();
            menu.open_defeat_load(&c, bag, stats);
            menu.pause(&mut clock, false);
            return;
        }
        if !menu.script_page(page, subpage) {
            warn!("Unsupported Pip-Buck page {page}/{subpage}");
            continue;
        }
        if menu.section == Section::Appearance {
            menu.vault.available = false;
            menu.mirror = Some(Mirror::new(stats.appearance));
        }
        requested = true;
    }
    if let Some(Panel::Station(station, source)) = panel {
        menu.trade = default();
        menu.work.at = Some(station);
        menu.work.source = Some(source);
        let tab = *menu.work.tabs().start();
        menu.select_page(Section::Work, tab);
        requested = true;
    }
    if let Some(&request) = requests.trades.read().filter(|m| m.2 == owner).last()
        && let Ok(prop) = requests.vendors.get(request.0)
        && let Some(trade) = crate::play::trade::Trade::open(
            request,
            &c.room.objects[prop.0],
            &c,
            stats,
            &mut requests.commands,
        )
    {
        menu.work = default();
        menu.trade = trade::TradePage::new(trade);
        menu.section = Section::Trade;
        requested = true;
    }
    if matches!(panel, Some(Panel::Map)) {
        menu.journal.travel = true;
        menu.select_page(Section::Journal, journal::Tab::World as u8);
        requested = true;
    }
    if matches!(panel, Some(Panel::Stand)) {
        menu.keys.clear();
        menu.section = Section::Stand;
        requested = true;
    }
    // A favorite requests the same confirmation as clicking the rune.
    // Never replace a scripted page with a shortcut from the same tick.
    let rune = requests
        .runes
        .read()
        .filter(|m| m.0 == owner)
        .last()
        .filter(|_| !requested);
    if let Some(&OpenReturnRune(_, id)) = rune {
        menu.select_page(Section::Inventory, c.entry(id).tab);
        let filter = menu.tab as usize - 1;
        menu.filters[filter] = 0;
    }
    if requested || rune.is_some() {
        selector.close();
        menu.open(&c, bag, stats);
        if let Some(&OpenReturnRune(_, id)) = rune {
            menu.inventory_action = InventoryAction::ReturnRune;
            if let Some(index) = menu.rows.iter().position(|&row| row == id) {
                menu.offset = index.min(menu.list_limit());
                menu.point(&c.data);
            }
        }
        menu.pause(&mut clock, false);
    }
}

fn process(
    mut input: WorldInput,
    mut state: ResMut<Menu>,
    mut io: Interaction,
    c: Content,
    actor: Query<(
        &Player,
        &mut Inventory,
        &mut Vitals,
        &Controls,
        &mut Selector,
        &mut Focus,
        &mut crate::play::sats::Sats,
    )>,
) {
    let m = &mut *state;
    let Some(mut actor) = m.actor(actor) else {
        return;
    };
    let (player, bag, stats, controls, selector, focus, sats) = &mut actor;
    let window = match m.live {
        Some(view) => Some(view.window),
        None => input.window.single().ok().map(WindowSample::from),
    };
    let Some(window) = window else {
        return;
    };
    let standalone = m.live.is_none();
    let host = m.owner == PlayerId::HOST;
    let now = io.real.elapsed_secs_f64();
    m.played_secs = io.real.elapsed().as_secs();
    input.capture.through = None;
    input.capture.selector_through = None;
    if input.title.is_some() && input.console.open {
        input.console.close();
    }
    input.capture.console = input.console.open;
    let waiting = input.capture.streaming;
    if host && !waiting && !m.unfocused && !input.console.open {
        input
            .lessons
            .tick(m.live.map_or(io.real.delta_secs(), |v| v.frame_delta));
    }
    // In a live session death can interrupt a trade or an inventory screen.
    let downed = !standalone && !stats.active();
    if downed && m.open && m.mode == MenuMode::Game {
        m.close();
    }
    let story = io.story.for_actor(m.owner);
    let blocked = downed || story.is_some_and(StoryState::input_blocked);
    let retry_load = story.is_some_and(StoryState::can_reopen_load);
    if (blocked && !m.open) || (host && input.lessons.active()) {
        m.keys.clear();
        m.pressed = None;
    }
    let previous = m.inventory_scope();
    let size = window.size;
    if m.stage.resize(size, window.scale) {
        m.cursor = window.cursor.map(|p| m.stage.point(p));
        if m.open {
            m.point(&c.data);
            m.dirty = true;
        }
    }
    if m.notice.is_some_and(|(_, end)| now >= end) {
        m.notice = None;
        m.dirty = true;
    }
    for (event, id) in input.events.read_with_id() {
        let lesson = host && input.lessons.blocks_play(&io.story);
        if input.title.is_some() || m.open || (standalone && sats.planning()) || lesson {
            input.capture.through = Some(id.id);
            selector.close();
        }
        match event {
            WindowEvent::WindowFocused(focus) if m.watch_focus => {
                m.unfocused = !focus.focused;
                if m.unfocused {
                    selector.close();
                    m.keys.clear();
                    m.stop_listening();
                    m.pressed = None;
                }
            }
            event if crate::input::lost_focus(event) => {
                selector.close();
                m.changed_items.extend(m.vault.editing.take());
                scroll::cancel(m);
                m.stop_listening();
                m.keys.clear();
                m.pressed = None;
            }
            _ if m.unfocused || input.title.is_some() && !m.open => continue,
            _ if waiting && let Some((button, state)) = InputButton::event(event) => {
                if !state.is_pressed() {
                    m.keys.remove(&button);
                    m.pressed = None;
                }
                continue;
            }
            _ if standalone
                && (input.console.open
                    || (input.title.is_none() && crate::client::console::toggle(event))) =>
            {
                input.capture.through = Some(id.id);
                input.capture.console = true;
                selector.close();
                m.keys.clear();
                m.pressed = None;
                if !input.console.open {
                    m.stop_listening();
                    scroll::cancel(m);
                    m.mark_timer = None;
                }
                input.console.read(event);
                if !input.console.open && m.open {
                    m.cursor = window.cursor.map(|p| m.stage.point(p));
                    if stats
                        .progress
                        .allocation(&c.data.progression, &m.status.pending)
                        .is_none()
                    {
                        m.reset_list();
                    }
                    m.refresh(&c, bag, stats);
                }
                continue;
            }
            _ if m.listening.is_none()
                && m.vault.editing.is_none()
                && crate::client::display_shortcut(event, window.windowed, &c.keys) =>
            {
                io.fullscreen(m);
                continue;
            }
            _ if io.capture_binding(m, event) => continue,
            _ if let Some((_, position)) = crate::input::cursor_event(event) => {
                if position.is_some() && size.min_element() <= 0. {
                    continue;
                }
                m.cursor = position.map(|p| m.stage.point(p));
                if let Some(point) = m.cursor {
                    if m.system_error(stats) {
                        continue;
                    }
                    if m.local_map() {
                        m.journal.map.motion(point);
                    }
                } else {
                    scroll::cancel(m);
                    m.pressed = None;
                }
                if standalone {
                    input.sats.cursor(sats, position);
                }
                if m.open {
                    m.point(&c.data);
                    if position.is_some() {
                        io.drag_volume(m, &c.data);
                        m.drag_swatch();
                    }
                }
            }
            _ if lesson => {
                if let WindowEvent::MouseButtonInput(button) = event
                    && button.button == MouseButton::Left
                    && button.state.is_pressed()
                {
                    input.lessons.dismiss();
                }
            }
            _ if blocked && !m.open => {
                if retry_load
                    && let Some((button, state)) = InputButton::event(event)
                    && state.is_pressed()
                    && c.keys.0.get(&button) == Some(&Action::Pip)
                {
                    m.keys.insert(button);
                    m.open_defeat_load(&c, bag, stats);
                    input.capture.through = Some(id.id);
                    io.cue(3);
                }
                continue;
            }
            _ if m.saves.as_ref().is_some_and(|s| s.request.is_some()) => continue,
            // PipBuck.supply(-1) keeps the close button, but no input may
            // reach a page hidden behind the failure message.
            _ if m.system_error(stats) => {
                let Some((button, state)) = InputButton::event(event) else {
                    continue;
                };
                if !state.is_pressed() {
                    m.keys.remove(&button);
                } else if button == InputButton::Key(KeyCode::Escape)
                    || c.keys.0.get(&button) == Some(&Action::Pip)
                    || button == InputButton::Mouse(MouseButton::Left)
                        && m.hit(&c.data) == Target::Close
                {
                    io.toggle_menu(&c, m, bag, stats);
                }
            }
            WindowEvent::MouseWheel(wheel)
                if m.open
                    && m.list_scrollable()
                    && !matches!(m.hover, Target::Help | Target::Mass)
                    && wheel.y != 0. =>
            {
                if !m.map_wheel(&c.data, wheel.y) {
                    scroll::wheel(m, &c.data, wheel.y);
                }
            }
            WindowEvent::MouseButtonInput(button)
                if m.open && matches!(button.button, MouseButton::Left | MouseButton::Right) =>
            {
                if button.button == MouseButton::Left
                    && m.map_drag(&c.data, button.state.is_pressed())
                {
                    m.pressed = None;
                    continue;
                }
                if button.state.is_pressed() {
                    m.changed_items.extend(m.vault.editing.take());
                    if m.confirm_title
                        && (button.button != MouseButton::Left || m.hover != Target::ReturnTitle)
                    {
                        m.confirm_title = false;
                        m.dirty = true;
                    }
                }
                if m.showing(Section::Options) && io.volume_click(m, &c.data, button) {
                    continue;
                }
                if scroll::input(m, &c.data, Some(button), now) {
                    continue;
                }
                if button.state.is_pressed() {
                    m.pressed = Some((m.hover, button.button));
                    m.drag_swatch();
                } else if m.pressed.take() == Some((m.hover, button.button)) {
                    io.click(&c, m, button.button, (player, bag, stats), (focus, sats));
                }
            }
            WindowEvent::KeyboardInput(key)
                if m.open
                    && m.showing(Section::Vault)
                    && key.state.is_pressed()
                    && let Some(id) = m.vault.key(bag, key.key_code) =>
            {
                if m.vault.editing.is_none() {
                    m.changed_items.insert(id);
                } else {
                    m.dirty = true;
                }
            }
            _ if let Some((button, state)) = InputButton::event(event) => {
                if !state.is_pressed() {
                    m.keys.remove(&button);
                    continue;
                }
                // Main mouse buttons belong to pointer interactions above.
                // Side buttons are ordinary bindings, including in the menu.
                let pointer = matches!(
                    button,
                    InputButton::Mouse(
                        MouseButton::Left | MouseButton::Middle | MouseButton::Right
                    ) | InputButton::WheelUp
                        | InputButton::WheelDown
                );
                if !pointer && !m.keys.insert(button) {
                    continue;
                }
                let sats_handled = if standalone {
                    !m.open
                        && input.sats.press(
                            button,
                            m.cursor.map(|p| m.stage.pixel(p)),
                            (player, bag, stats),
                            (focus, sats),
                        )
                } else {
                    sats.planning()
                };
                if sats_handled {
                    continue;
                }
                let action = c.keys.0.get(&button).copied();
                if !m.open
                    && !controls.automatic()
                    && stats.can_attack()
                    && (!input.clock.is_paused() || m.paused_here)
                    && selector.press((button, action), m, &c, bag, stats, now)
                {
                    input.capture.selector_through = Some(id.id);
                    continue;
                }
                if pointer {
                    continue;
                }
                let (section, tab) = match action {
                    _ if m.open && button == InputButton::Key(KeyCode::Escape)
                        || action == Some(Action::Pip) =>
                    {
                        io.toggle_menu(&c, m, bag, stats);
                        continue;
                    }
                    _ if m.mode != MenuMode::Game => continue,
                    Some(Action::Map) if m.local_map() => {
                        m.close();
                        continue;
                    }
                    Some(Action::Status) => (Section::Status, 1),
                    Some(Action::Skills) => (Section::Status, 2),
                    Some(Action::Medical) => (Section::Status, 5),
                    Some(Action::Inventory) if !m.open || !m.showing(Section::Inventory) => {
                        (Section::Inventory, 0)
                    }
                    Some(Action::Map) => (Section::Journal, journal::Tab::Local as u8),
                    Some(Action::Quest) => (Section::Journal, journal::Tab::Quests as u8),
                    Some(action)
                        if m.open
                            && let Target::Row(Line::Item(id)) = m.inspected
                            && m.tab <= 3
                            && let Some(slot) = Controls::slot_for(action, m.run_held(&c.keys)) =>
                    {
                        if !Inventory::accepts_slot(&c.catalog, &c.data, id, slot) {
                            let key = if slot < 29 {
                                "info/onlySpell"
                            } else {
                                "info/onlyExpl"
                            };
                            focus.notify(key);
                            continue;
                        }
                        let previous = bag.shortcut_items(slot);
                        if bag.bind_shortcut(id, slot) {
                            m.changed_items.insert(id);
                            m.changed_items.extend(previous);
                            io.cue(1);
                        }
                        continue;
                    }
                    _ => continue,
                };
                m.select_page(section, tab);
                m.open(&c, bag, stats);
            }
            _ => {}
        }
    }
    scroll::input(m, &c.data, None, now);
    let current = m.inventory_scope();
    if current != previous {
        m.mark_timer = None;
        if current.is_some() {
            bag.expire_marks(io.real.elapsed());
        }
    }
    // PipPageInv.step keeps ticking when the world is paused. The last
    // inspected item remains the target after moving into an empty area.
    if let Target::Row(Line::Item(id)) = m.inspected
        && !input.console.open
        && bag.mark(id).is_some()
    {
        match m.mark_timer {
            Some((last, end)) if last == id => {
                if now >= end {
                    if bag.read_mark(id) {
                        m.changed_items.insert(id);
                    }
                    m.mark_timer = None;
                }
            }
            _ => m.mark_timer = Some((id, now + 29. / f64::from(crate::room::REFERENCE_HZ))),
        }
    } else {
        m.mark_timer = None;
    }
    let lesson = host && input.lessons.blocks_play(&io.story);
    if m.open
        || sats.planning()
        || !stats.can_attack()
        || m.unfocused
        || blocked
        || lesson
        || input.title.is_some()
    {
        selector.close();
    } else if selector.expired(now) {
        selector.confirm(&c.catalog, &c.data, bag, weapon_rules(stats));
    }
    input.capture.selecting = selector.active();
    let overlay = waiting
        || input.title.is_some()
        || input.console.open
        || retry_load
        || lesson
        || selector.active();
    input.capture.modal = m.open || overlay;
    m.pause(&mut input.clock, overlay || sats.planning());
}

#[test]
fn scrolling_and_hover_use_the_painted_rows_without_replacing_the_page() {
    let mut data = PipData::default();
    for key in ["main", "journal", "work_main", "save_main"] {
        data.layout.insert(key.into(), [-100., -100., 10., 10.]);
    }
    data.layout.insert("tab".into(), [0., 0., 120., 20.]);
    data.layout.insert("row".into(), [0., 50., 450., 20.]);
    let mut menu = Menu {
        open: true,
        section: Section::Work,
        offset: 2,
        ..default()
    };
    menu.work.at = Some(CraftStation::Workbench);
    menu.work.page = 1;
    menu.work.recipes = (100..120).collect();
    let (index, by) = menu.visible_rows().last().unwrap();
    assert_eq!(index, 19);
    let first = vec2(10., 60.);
    menu.cursor = Some(first + by);
    menu.point(&data);
    assert!(menu.inspected == Target::Row(Line::Recipe(119)));
    menu.detail.rendered = true;
    menu.cursor = None;
    menu.point(&data);
    assert!(menu.inspected == Target::Row(Line::Recipe(119)) && menu.detail.rendered);
    for point in [first, first + by] {
        menu.cursor = Some(point);
        menu.point(&data);
    }
    assert!(
        menu.inspected == Target::Row(Line::Recipe(119)) && !menu.detail.rendered && !menu.dirty
    );

    menu.detail.rendered = true;
    scroll::wheel(&mut menu, &data, -1.);
    assert!(menu.detail.rendered && menu.offset == 2 && !menu.dirty);
    scroll::wheel(&mut menu, &data, 1.);
    assert!(menu.hover == Target::Row(Line::Recipe(118)) && menu.inspected == menu.hover);
    assert!(!menu.detail.rendered && menu.offset == 1 && !menu.dirty);

    menu.work.at = Some(CraftStation::PortableRepair);
    menu.work.page = 3;
    menu.cursor = Some(vec2(10., 10.));
    assert!(menu.hit(&data) == Target::Outside);
    menu.cursor = Some(vec2(10. + 2. * TAB_WIDTH, 10.));
    assert!(menu.hit(&data) == Target::Tab(3));
}

#[test]
fn save_overlay_owns_confirmation_and_the_file_button() {
    let mut menu = Menu {
        section: Section::Inventory,
        inventory_action: InventoryAction::ReturnRune,
        tab: 3,
        open: true,
        ..default()
    };
    assert!(menu.confirmation() == Some((Target::ReturnRune, "retr")));
    menu.saves = Some(Browser {
        page: Some(Page::Save),
        hardcore: Some(2),
        selected: Some(SaveTarget::Slot(1)),
        ..default()
    });
    assert!(menu.inventory_scope().is_none());
    assert!(menu.confirmation().is_none());

    // Dragging between two buttons for Load must cancel the original press.
    let mut data = PipData::default();
    for key in ["main", "journal", "help"] {
        data.layout.insert(key.into(), [-100., -100., 10., 10.]);
    }
    data.layout.insert("save_main".into(), [0., 60., 100., 20.]);
    data.layout.insert("tab".into(), [0., 0., 100., 20.]);
    menu.cursor = Some(vec2(10., 70.));
    menu.point(&data);
    let pressed = menu.hover;
    menu.cursor = Some(vec2(10., 10.));
    menu.point(&data);
    assert!(pressed == Target::Saves && menu.hover == Target::SaveTab(Page::Load));
    assert!(pressed != menu.hover);

    let browser = menu.saves.as_mut().unwrap();
    assert!(!browser.file_allowed() && browser.request_for(Target::File).is_none());
    browser.selected = Some(SaveTarget::Slot(2));
    assert!(menu.confirmation() == Some((Target::ConfirmSlot, "opt2")));
    menu.page(Some(Page::Load));
    let browser = menu.saves.as_ref().unwrap();
    assert!(
        browser.file_allowed()
            && matches!(browser.request_for(Target::File), Some(SaveRequest::Browse))
    );
    assert!(menu.confirmation().is_none());
}

#[test]
fn return_to_title_uses_the_same_confirmation_on_options_and_save_pages() {
    let mut menu = Menu {
        section: Section::Options,
        open: true,
        ..default()
    };
    assert!(menu.confirmation() == Some((Target::ReturnTitle, "returnTitle")));
    menu.confirm_title = true;
    assert!(menu.confirmation() == Some((Target::ReturnTitle, "confirmTitle")));
    menu.page(None);
    assert!(menu.confirmation() == Some((Target::ReturnTitle, "returnTitle")));
    let back = |menu: &Menu| {
        menu.main_tabs()
            .find(|(_, target, _)| *target == Target::ReturnTitle)
            .map(|(_, _, key)| key)
    };
    menu.saves = Some(Browser::default());
    for page in [Page::Load, Page::Save] {
        menu.page(Some(page));
        assert_eq!(back(&menu), Some("returnTitle"));
        menu.confirm_title = true;
        assert_eq!(back(&menu), Some("confirmTitle"));
    }
    menu.page(None);
    assert_eq!(back(&menu), None);
    menu.mode = MenuMode::Defeat;
    assert!(menu.confirmation().is_none());
    menu.open_title_options();
    assert!(menu.confirmation() == Some((Target::Close, "returnTitle")));
}

#[test]
#[ignore = "requires the compiled PipBuck layout"]
fn log_tab_and_return_rune_confirmation_have_distinct_hits() {
    let data = &crate::content::PIP;
    let mut menu = Menu::default();
    menu.mode = MenuMode::Game;
    menu.open = true;
    menu.section = Section::Options;
    let (offset, target, _) = menu.main_tabs().find(|(_, _, key)| *key == "opt5").unwrap();
    let center = |name: &str| {
        let [x, y, w, h] = data.layout[name];
        vec2(x + w * 0.5, y + h * 0.5)
    };
    menu.cursor = Some(center("tab") + offset);
    assert!(menu.hit(data) == target);
    assert!(menu.script_page(5, 5));
    assert!(menu.showing(Section::Log) && menu.confirmation().is_none());
    menu.section = Section::Inventory;
    menu.tab = 3;
    menu.inventory_action = InventoryAction::ReturnRune;
    menu.cursor = Some(center("ok"));
    assert!(menu.hit(data) == Target::ReturnRune);
}
