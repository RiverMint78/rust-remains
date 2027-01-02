//! The playable room. Shared by the native client and fixed-step integration tests.
use crate::{
    catalog::{Catalog, Kind as GoodKind},
    input::{Action, ApplyControls, Controls, SHORTCUT_ACTIONS},
    inventory::{Inventory, SelectionRules, advance_switches},
    motor::{CoverProp, GRAVITY, MotionEvent, Player, Shelf, Surfaces},
    physics::Layer,
    room::{Kind, REFERENCE_HZ, Room, TILE},
    story::{StoryCommand, StoryRequest, StoryState, StoryStep},
};
use avian2d::prelude::*;
use bevy::{ecs::query::QueryData, prelude::*};

/// Session data shared by the worlds that run sequentially on one clock.
/// Keep Bevy's normal read / exclusive write access on its owning resource.
/// A conflicting borrow is a logic error, never a reason to wait on another room.
#[derive(Default)]
pub struct Shared<T>(std::sync::Arc<std::sync::RwLock<T>>);

impl<T> From<T> for Shared<T> {
    fn from(value: T) -> Self {
        Self(std::sync::Arc::new(std::sync::RwLock::new(value)))
    }
}

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Shared<T> {
    #[track_caller]
    pub fn read(&self) -> std::sync::RwLockReadGuard<'_, T> {
        self.0
            .try_read()
            .expect("session state already borrowed for writing")
    }

    #[track_caller]
    pub fn write(&mut self) -> std::sync::RwLockWriteGuard<'_, T> {
        self.0.try_write().expect("session state already borrowed")
    }
}

/// Stable within a session, independent of the current room and its ECS entities.
#[derive(Component, Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[require(
    Focus,
    Pointer,
    Surfaces,
    ShortcutWait,
    ranged::Aim,
    swing::Swing,
    sats::Sats,
    vision::Vision,
    electrical::Circuit,
    crate::creature::Senses
)]
pub struct PlayerId(pub u32);

impl PlayerId {
    pub const HOST: Self = Self(0);
}

/// The local audio mix follows one player, independently of AI hearing.
#[derive(Clone, Copy, Resource)]
pub(crate) struct Listening(pub PlayerId);

/// Present only in a shared session. Gameplay can query these settings
/// independently of the transport and the room scheduler.
#[derive(Resource, Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct PartyRules {
    pub friendly_fire: bool,
    pub shared_sight: bool,
}

#[derive(Component, Default)]
struct ShortcutWait([bool; SHORTCUT_ACTIONS.len()]);

#[derive(Component, Clone, Copy)]
pub struct Prop(pub usize);

#[derive(Component)]
pub(crate) struct AnchoredStorage;

#[derive(Clone, Copy)]
pub(crate) enum Lifter {
    Player(PlayerId),
    Resident(i32),
}

impl Lifter {
    fn faction(self) -> i32 {
        match self {
            Self::Player(_) => hazards::proximity::PLAYER,
            Self::Resident(side) => side,
        }
    }

    fn player(self) -> Option<PlayerId> {
        match self {
            Self::Player(id) => Some(id),
            Self::Resident(_) => None,
        }
    }
}

#[derive(Component, Default)]
pub(crate) struct Falling {
    pub(crate) grounded: bool,
    wet: bool,
    impact: boxes::Impact,
    // Incoming motion before Avian resolves contact with another body.
    approach: Vec2,
    approach_spin: f32,
    placing: bool,
    pub(crate) slow_frames: u8,
    lifter: Option<Lifter>,
    pub(crate) launched: bool,
    // Non-rigid targets enclosing the center at release. Room slots survive
    // entity replacement when the room moves to the background.
    launch_overlaps: Vec<usize>,
    // Remaining Unit.t_throw time for units driven by Avian.
    through_ledges: f32,
    touching_players: smallvec::SmallVec<[PlayerId; 2]>,
    riders: boxes::Riders,
    turning: bool,
}

#[cfg(all(feature = "client", feature = "coop"))]
impl Falling {
    pub(crate) fn observed(&self) -> Self {
        Self {
            grounded: self.grounded,
            launched: self.launched,
            ..default()
        }
    }
}

#[derive(Component, Default, Clone)]
pub struct Pointer(pub Option<Vec2>);

#[derive(QueryData)]
#[query_data(mutable)]
struct PlayerPortal {
    pointer: &'static Pointer,
    aim: &'static mut ranged::Aim,
    swing: &'static mut swing::Swing,
    sats: &'static mut sats::Sats,
}

impl PlayerPortalItem<'_, '_> {
    // Area.teleport and both blink spells use Unit.teleport. Reset both
    // ends of the equipped weapon's motion before the next contact sample.
    fn land(
        &mut self,
        room: &Room,
        feet: Vec2,
        actor: &mut Player,
        position: &mut Position,
        bag: &mut Inventory,
    ) {
        actor.teleport(feet);
        position.0 = actor.center(room);
        // A surviving order would restart the whole burst after setNull.
        self.sats.clear();
        if bag.held().is_some() {
            // Keep rounds already transferred, spell cooldowns and switch time.
            bag.reset_primary();
            let cursor = self.pointer.0.unwrap_or(position.0);
            let retract = bag.selected() != bag.held();
            self.aim
                .move_to(ranged::anchor(actor, room, cursor, retract, false));
            self.swing
                .move_to(ranged::anchor(actor, room, cursor, retract, true));
        }
    }
}

#[derive(Message, Clone)]
pub struct ItemTaken {
    pub owner: PlayerId,
    pub id: crate::catalog::Id,
    pub count: u32,
    /// World pickups, scripted gifts and quest rewards have a world caption.
    pub feet: Option<Vec2>,
}

#[derive(Message, Clone)]
pub enum PlayerEmission {
    Poison(Vec2),
    Flame(Vec2),
    DefeatSpark(Vec2),
    Blind(Vec2),
    Blood { center: Vec2, count: u32 },
    Transform(Vec2),
    Morph(Vec2),
    Alicorn(Vec2),
    FlightTrail { center: Vec2, velocity: Vec2 },
    Teleport { from: Vec2, to: Vec2, size: Vec2 },
    Fetter(Vec2),
}

/// Interact.shine follows the remotely unlocked object, not the terminal.
#[derive(Message, Clone)]
pub struct RemoteUnlock(pub Entity);

#[derive(Message, Clone)]
pub struct Freed(pub Entity);

#[derive(Message)]
pub(crate) struct TrapTriggered {
    index: usize,
    center: Vec2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrapVisual {
    Alarm,
    Flash,
    Underwater,
    Plasma,
    ThunderheadBlast,
    ThunderheadPlasma,
    Ice,
    Emp,
    Gas,
    PinkCloud,
    Acid,
    Fire,
    Bale,
    Sparkle,
}

#[derive(Message, Clone, Copy)]
pub struct TrapEffect {
    pub center: Vec2,
    pub visual: TrapVisual,
    pub radius: f32,
    pub shake: f32,
}

/// A visual jolt with no effect on simulation bodies.
#[derive(Message, Clone)]
pub struct CameraImpulse(pub Vec2);

#[derive(Message)]
pub struct Cue(pub String, pub f32);

/// Position at contact in room units. Stereo placement is sampled at onset.
#[derive(Message)]
pub struct SpatialCue(pub Cue, pub Vec2);

/// A player weapon motor is driven by its trigger. Unlike world-space
/// sounds, two users of the same sample must never share the player's loop.
#[derive(Message)]
pub struct MotorCue {
    pub owner: PlayerId,
    pub sample: String,
    pub position: Vec2,
    /// Remaining spin on a new press. Subsequent requests only sustain it.
    pub start_charge: Option<f32>,
}

fn sound_at(out: &mut MessageWriter<SpatialCue>, position: Vec2, key: &str, volume: f32) {
    if !key.is_empty() && volume > 0. {
        out.write(SpatialCue(Cue(key.into(), volume), position));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberKind {
    Creature {
        target: Entity,
        critical: bool,
        sneak: bool,
    },
    CreatureMiss(Entity),
    Periodic,
    PinkCloud,
    Status(Entity, &'static str),
    Player(PlayerId),
    PlayerCritical(PlayerId),
    Miss(PlayerId),
    Potion,
    Regeneration,
    MagicHealth,
    Radiation,
    Experience(PlayerId),
}

/// Damage is recorded before clamping HP. Timing belongs to the simulation
/// so a slow render frame cannot merge unrelated hits.
#[derive(Message, Clone)]
pub struct CombatNumber {
    pub kind: NumberKind,
    pub center: Vec2,
    pub amount: f32,
    pub time: f64,
}

impl CombatNumber {
    fn healing(amount: f32, center: Vec2, time: &Time<Fixed>) -> Option<Self> {
        (amount > 0.5).then(|| Self {
            kind: NumberKind::Regeneration,
            center,
            amount,
            time: time.elapsed_secs_f64(),
        })
    }

    // Unit.damage suppresses small D_INSIDE ticks only. Other sources may
    // still show e.g. a single point from a bite or a bleeding wound.
    fn show_damage(kind: u8, amount: f32) -> bool {
        kind != 100 || amount >= 5.
    }
}

#[derive(Message, Debug, Clone, Copy)]
pub struct UseShortcut(pub u8, pub Entity);

#[derive(Message)]
pub struct Experience {
    pub amount: u32,
    pub center: Option<Vec2>,
}

#[derive(Message, Clone)]
pub struct LevelUp {
    pub owner: PlayerId,
    pub level: u32,
}

/// Motion input (including kick priority) is ready for inventory actions.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DispatchShortcuts;

/// Use items before integrating the body. Switching equipment still follows
/// the current attack, which belongs to the weapon held on entry.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UseItems;

/// World contacts and player motion join here before target selection.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct InteractStep;

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct AttackStep;

/// The last effects in the outgoing room, including sounds from its neighbours.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct RoomEffects;

/// Publish the destination and local poses before the last views of this step.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct RoomTransition;

#[derive(Clone)]
pub(crate) struct Notice {
    #[cfg(feature = "client")]
    pub key: std::borrow::Cow<'static, str>,
    pub name: Option<String>,
    pub item: Option<crate::catalog::Id>,
    pub value: Option<u32>,
    pub total: Option<u32>,
    pub at: Option<Vec2>,
}

impl Focus {
    // Snapshot grips for one pass over sprites or bodies. A room change
    // can replace the entities, so never cache this list between systems.
    pub(crate) fn held_entities<'a>(
        players: impl IntoIterator<Item = &'a Self>,
    ) -> smallvec::SmallVec<[Entity; 2]> {
        players
            .into_iter()
            .filter_map(|focus| focus.carried)
            .collect()
    }

    pub(crate) const MAX_NOTICES: usize = 6;

    pub(crate) fn notify(
        &mut self,
        _key: impl Into<std::borrow::Cow<'static, str>>,
    ) -> &mut Notice {
        // The HUD limits visible lines after forwarding each notice to the log.
        #[cfg(not(feature = "client"))]
        if self.notices.len() == Self::MAX_NOTICES {
            self.notices.pop_front();
        }
        self.notices.push_back(Notice {
            #[cfg(feature = "client")]
            key: _key.into(),
            name: None,
            item: None,
            value: None,
            total: None,
            at: None,
        });
        self.notices.back_mut().unwrap()
    }

    pub(crate) fn reward(&mut self, key: &'static str, name: String, value: u32) {
        let notice = self.notify(key);
        notice.name = (!name.is_empty()).then_some(name);
        notice.value = Some(value);
    }

    fn end_interaction(&mut self, entity: Entity) {
        if self.selected == Some(entity) {
            self.can_use = false;
        }
        if self.working.is_some_and(|work| work.entity == entity) {
            self.working = None;
        }
    }

    pub(crate) fn forget(&mut self, entity: Entity) {
        self.end_interaction(entity);
        if self.selected == Some(entity) {
            self.selected = None;
            self.can_lift = false;
        }
        if self.carried == Some(entity) {
            self.drop_carried();
        }
    }

    // Releasing the body must not re-arm the button that picked it up.
    pub(crate) fn drop_carried(&mut self) {
        self.turn = None;
        self.carried = None;
        self.carried_mass = 0.;
        self.grip_mass = 0.;
    }
}

#[derive(Component, Default, Clone)]
pub struct Focus {
    pub selected: Option<Entity>,
    pub(crate) can_use: bool,
    pub(crate) can_lift: bool,
    /// Live mass for throwing and display. Sustaining a grip uses the
    /// load measured at pickup, even after an anchored body comes free.
    pub(crate) carried_mass: f32,
    pub(crate) grip_mass: f32,
    pub carried: Option<Entity>,
    pub(crate) notices: std::collections::VecDeque<Notice>,
    #[cfg(feature = "client")]
    pub(crate) remark: Option<&'static str>,
    pickup_time: f32,
    used: bool,
    tele_key: telekinesis::TeleKey,
    pub(crate) guide: telekinesis::Guidance,
    turn: Option<telekinesis::Turn>,
    pub(crate) working: Option<Work>,
}

/// A passage's opening timeline keeps playing if the use key is released.
#[cfg(feature = "client")]
#[derive(Component, Clone)]
pub(crate) struct Entering(pub std::time::Duration);

#[derive(Clone, Copy)]
pub struct Work {
    pub entity: Entity,
    pub started: std::time::Duration,
    pub remaining: f32,
    pub duration: f32,
    pub sound: Option<&'static str>,
    action: interaction::WorkAction,
}

mod finale;
pub(crate) mod health;
pub(crate) mod items;
pub use items::{Maintenance, WorkAt, craft, maintain, spend_points};
pub(crate) mod trade;
pub use trade::Trade;
mod transformation;
pub mod treatment;
mod trials;
pub use health::{ActiveEffect, Bubble, CriticalHealth, Vitals};

mod encounters;
pub(crate) use encounters::{Ambush, ReserveCall, spawn_reinforcement};
pub(crate) mod devices;
mod electrical;
mod events;
pub(crate) mod hazards;
mod journey;
mod quests;
#[cfg(all(test, feature = "client"))]
pub(crate) use quests::Change as QuestChange;
#[cfg(feature = "client")]
pub(crate) use quests::vendors::{AcceptAllQuests, QuestUpdate, TaskState, VendorQuest};
mod burst;
pub(crate) use burst::{creature_blast, creature_cloud, creature_death};
pub(crate) mod ranged;
pub mod sats;
mod spell;
pub(crate) use spell::CastOrigins;
mod stomp;
mod strike;
#[cfg(feature = "client")]
pub(crate) use strike::{Kick, WeaponStats};
pub(crate) mod summon;
pub(crate) mod toss;
mod traps;
pub(crate) use strike::{
    Critical, HitEffects, Infliction, Periodic, Wound, impact_gain, impact_sound,
    projectile_contact, support_hit, support_impact,
};
pub(crate) mod swing;
pub mod vision;
pub(crate) use events::Trigger;
pub(crate) use events::heal::HealBonus;
pub use journey::Journey;
pub(crate) use journey::LandEntry;
pub(crate) use journey::{Boundary, Downed, depart_creature};
#[cfg(feature = "client")]
pub(crate) use journey::{JourneySave, rescale_difficulty};
mod boxes;
pub(crate) use boxes::barrel::{BarrelOf, GunBarrel};
pub(crate) use boxes::physical_pit;
mod overlap;
use boxes::move_objects;
pub(crate) use boxes::top_at as shelf_top;
pub(crate) use overlap::Depth;
mod interaction;
pub(crate) mod platforms;
mod telekinesis;
pub(crate) use telekinesis::{LiftAim, TeleGuard};
pub use telekinesis::{TeleThrow, ThrowAim, throw_aim};
#[cfg(feature = "client")]
pub(crate) mod debug;
mod loot;
#[cfg(feature = "client")]
pub mod save;
pub(crate) use interaction::TargetBody;
use interaction::interact;
#[cfg(feature = "client")]
pub(crate) use interaction::{LockAccess, WorkLayer};
pub(crate) use loot::Acquisition;
pub use loot::Drop;
use loot::collect;

#[derive(Resource, Default, Clone)]
pub struct LootRolls(Shared<fastrand::Rng>);

impl LootRolls {
    pub fn with_seed(seed: u64) -> Self {
        Self(fastrand::Rng::with_seed(seed).into())
    }

    pub(crate) fn rng(&mut self) -> std::sync::RwLockWriteGuard<'_, fastrand::Rng> {
        self.0.write()
    }

    // Rooms share one stream. Projecting a trial reward into a save must not spend it.
    #[cfg(any(feature = "client", test))]
    fn snapshot(&self) -> Self {
        Self(self.0.read().clone().into())
    }
}

#[derive(Resource, Default)]
pub enum Loadout {
    #[default]
    Begin,
    SkipTraining,
}

/// Only co-op installs conditions on these sets. An occupied camp
/// schedules its own land while the host advances the shared campaign.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Authority {
    Land,
    Campaign,
}

#[cfg(feature = "coop")]
pub mod coop;

#[cfg(feature = "client")]
pub(crate) fn install_view(app: &mut App) {
    spell::install(app);
    summon::install_view(app);
}

pub struct PlayPlugin;
impl Plugin for PlayPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Journey>();
        Self::install_room(app);
    }
}

impl PlayPlugin {
    fn install_room(app: &mut App) {
        items::install(app);
        summon::install(app);
        boxes::install(app);
        #[cfg(feature = "client")]
        app.add_message::<save::Loaded>()
            .add_systems(
                RunFixedMainLoop,
                hazards::reveal
                    .in_set(RunFixedMainLoopSystems::BeforeFixedMainLoop)
                    .run_if(on_message::<save::Loaded>),
            )
            .add_message::<crate::creature::Burst>()
            .add_message::<crate::creature::view::Fleck>()
            .add_message::<VendorQuest>()
            .add_message::<AcceptAllQuests>()
            .add_message::<QuestUpdate>()
            .add_systems(
                PreUpdate,
                quests::vendors::transact
                    .run_if(on_message::<VendorQuest>.or_eager(on_message::<AcceptAllQuests>)),
            );
        app.init_resource::<crate::room::picking::Silhouettes>()
            .init_resource::<Loadout>()
            .init_resource::<LootRolls>()
            .init_resource::<StoryState>()
            .init_resource::<ranged::Flights>()
            .add_message::<crate::pulse::PulseFx>()
            .add_message::<crate::creature::Disturbance>()
            .add_message::<crate::creature::Alarm>()
            .add_message::<strike::Blow>()
            .add_message::<burst::Burst>()
            .add_message::<Ambush>()
            .add_message::<Trigger>()
            .add_message::<platforms::Call>()
            .add_systems(FixedUpdate, platforms::advance.before(prepare_control))
            .add_systems(
                FixedUpdate,
                (
                    loot::prepare,
                    toss::rigid::prepare.run_if(any_with_component::<toss::Toss>),
                )
                    .after(collect)
                    .before(overlap::reconcile),
            )
            .add_systems(
                FixedUpdate,
                overlap::reconcile
                    .after(move_objects)
                    .run_if(overlap::active),
            )
            .add_systems(
                FixedUpdate,
                events::auto_close
                    .before(interact)
                    .run_if(any_with_component::<events::AutoClose>),
            )
            .add_message::<events::AreaContact>()
            .add_message::<StoryRequest>()
            .add_message::<StoryCommand>()
            .add_message::<quests::Change>()
            .add_plugins(crate::breakable::BreakablePlugin)
            .add_plugins(crate::magazine::MagazinePlugin)
            .insert_resource(Gravity(vec2(0., -GRAVITY)))
            .init_resource::<CastOrigins>()
            .add_message::<electrical::Shock>()
            .add_message::<MotionEvent>()
            .add_message::<strike::Kick>()
            .add_message::<Cue>()
            .add_message::<ItemTaken>()
            .add_message::<SpatialCue>()
            .add_message::<MotorCue>()
            .add_message::<CombatNumber>()
            .add_message::<Experience>()
            .add_message::<LevelUp>()
            .add_message::<CriticalHealth>()
            .add_message::<Bubble>()
            .add_message::<PlayerEmission>()
            .add_message::<CameraImpulse>()
            .add_message::<RemoteUnlock>()
            .add_message::<Freed>()
            .add_message::<TrapTriggered>()
            .add_message::<TrapEffect>()
            .add_message::<telekinesis::Release>()
            .add_message::<TeleThrow>()
            .add_message::<UseShortcut>()
            .add_observer(loot::stack_drop)
            .add_observer(spell::repel)
            .add_systems(FixedFirst, (health::weigh, health::carried).chain())
            .add_systems(
                FixedUpdate,
                health::compulsion
                    .after(crate::input::ReadButtons)
                    .in_set(ApplyControls),
            )
            .add_systems(Startup, spawn_room)
            .add_systems(PostStartup, (vision::start, hazards::reveal))
            .add_systems(
                FixedUpdate,
                stomp::floor
                    .after(drive)
                    .before(crate::breakable::ResolveDamage),
            )
            .add_systems(
                FixedUpdate,
                (
                    (transformation::update, spell::blink::<false>)
                        .after(ApplyControls)
                        .after(advance_switches)
                        .before(prepare_control),
                    prepare_control
                        .in_set(DispatchShortcuts)
                        .after(ApplyControls)
                        .after(advance_switches)
                        .after(crate::magazine::MagazineStep),
                    drive.after(DispatchShortcuts).after(UseItems),
                ),
            )
            .add_systems(
                FixedUpdate,
                (
                    events::availability
                        .before(interact)
                        .run_if(any_with_component::<events::Conditional>),
                    interact.in_set(InteractStep).after(drive),
                    (
                        finale::artillery,
                        hazards::animate
                            .before(burst::resolve)
                            .run_if(any_with_component::<hazards::Clock>),
                        devices::step
                            .after(strike::hit)
                            .run_if(any_with_component::<devices::Clock>),
                    )
                        .after(interact)
                        .before(traps::resolve),
                    (
                        traps::watch
                            .after(strike::hit)
                            .run_if(any_with_component::<traps::Siren>),
                        traps::ring.run_if(any_with_component::<traps::Ringing>),
                    )
                        .before(traps::resolve),
                    traps::resolve
                        .after(strike::hit)
                        .before(crate::breakable::ResolveDamage)
                        .run_if(on_message::<TrapTriggered>),
                    telekinesis::release
                        .after(interact)
                        .before(interaction::sustain)
                        .run_if(on_message::<telekinesis::Release>),
                    (
                        interaction::sustain.after(interact),
                        sats::step.after(interaction::sustain),
                    ),
                    // Probe overlaps without mutating the room. Process the contacts
                    // after pickup to retain use/kill/take/area script ordering.
                    (
                        events::scan_areas,
                        electrical::pulse.run_if(any_with_component::<electrical::Emitter>),
                        events::heal::advance.run_if(any_with_component::<HealBonus>),
                    )
                        .after(interact)
                        .before(strike::hit),
                    // Body motion reads the current queued aim. Advancing the attack
                    // first could consume the order and move a held box elsewhere.
                    (cancel_targeting, health::advance, move_objects)
                        .after(sats::step)
                        .before(ranged::route),
                    ranged::route,
                    (
                        spell::advance.after(ranged::route),
                        swing::advance.after(spell::advance),
                        ranged::advance.after(swing::advance),
                        spell::blink::<true>
                            .after(ranged::advance)
                            .before(toss::advance),
                        burst::linger
                            .before(toss::advance)
                            .run_if(any_with_component::<burst::Tail>),
                        toss::advance
                            .after(ranged::advance)
                            .run_if(any_with_component::<toss::Toss>),
                        burst::resolve
                            .after(toss::advance)
                            .run_if(on_message::<burst::Burst>),
                    )
                        .in_set(AttackStep),
                    strike::hit
                        .after(AttackStep)
                        .before(crate::breakable::ResolveDamage),
                    encounters::excavate
                        .after(crate::breakable::ResolveDamage)
                        .before(events::resolve)
                        .run_if(on_message::<crate::breakable::Excavated>),
                    encounters::spawn
                        .after(crate::breakable::ResolveDamage)
                        .run_if(on_message::<Ambush>),
                    // Reload sees the inventory from before this step's pickups.
                    collect
                        .after(encounters::spawn)
                        .after(crate::magazine::tick),
                    events::areas
                        .after(collect)
                        .run_if(on_message::<events::AreaContact>),
                    events::resolve
                        .after(events::areas)
                        .before(StoryStep)
                        .run_if(events::pending),
                    (
                        events::commands,
                        finale::transform
                            .after(events::commands)
                            .run_if(on_message::<StoryCommand>),
                    )
                        .after(StoryStep)
                        .after(events::resolve),
                ),
            )
            .add_systems(
                FixedPostUpdate,
                (
                    boxes::capture.before(PhysicsSystems::First),
                    stomp::step
                        .after(PhysicsSystems::Last)
                        .before(boxes::contacts),
                    #[cfg(feature = "client")]
                    boxes::sliding_sparks
                        .after(PhysicsSystems::Last)
                        .before(boxes::contacts),
                    trials::balance_crates
                        .after(boxes::contacts)
                        .before(crate::creature::CreatureStep)
                        .run_if(any_with_component::<trials::Balance>),
                    // Read landing contacts before a late breach can remove
                    // their collider from Avian's contact graph.
                    (
                        boxes::contacts,
                        loot::finish,
                        (toss::rigid::finish, toss::transfer)
                            .chain()
                            .run_if(any_with_component::<toss::Toss>),
                    )
                        .after(PhysicsSystems::Last)
                        .before(journey::record_solve),
                    journey::record_solve.before(crate::creature::CreatureStep),
                    // A snare can kill a resident. Resolve its loot and
                    // room-local triggers before the exit snapshot.
                    hazards::step
                        .after(crate::creature::CreatureStep)
                        .before(crate::breakable::ResolveDamage)
                        .run_if(any_with_component::<hazards::Clock>),
                    // A door can break in either damage pass. Resolve its
                    // security in this room before the exit snapshot.
                    traps::resolve
                        .after(crate::breakable::ResolveDamage)
                        .before(events::resolve)
                        .run_if(on_message::<TrapTriggered>),
                    encounters::excavate
                        .after(crate::breakable::ResolveDamage)
                        .before(events::resolve)
                        .run_if(on_message::<crate::breakable::Excavated>),
                    // Wall and box collisions can destroy a creature after
                    // the story tick. Resolve room-local indices before exit.
                    events::resolve
                        .after(crate::breakable::ResolveDamage)
                        .run_if(events::pending),
                ),
            )
            .add_systems(
                FixedLast,
                (
                    // Resolve local events before crossing. Settle XP last so
                    // an exit payout and its items reach the same save.
                    (
                        journey::transfer::creatures.run_if(journey::transfer::has_departures),
                        boxes::room_edges,
                        loot::pit_receipts,
                        encounters::reinforce.run_if(encounters::alert),
                        trials::waves::tick.run_if(trials::waves::counting),
                        electrical::conduct
                            .run_if(|room: Res<Room>| !room.power_sources.is_empty()),
                        journey::transfer::collect_exits,
                        journey::track_encounter.in_set(RoomEffects),
                        journey::cross.in_set(RoomTransition),
                    )
                        .chain(),
                    trials::shutter_sounds
                        .in_set(RoomEffects)
                        .before(journey::cross)
                        .run_if(any_with_component::<trials::Shutter>),
                    (health::feedback, vision::update, hazards::reveal).after(journey::cross),
                ),
            );

        // A room runs its own encounter. An entire map schedules its sleeping
        // rooms. Only the authority resolves campaign changes and rewards.
        let background = journey::offscreen::step
            .after(journey::transfer::collect_exits)
            .before(journey::track_encounter)
            .run_if(journey::offscreen::active);
        app.add_systems(
            FixedLast,
            (
                background.in_set(Authority::Land),
                // Pit recoveries, including those from a sleeping neighbour,
                // still belong to this map. Consume them before anyone leaves.
                events::resolve
                    .after(journey::offscreen::step)
                    .before(quests::resolve)
                    .before(journey::track_encounter)
                    .run_if(events::pending),
                (
                    quests::resolve
                        .after(journey::offscreen::step)
                        .before(journey::track_encounter),
                    health::award.after(journey::cross),
                )
                    .in_set(Authority::Campaign),
            ),
        );
    }
}

fn spawn_room(
    mut commands: Commands,
    mut room: ResMut<Room>,
    mut journey: ResMut<Journey>,
    catalog: Res<Catalog>,
    loadout: Res<Loadout>,
    pip: Res<crate::pip_data::PipData>,
) {
    let feet = room.spawn_point().expect("compiled player spawn");
    let (bag, stats) = starter(&room, &journey, &catalog, &pip, &loadout);
    spawn_actor(&mut commands, &room, Player::new(feet), bag, stats);
    room.refresh_residents(&journey, false);
    spawn_environment(&mut commands, &room, &journey, default());
    loot::restore_floor(&mut commands, journey.take_floor());
}

fn starter(
    room: &Room,
    journey: &Journey,
    catalog: &Catalog,
    pip: &crate::pip_data::PipData,
    loadout: &Loadout,
) -> (Inventory, Vitals) {
    let mut stats = Vitals::new(pip.physiology);
    stats.medical = journey.campaign.read().base.as_deref() == Some(room.region.as_str());
    let trained = matches!(loadout, Loadout::SkipTraining);
    if trained {
        stats.progress.perks.insert("levitation".into(), 1);
    }
    stats.recalculate(pip);
    (Inventory::new_game(catalog, trained), stats)
}

fn spawn_actor(
    commands: &mut Commands,
    room: &Room,
    actor: Player,
    bag: Inventory,
    stats: Vitals,
) -> Entity {
    commands.spawn(player_body(room, actor, bag, stats)).id()
}

fn player_body(room: &Room, actor: Player, bag: Inventory, stats: Vitals) -> impl Bundle {
    (
        player_physics(room, &actor),
        sats::Sats::full(&stats),
        actor,
        bag,
        stats,
    )
}

fn player_physics(room: &Room, actor: &Player) -> impl Bundle + use<> {
    let (center, size) = actor.bounds(room);
    (
        Layer::actor(Collider::rectangle(size.x, size.y)),
        Position(center),
    )
}

/// Short-lived effects can survive a pause, but never a world replacement.
#[cfg(feature = "client")]
#[derive(Component, Default)]
pub(crate) struct Transient;

/// Shared read projection at the boundary between live ECS state and a room
/// snapshot. The same query feeds both travel and on-disk saves.
#[derive(QueryData)]
struct ActiveProp {
    entity: Entity,
    prop: &'static Prop,
    position: &'static Position,
    rotation: Option<&'static Rotation>,
    depth: Option<&'static Depth>,
    health: Option<&'static Health>,
    remains: Option<&'static crate::creature::Remains>,
    emergence: Option<&'static crate::creature::Emergence>,
}

/// The only damage value read or changed for an active creature, container
/// or snare. Door and wall durability belongs to their individual terrain cells.
#[derive(Component, Clone, Copy, Debug)]
pub struct Health(pub f32);

impl Health {
    pub fn alive(&self) -> bool {
        self.0 > 0.
    }

    pub(crate) fn hurt(&mut self, amount: f32) {
        self.0 = (self.0 - amount).max(0.);
    }
}

/// A return to the same room is a fresh visit, even between rendered frames.
/// The counter scopes incoming commands. Local views use change detection.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoomVisit(pub u64);

/// Owned by the current visit. Unlike an in-flight projectile, a muzzle
/// flash, decal particle or terrain collider cannot cross a room boundary.
#[derive(Component, Default)]
pub(crate) struct Terrain;

pub(crate) fn clear_room_messages<T: Message>(world: &mut World) {
    if let Some(mut messages) = world.get_resource_mut::<Messages<T>>() {
        messages.clear();
    }
}

fn spawn_environment(
    commands: &mut Commands,
    room: &Room,
    journey: &Journey,
    mut returning: journey::ResidentsAtRest,
) {
    // Retire old coordinates at the actual boundary, before restoring the
    // destination. Multiple crossings and new shots may precede one draw.
    commands.queue(|world: &mut World| {
        crate::breakable::invalidate(world);
        clear_room_messages::<crate::creature::Alarm>(world);
        clear_room_messages::<crate::creature::Disturbance>(world);
        clear_room_messages::<crate::breakable::WallHit>(world);
        clear_room_messages::<crate::breakable::Excavated>(world);
        clear_room_messages::<events::AreaContact>(world);
        clear_room_messages::<TrapTriggered>(world);
        clear_room_messages::<Ambush>(world);
        clear_room_messages::<burst::Burst>(world);
        clear_room_messages::<crate::pulse::PulseFx>(world);
        clear_room_messages::<MotionEvent>(world);
        clear_room_messages::<strike::Kick>(world);
        clear_room_messages::<electrical::Shock>(world);
        clear_room_messages::<TrapEffect>(world);
        world.get_resource_or_init::<RoomVisit>().0 += 1;
        #[cfg(feature = "client")]
        {
            clear_room_messages::<CameraImpulse>(world);
            clear_room_messages::<Bubble>(world);
            clear_room_messages::<PlayerEmission>(world);
            clear_room_messages::<RemoteUnlock>(world);
            crate::creature::view::clear_room_effects(world);
            clear_room_messages::<CombatNumber>(world);
        }
    });
    returning.resume_signals(commands);
    returning.after.resume(commands);
    electrical::enter(commands, room);
    boxes::boundaries(commands, room);
    spawn_room_props(commands, room, journey, &mut returning);
    returning.motion.contacts.restore(commands);
    spawn_static_terrain(commands, room);
}

// Entry snapshots need the live placements without triggering room entry events.
fn spawn_room_props(
    commands: &mut Commands,
    room: &Room,
    journey: &Journey,
    returning: &mut journey::ResidentsAtRest,
) {
    let positions = boxes::rest_positions(room, &returning.motion);
    for (index, center) in positions.into_iter().enumerate() {
        if room.objects[index].spawns_entity() {
            spawn_prop(commands, room, journey, index, center, returning);
        }
    }
}

pub(in crate::play) fn spawn_static_terrain(commands: &mut Commands, room: &Room) {
    // Join matching full-height runs vertically. Otherwise every tile seam
    // exposes a top edge that can catch a body pressed against a flat wall.
    let mut solids = Vec::<IRect>::new();
    let mut last = vec![None::<usize>; room.columns as usize];
    for y in 0..room.rows {
        let surface = |tile: crate::room::Tile| {
            let solid = tile.solid && tile.hp <= 0. && tile.door.is_none();
            (solid || tile.shelf).then_some((solid, tile.cut, y == 0 && tile.shaft()))
        };
        let mut x = 0;
        while x < room.columns {
            let left = x;
            x += 1;
            let cell = room.tile(left, y);
            let Some((solid, cut, guarded)) = surface(cell) else {
                if cell.slope != 0 {
                    // One continuous, one-way face per flight of stairs.
                    let dx = i32::from(cell.slope);
                    let same = |n: i32| {
                        let next = room.tile(left + n * dx, y + n);
                        next.slope == cell.slope && next.cut == 0 && surface(next).is_none()
                    };
                    if cell.cut == 0 && same(-1) {
                        continue;
                    }
                    let mut steps = 1;
                    while cell.cut == 0 && same(steps) {
                        steps += 1;
                    }
                    let foot = vec2((left + i32::from(dx < 0)) as f32, y as f32);
                    let span = vec2(dx as f32, cell.surface_y(0)) * steps as f32;
                    commands.spawn((
                        Terrain,
                        Layer::ledge(Collider::segment(Vec2::ZERO, span)),
                        Position(foot),
                    ));
                }
                continue;
            };
            while x < room.columns && surface(room.tile(x, y)) == Some((solid, cut, guarded)) {
                x += 1;
            }
            if solid && cut == 0 {
                let slot = &mut last[left as usize];
                if let Some(i) = *slot
                    && solids[i].max == ivec2(x, y)
                {
                    solids[i].max.y += 1;
                } else {
                    *slot = Some(solids.len());
                    solids.push(IRect::new(left, y, x, y + 1));
                }
                continue;
            }
            let h = 1. - f32::from(cut) * 0.25;
            let position = Position::from_xy((x + left) as f32 / 2., y as f32 + h * 0.5);
            let collider = Collider::rectangle((x - left) as f32, h);
            if solid {
                commands.spawn((Terrain, Layer::solid(collider), position));
            } else {
                let mut ledge = commands.spawn((Terrain, Layer::ledge(collider), position));
                if guarded {
                    // Props already have the full shaft boundary here.
                    ledge.insert(CollisionLayers::new(Layer::Ledge, Layer::Pickup));
                }
            }
        }
    }
    for rect in solids {
        let size = rect.size().as_vec2();
        let center = rect.min.as_vec2() + size * 0.5;
        commands.spawn((
            Terrain,
            Layer::solid(Collider::rectangle(size.x, size.y)),
            Position(center),
        ));
    }
}

fn spawn_prop(
    commands: &mut Commands,
    room: &Room,
    journey: &Journey,
    index: usize,
    center: Vec2,
    returning: &mut journey::ResidentsAtRest,
) {
    let obj = &room.objects[index];
    let travel = obj.path.map(|path| {
        returning.motion.tracks.remove(&index).map_or_else(
            || platforms::Travel::placed(center, path),
            |(_, track)| track,
        )
    });
    if obj.kind == Kind::Platform
        && let Some(track) = travel
    {
        let track = commands.spawn((Prop(index), Position(center), track)).id();
        if obj.enabled {
            commands.spawn((
                Terrain,
                platforms::Deck(track),
                Position(center),
                Layer::moving_ledge(Collider::rectangle(obj.size[0], obj.size[1])),
            ));
        }
        return;
    }
    let mut restore_arrival = |entity: &mut bevy::ecs::system::EntityCommands| {
        if let Some(timer) = returning.arrivals.remove(&index) {
            entity.insert(timer);
        }
    };
    if obj.kind == Kind::Creature
        && let Some(unit) = returning.creatures.remove(&index)
    {
        let mut entity = unit.spawn(commands, Prop(index));
        restore_arrival(&mut entity);
        if returning.handoff.as_ref().and_then(|visit| visit.boss) == Some(index) {
            let boss = entity.id();
            commands.queue(move |world: &mut World| {
                world.resource_mut::<Journey>().scene.boss = Some(boss)
            });
        }
        return;
    }
    let mut entity = if obj.is_turret()
        && let Some(unit) = returning.turrets.remove(&index)
    {
        let mut entity = commands.spawn((
            Prop(index),
            // The rigid solver owns a detached mount. The cached controller
            // can still hold the pre-settlement position of a newly woken room.
            if obj.severed() {
                Position(center)
            } else {
                unit.position
            },
            Health(obj.hp),
            unit.mount,
            unit.resistance,
        ));
        if let Some(travel) = unit.travel {
            entity.insert(travel);
        }
        entity
    } else {
        let mut entity = commands.spawn((Prop(index), Position(center)));
        if let Some(track) = travel {
            entity.insert(track);
        }
        if obj.has_health() {
            entity.insert(Health(obj.hp));
        }
        entity
    };
    restore_arrival(&mut entity);
    if room.trial.is_some() && obj.kind == Kind::Backtrack {
        entity.insert(trials::Shutter(obj.enabled));
    }
    if let Some(visit) = &mut returning.handoff {
        if let Some(clock) = visit.closing.remove(&index) {
            entity.insert(clock);
        }
    } else if obj.kind == Kind::Door
        && obj.opened
        && !obj.broken
        && !obj.pushed_open
        && obj.auto_close > 0.
    {
        entity.insert(events::AutoClose(obj.auto_close, PlayerId::HOST));
    }
    if obj.kind == Kind::Npc || obj.kind != Kind::Creature && !obj.condition.is_empty() {
        entity.insert(events::Conditional);
    }
    if let Some(switch) = obj.impact {
        entity.insert(switch);
    }
    if obj.kind == Kind::Training {
        let status = returning
            .handoff
            .as_mut()
            .and_then(|visit| visit.training.remove(&index));
        entity.insert(status.unwrap_or_default());
    }
    #[cfg(feature = "client")]
    if !obj.opened
        && obj
            .actor
            .as_ref()
            .and_then(|a| a.captive.as_ref())
            .is_some_and(|person| person.variant != 12)
    {
        entity.insert(crate::hud::CaptiveSpeech::new());
    }
    if obj.alarm_panel() && obj.interactive {
        entity.insert(traps::Siren);
    }
    if obj.device.is_some() {
        entity.insert(returning.motion.devices.remove(&index).unwrap_or_default());
    }
    if let Some(hazard) = obj.hazard.as_ref() {
        if let Some(pulse) = hazard.pulse {
            let clock = returning
                .handoff
                .as_mut()
                .and_then(|visit| visit.emitters.remove(&index));
            entity.insert(clock.unwrap_or_else(|| electrical::Emitter::new(pulse)));
        } else {
            let mut clock = returning.motion.sensors.remove(&index);
            if returning.handoff.is_none() {
                clock = clock.map(hazards::Clock::for_return);
            }
            entity.insert(clock.unwrap_or_default());
        }
    }
    attach_body(&mut entity, room, index, center, &mut returning.motion);
    if obj.phoenix && !obj.broken && obj.enabled {
        let support = entity.id();
        summon::wild::place(commands, room, journey, index, support, center);
    }
}

fn attach_body(
    entity: &mut bevy::ecs::system::EntityCommands,
    room: &Room,
    index: usize,
    center: Vec2,
    motion: &mut journey::RoomMotion,
) {
    let obj = &room.objects[index];
    if obj.has_body() {
        if obj.kind == Kind::Movable && room.stacking_trial() {
            entity.insert((LockedAxes::ROTATION_LOCKED, crate::physics::SmoothSides));
            if room.trial.as_ref().is_some_and(|t| t.id == "tower1") {
                entity.insert(trials::Balance(obj.size[0] * 0.5));
            }
        }
        let moving = motion.boxes.remove(&index);
        let mut rotation = Rotation::radians(obj.angle);
        if moving.is_none() {
            if let Some((pose @ boxes::rest::Pose(position, orientation), supports)) =
                motion.resting.remove(&index)
                && position.0 == center
                && orientation.as_radians() == obj.angle
            {
                rotation = orientation;
                entity.insert((pose, supports));
            } else if obj.severed()
                && matches!(obj.placement, crate::room::BodyPlacement::Moved { .. })
            {
                // A disk checkpoint has no contact graph. The normal sleep
                // pass validates real support before accepting this pose.
                entity.insert(boxes::rest::Pose(Position(center), rotation));
            }
        }
        spawn_prop_physics(entity, obj, moving, rotation);
        motion.contacts.place(index, entity);
        if let Some(rank) = obj.raised_rank {
            entity.insert(Depth(rank));
        }
        return;
    }
    if obj.anchored_storage() {
        entity.insert((
            AnchoredStorage,
            RigidBody::Static,
            Layer::Movable.layers(),
            Collider::rectangle(obj.size[0], obj.size[1]),
        ));
    } else if obj.anchored_turret() {
        entity.insert((
            RigidBody::Static,
            Layer::Target.layers(),
            obj.furniture_collider(),
        ));
    } else if matches!(obj.kind, Kind::Training | Kind::Door) {
        spawn_prop_physics(entity, obj, None, Rotation::IDENTITY);
    } else {
        return;
    }
    motion.contacts.register(index, entity.id());
}

pub(crate) fn spawn_prop_physics(
    entity: &mut bevy::ecs::system::EntityCommands,
    obj: &crate::room::Object,
    motion: Option<(LinearVelocity, AngularVelocity, Falling)>,
    rotation: Rotation,
) {
    if obj.has_body() {
        let collider = if obj.kind == Kind::Training {
            // Preserve the unit's configured mass while Avian derives
            // center of mass and inertia from the individual parts.
            entity.insert(Mass(obj.mass));
            boxes::training::collider(obj).clone()
        } else if obj.kind == Kind::Mine {
            entity.insert(Mass(obj.mass));
            toss::shell(&obj.id).collider()
        } else {
            if obj.overhang.is_some() {
                // A backrest changes contact points, not the load's pivot.
                entity.insert(CenterOfMass(Vec2::ZERO));
            }
            obj.furniture_collider()
        };
        entity.insert((
            Layer::movable(collider),
            ColliderDensity(obj.body_density(obj.mass)),
            rotation,
            GravityScale(1.),
            LinearDamping(0.),
            AngularDamping(0.),
            motion.unwrap_or_else(Falling::placed),
        ));
        if obj.kind == Kind::Snare {
            entity.insert(LockedAxes::ROTATION_LOCKED);
        } else if obj.severed() {
            boxes::barrel::assemble(entity, obj);
        }
    } else if obj.kind == Kind::Training {
        // An anchored target stops loose objects but stays permeable
        // to the character motor just like its free-standing variant.
        entity.insert((
            boxes::training::Anchored,
            RigidBody::Static,
            Layer::Target.layers(),
            boxes::training::collider(obj).clone(),
        ));
    } else if obj.kind == Kind::Door {
        // Keep the movie's registration point for rendering and the
        // hover target. Physics uses the same cells as the player motor.
        let bounds = obj.door_bounds();
        let size = bounds.size().as_vec2();
        let offset = bounds.min.as_vec2() + size * 0.5 - Vec2::from(obj.center);
        entity.insert(crate::breakable::ImpactSurface(bounds));
        let shape = Collider::compound(vec![(
            Position(offset),
            Rotation::IDENTITY,
            Collider::rectangle(size.x, size.y),
        )]);
        entity.insert(Layer::wall(shape, obj.permeable));
        if obj.opened {
            entity.insert(ColliderDisabled);
        }
    }
}

impl ShortcutWait {
    fn dispatch(
        &mut self,
        actor: Entity,
        controls: &mut Controls,
        shortcuts: &mut MessageWriter<UseShortcut>,
        ready: bool,
    ) {
        // UnitPlayer.control consumes each physical key once, in key order.
        // A blocked key remains eligible only until release, even if Shift changes.
        for (i, pending) in self.0.iter_mut().enumerate() {
            let key = i as u8 + 1;
            let slots = [key, key + SHORTCUT_ACTIONS.len() as u8];
            let tap = slots.into_iter().find(|&s| controls.shortcut_pressed(s));
            if !*pending && tap.is_none() {
                continue;
            }
            let held = slots.into_iter().find(|&s| controls.shortcut_held(s));
            *pending = !ready && held.is_some();
            if ready && let Some(slot) = tap.or(held) {
                shortcuts.write(UseShortcut(slot, actor));
                controls.consume_after_step(Action::Defend);
                controls.consume_after_step(Action::Attack);
            }
        }
    }
}

type Board<'a> = (
    Entity,
    &'a Prop,
    &'a Position,
    Option<&'a Rotation>,
    Option<&'a Falling>,
    Option<&'a platforms::Travel>,
    Has<crate::creature::EnemyLift>,
);

type DrivenPlayer<'a> = (
    Entity,
    &'a PlayerId,
    &'a mut Controls,
    &'a Surfaces,
    &'a mut Player,
    &'a mut Position,
    &'a mut Collider,
    &'a Inventory,
    &'a Vitals,
    Has<crate::creature::EnemyLift>,
    Option<&'a crate::creature::Thrown>,
);

// Motor input depends on the hands at the start of the step. A client
// can replay this decision without cloning inventory or firing a weapon.
#[derive(Clone, Copy)]
struct Hands {
    switching: bool,
    unarmed: bool,
    alicorn: bool,
    tele_key: telekinesis::TeleKey,
}

impl Hands {
    fn new(bag: &Inventory, stats: &Vitals, focus: &Focus) -> Self {
        let switching = bag.is_switching();
        let unarmed = !switching
            && bag.held().is_none()
            && bag.active_paint().is_none()
            && !stats.alicorn
            && !stats.forced_attack();
        Self {
            switching,
            unarmed,
            alicorn: stats.alicorn,
            tele_key: focus.tele_key,
        }
    }

    fn prepare(self, actor: &mut Player, room: &Room, input: &mut Controls) {
        actor.release_interrupted_hover(input);
        if room.base {
            input.suppress_camp_actions();
        }
        if self.unarmed && input.active(Action::Attack) && !self.tele_key.cancels_targeting(input) {
            input.unarmed_attack();
        }
    }

    fn strike_blocked(self, input: &Controls) -> bool {
        // In this form F belongs to the spell handler after weapon fire.
        self.switching || self.alicorn && input.active(Action::Punch)
    }
}

fn prepare_control(
    time: Res<Time<Fixed>>,
    mut shortcuts: MessageWriter<UseShortcut>,
    targets: strike::Contacts,
    (room, journey): (Res<Room>, Res<Journey>),
    (boards, quakes): (
        Query<Board, Without<Player>>,
        Query<&crate::creature::Quake>,
    ),
    (contacts, narrow_phase): (Collisions, Res<NarrowPhaseConfig>),
    mut players: Query<(
        &mut Player,
        &Inventory,
        &Vitals,
        &Focus,
        &mut Controls,
        &mut Surfaces,
        &mut ShortcutWait,
        Entity,
    )>,
) {
    let [x, y, z] = journey.scene.at;
    let sky_above = journey
        .land
        .region
        .skies
        .get(&journey.scene.at)
        .is_some_and(|sky| sky.outdoor)
        && !room.open_sky
        && (room.trial.is_some() || !journey.land.region.rooms.contains_key(&[x, y - 1, z]));
    let strong_quake = quakes.iter().any(|q| q.unseats(journey.scene.at));
    for (mut actor, inventory, vitals, focus, mut controls, mut surfaces, mut waiting, entity) in
        &mut players
    {
        let hands = Hands::new(inventory, vitals, focus);
        hands.prepare(&mut actor, &room, &mut controls);
        surfaces.shelves.clear();
        surfaces.cover = None;
        surfaces.contact_tolerance = narrow_phase.contact_tolerance;
        surfaces.sky_above = sky_above;
        surfaces.strong_quake = strong_quake;
        surfaces.cliff_below =
            actor.feet.y < 1. && actor.fetter.is_none() && journey.cliff_below(&room);
        let width = actor.size(&room).x;
        let current = actor.cover_prop();
        let seek = current.is_none() && controls.released(Action::Up);
        let probe = actor.feet + Vec2::Y * (10. / TILE);
        let mut priority = None;
        for (id, prop, center, rotation, fall, travel, suspended) in &boards {
            if suspended || Some(id) == focus.carried {
                continue;
            }
            let object = &room.objects[prop.0];
            let ride = object.supports_rider(travel.is_some());
            let cover = object.cover.filter(|_| seek || current == Some(id));
            if !ride && cover.is_none() {
                continue;
            }
            let size = Vec2::from(object.size);
            let pose = rotation.copied().unwrap_or_default();
            let bounds = object.body_bounds(pose);
            if ride {
                let dx = actor.feet.x - center.x;
                let half_height = object.body_top(pose, dx, width);
                // A raised outline and the load-bearing base share a single
                // rigid body. Offer the base only when it actually faces up.
                if object.overhang.is_some() && pose.cos > pose.sin.abs() {
                    let seat = shelf_top(size, Some(&pose), dx, width);
                    if seat + 1. / TILE < half_height {
                        surfaces.shelves.push(Shelf {
                            id,
                            top: center.0 + Vec2::Y * seat,
                            previous_top: None,
                            width: size.x * pose.cos.abs() + size.y * pose.sin.abs(),
                            mat: object.mat,
                        });
                    }
                }
                if half_height.is_finite() {
                    surfaces.shelves.push(Shelf {
                        id,
                        top: center.0 + vec2(bounds.center().x, half_height),
                        previous_top: travel.map(|path| path.previous_y + half_height),
                        width: bounds.width(),
                        mat: object.mat,
                    });
                }
            }
            if let Some(kind) = cover {
                // The first authored object wins ties irrespective of ECS iteration order.
                let order = (kind, std::cmp::Reverse(prop.0));
                if priority.is_none_or(|best| order > best)
                    && (pose.inverse() * (center.0 - probe))
                        .abs()
                        .cmplt(size * 0.5)
                        .all()
                    && fall.is_none_or(|state| state.supported(id, &contacts))
                {
                    priority = Some(order);
                    surfaces.cover = Some(CoverProp {
                        kind,
                        entity: id,
                        center: center.0,
                        width: bounds.width(),
                    });
                }
            }
        }
        let busy = hands.switching || actor.strike.is_some();
        actor.exertion.fetter_radius = vitals.fetter_radius();
        actor.exertion.disoriented = vitals.disoriented();
        actor.begin_step(
            &room,
            &controls,
            time.delta_secs(),
            &surfaces,
            hands.strike_blocked(&controls),
        );
        if !busy && actor.strike.is_some() {
            strike::aim_front(&mut actor, &room, &targets);
            controls.consume_after_step(Action::Defend);
        }
        // A new strike wins over simultaneous number keys. Held keys can
        // wait for recovery, while released taps are discarded.
        let ready = !busy
            && actor.strike.is_none()
            && !vitals.forced_attack()
            && !actor.cover_blocks_actions(&controls);
        waiting.dispatch(entity, &mut controls, &mut shortcuts, ready);
    }
}

fn drive(
    (room, time): (Res<Room>, Res<Time<Fixed>>),
    (journey, story): (Res<Journey>, Res<StoryState>),
    (catalog, data): (Res<Catalog>, Res<crate::pip_data::PipData>),
    mut events: MessageWriter<MotionEvent>,
    mut kicks: MessageWriter<strike::Kick>,
    mut players: Query<DrivenPlayer>,
) {
    for (
        entity,
        &owner,
        mut controls,
        surfaces,
        mut actor,
        mut position,
        mut shape,
        inventory,
        vitals,
        lifted,
        thrown,
    ) in &mut players
    {
        if vitals.downed.is_some() {
            continue;
        }
        actor.crystal = vitals.spells.crystal > 0.;
        actor.exertion = vitals.exertion(journey.in_combat(owner));
        actor.exertion.lifted = lifted;
        actor.exertion.thrown = thrown.is_some_and(|flight| flight.active_in(journey.scene.at));
        // controlOff also bypasses involuntary movement. Empty key input
        // alone would let a burning character run through a cutscene.
        actor.exertion.panic &= vitals.health > 0.
            && !story
                .for_actor(owner)
                .is_some_and(StoryState::input_blocked);
        if let Some(id) = inventory.held() {
            let def = catalog.get(id);
            let item = data.entry(def);
            let mass = item.weapon_mass_for(def.variant);
            if mass >= 0.1 {
                actor.exertion.weapon_speed = 1. - mass * vitals.bonuses.value("bigGunsSlow", 1.);
            }
        }
        let transformed = actor.rat_form();
        actor.exertion.can_fly &= !room.levit_off && !transformed;
        let magic = !transformed && !room.levit_off;
        actor.air_jump = if magic && vitals.can_air_jump() {
            vitals.bonuses.value("djumpdy", 6.)
        } else {
            0.
        };
        actor.can_hover = magic && vitals.can_levitate(lifted);
        let height = actor.height(&room);
        move_step(
            &mut actor,
            &room,
            &mut controls,
            time.delta_secs(),
            surfaces,
            |e| match e {
                MotionEvent::Strike(strike) => {
                    kicks.write(strike::Kick(entity, strike));
                }
                MotionEvent::Step { .. } | MotionEvent::Land { .. } if transformed => {}
                _ => {
                    events.write(e);
                }
            },
        );
        let new_height = actor.height(&room);
        if height != new_height {
            *shape = Collider::rectangle(actor.size(&room).x, new_height);
        }
        position.0 = actor.feet + Vec2::Y * new_height * 0.5;
    }
}

// Prediction repeats only the motor. It cannot spend ammo, create a hit
// or play an effect a second time.
fn move_step(
    actor: &mut Player,
    room: &Room,
    controls: &mut Controls,
    dt: f32,
    surfaces: &Surfaces,
    emit: impl FnMut(MotionEvent),
) {
    let release_jump = actor.move_body(room, controls, dt, surfaces, emit);
    actor.route_cover_input(controls);
    if release_jump {
        controls.consume(&[Action::Jump]);
    }
    if actor.jump_thrust() {
        controls.consume_after_step(Action::Defend);
    }
}

// UnitPlayer.control consumes both buttons when an attack cancels targeting.
// A selector has already claimed its own events in ApplyControls.
fn cancel_targeting(mut players: Query<(&mut Controls, &Focus)>) {
    for (mut input, focus) in &mut players {
        if focus.tele_key.cancels_targeting(&input) {
            input.consume_attack();
            input.consume(&[Action::Telekinesis]);
            input.consume_after_step(Action::Defend);
        }
    }
}

pub(crate) const REACH: f32 = 200. / TILE;
const SPEED_UNIT: f32 = REFERENCE_HZ / TILE;

fn audible(out: &mut MessageWriter<Cue>, key: &str, volume: f32) {
    if !key.is_empty() {
        out.write(Cue(key.into(), volume));
    }
}

/// Both attack systems read the cursor and emit positional audio. No
/// access to the loot RNG, world triggers or creature alarms is needed.
#[derive(bevy::ecs::system::SystemParam)]
struct AttackInput<'w> {
    origins: Res<'w, CastOrigins>,
    data: Res<'w, crate::pip_data::PipData>,
    time: Res<'w, Time<Fixed>>,
    spatial: MessageWriter<'w, SpatialCue>,
}

impl Pointer {
    fn weapon_cursor(
        &self,
        input: &Controls,
        press: Option<crate::input::Edge>,
        target: Option<Vec2>,
        fallback: Vec2,
    ) -> Vec2 {
        target
            .or_else(|| input.compulsion.map(|attack| attack.aim))
            .or_else(|| press.and_then(|e| e.cursor))
            .or(self.0)
            .unwrap_or(fallback)
    }
}
