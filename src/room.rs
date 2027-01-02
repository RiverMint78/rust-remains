//! Native room data. Coordinates are in tiles, with the floor at y = 0.
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU16;

pub mod expedition;
pub mod mine;
mod model;
pub use model::*;
pub mod picking;
pub mod population;
mod water;
pub use water::WaterFlow;

pub const REFERENCE_HZ: f32 = 30.0;

/// Location.allon/alloff change the ambient light and the frame of each
/// switchable decoration together. Ordinary palettes only change the tint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum GridPower {
    On,
    Off,
}

impl GridPower {
    pub(crate) fn color(self) -> &'static str {
        match self {
            Self::On => "yellow",
            Self::Off => "black",
        }
    }

    pub(crate) fn tag(self) -> &'static str {
        match self {
            Self::On => "power-on",
            Self::Off => "power-off",
        }
    }

    pub(crate) fn from_tag(tag: &str) -> Option<Self> {
        [Self::On, Self::Off]
            .into_iter()
            .find(|power| power.tag() == tag)
    }
}

pub(crate) fn tint_rgb(name: &str) -> [f32; 3] {
    model::tint(name).map(|n| n as f32)
}

/// Land coordinates in authored order, including the indoor layer.
pub type RoomKey = [i32; 3];

/// Appear.save uses one-based indices and 24-bit sRGB swatches in editor order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Appearance {
    /// Coat, mane, secondary streak, iris and magic.
    pub colors: [u32; 5],
    pub streak: bool,
    pub hair: u8,
    pub eyes: u8,
}

impl Appearance {
    pub const HAIR_STYLES: u8 = 5;
    pub const EYE_STYLES: u8 = 6;

    /// Appear.colorToTransform keeps a little detail even at pure black.
    #[cfg(feature = "client")]
    pub(crate) fn multipliers(rgb: u32) -> [f32; 3] {
        let [_, r, g, b] = rgb.to_be_bytes();
        [r, g, b].map(|v| f32::from(v) / 290. + 35. / 255.)
    }

    pub fn valid(&self) -> bool {
        self.colors.iter().all(|&color| color <= 0xff_ffff)
            && (1..=Self::HAIR_STYLES).contains(&self.hair)
            && (1..=Self::EYE_STYLES).contains(&self.eyes)
    }
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            colors: [0xa3a3a3, 0x854609, 0xffffff, 0x16f343, 0x00ff00],
            streak: false,
            hair: 1,
            eyes: 1,
        }
    }
}

impl Tile {
    pub fn door_index(&self) -> Option<usize> {
        self.door.map(|owner| usize::from(owner.get()) - 1)
    }
}

impl Kind {
    /// Residents have a dialogue position, not a combat body. Only authored
    /// story actions can move them or replace a captive with an empty cage.
    pub fn resident(self) -> bool {
        matches!(self, Self::Npc | Self::Captive)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Captive {
    pub variant: u8,
    pub cage: u8,
    pub quest_id: String,
}

#[cfg(feature = "physics")]
impl DeviceKind {
    pub(crate) fn is_trigger(self) -> bool {
        matches!(
            self,
            Self::Noise | Self::Link | Self::Beam | Self::ControlBeam | Self::Plate
        )
    }
}

/// A switch can be struck without having health, collision or a targeting roll.
#[cfg_attr(feature = "physics", derive(bevy::prelude::Component))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct ImpactSwitch {
    pub damage_type: Option<u8>,
}

impl TurretSweep {
    pub(crate) fn reflected(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            _ => self,
        }
    }
}

/// Authored selection frames. The last one is reserved for scripted rooms.
pub const TURRET_PROFILES: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 10];

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct TurretMount {
    /// Authored frame number. Omitted profiles roll by location difficulty.
    pub variant: Option<u8>,
    /// UnitTurret.hidden controls detection only while retracted.
    pub concealment: u8,
    /// Wall mounts without @vis patrol the full circle.
    pub sweep: Option<TurretSweep>,
    /// Visit outcomes live in the save's interaction flags, not in the map pack.
    #[serde(skip)]
    pub loose: bool,
    #[serde(skip)]
    pub powered_down: bool,
    /// Loose barrel relative to the housing. The checkpoint keeps only its angle.
    #[serde(skip)]
    pub barrel_angle: f32,
    #[serde(skip)]
    pub barrel_spin: f32,
}

/// Wave occupants are generated for the current attempt. Their ownership
/// matters for allegiance and cleanup, but is never serialized.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WaveOrigin {
    Trial,
    Conjured {
        source: usize,
        faction: i32,
        power: f32,
    },
}

/// Nest lifetime, independent of the currently occupied offspring slots.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brood {
    pub(crate) spawned: u8,
    pub(crate) thresholds: u8,
    #[serde(skip)]
    pub(crate) wait: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActorSpec {
    /// Identity within a running room. Replacing a dead occupant starts a new life.
    #[serde(skip)]
    pub generation: u32,
    #[serde(skip)]
    pub brood: Brood,
    /// Lifetime number of Vortices available to this placement.
    pub deployments: u8,
    /// Combat allegiance supplied by a garrison or a deploying unit.
    #[cfg(feature = "physics")]
    #[serde(skip)]
    pub deployed_by: Option<crate::creature::Group>,
    /// Compiled index, independent of a named actor's display label and rig.
    pub guide: Option<usize>,
    /// Only actors assigned to a group can activate its area sensors.
    pub area_group: Option<AreaGroup>,
    pub mount: Option<TurretMount>,
    pub player_guard: bool,
    /// UnitZebra placements marked red do not fade out when idle.
    pub always_visible: bool,
    /// Unit.noAgro suppresses detection and pet targeting independently of the AI pose.
    pub no_agro: bool,
    pub start_dead: bool,
    /// Zero-based position in the room's coordinated firing order.
    pub command_slot: Option<u8>,
    pub facing: i8,
    pub flying: bool,
    pub hero: u8,
    /// Only species with Unit.param.hero can enter the random elite draw.
    pub elite_names: Option<std::ops::Range<u16>>,
    /// A scripted wave arrival is transient, with no corpse or resurrection.
    #[serde(skip)]
    pub wave: Option<WaveOrigin>,
    /// Signed distance from normal difficulty. Reapplied to fresh placements
    /// and all reinforcement prototypes, without modifying floor loot rolls.
    #[serde(skip)]
    pub campaign: i8,
    /// Unscaled placement value, including map-specific multipliers.
    #[serde(skip)]
    pub base_hp: Option<f32>,
    pub no_drop: bool,
    pub unres: bool,
    pub difficulty: f32,
    pub captive: Option<Captive>,
    /// Uninjured placement HP, retained when a wound survives a save or
    /// a boss keeps its damage between visits. Derived on load.
    #[serde(skip)]
    pub spawn_hp: Option<f32>,
    /// Extra observation assigned to the individual before inheriting species stats.
    pub observ: f32,
    pub ai: String,
    pub alarm: String,
    pub dialogue: String,
    /// Location.createUnit skips this placement if its story flag is set.
    pub exclude_trigger: Option<Box<str>>,
    pub gear: Vec<GearChoice>,
    pub variants: Vec<String>,
    pub equipped: Option<LootSpec>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct PathMotion {
    pub delta: [f32; 2],
    pub travel: f32,
    pub wait: f32,
    pub shuttle: bool,
}

/// Area effects are independent: a portal can be hidden, and a particle
/// emitter needs neither a visible column nor a gravity change.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AreaSpec {
    /// Unqualified areas react to the player alone.
    pub unit_group: Option<AreaGroup>,
    pub gravity: Option<f32>,
    pub portal: Option<[f32; 2]>,
    pub no_rad: bool,
    pub visual: Option<AreaVisual>,
    pub emitter: Option<AreaEmitter>,
    pub on_exit: Vec<Effect>,
    pub density: f32,
}

/// Absent slots keep stable indices for scripts and the transfer journal.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum BodyPlacement {
    #[default]
    Original,
    Moved {
        origin: [f32; 2],
    },
    /// A transfer retired this slot, or an older save recorded a permanent loss.
    Fallen,
    /// Furniture returns on load. Discarded hazards can become permanent losses.
    Pit,
}

/// Solid parts above the authored seat or shelf. The original box still
/// sets the pivot, displacement, and interaction height. Points are Y-up
/// in tiles about that pivot, grouped by contiguous parts of the outline.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Overhang {
    pub parts: Vec<Box<[[f32; 2]]>>,
    pub area: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Object {
    pub actor: Option<ActorSpec>,
    pub path: Option<PathMotion>,
    pub code: String,
    pub id: String,
    pub kind: Kind,
    /// Placement / dormant position. Active props move through ECS Position.
    pub center: [f32; 2],
    /// Last body orientation in this visit. Authored rooms start upright.
    #[serde(skip)]
    pub angle: f32,
    /// Draw and pick rank after an overlapping release. Zero is the first
    /// raised body. Unraised props keep their authored order.
    #[serde(skip)]
    pub raised_rank: Option<usize>,
    #[serde(skip)]
    pub placement: BodyPlacement,
    pub size: [f32; 2],
    pub overhang: Option<Box<Overhang>>,
    pub shadow_offset: f32,
    /// Display layer for boxes and trap devices after placement overrides.
    pub box_layer: u8,
    /// Box.prior before the area tie-break. Zero identifies a non-box.
    pub box_priority: u8,
    pub light: bool,
    pub opacity: f32,
    /// A grate (phis=2) stops bodies but not attacks or sight lines.
    pub permeable: bool,
    pub mat: u8,
    pub opened: bool,
    /// NPCs can swing a door without changing Interact.saveOpen.
    #[serde(skip)]
    pub pushed_open: bool,
    pub buoyancy: f32,
    pub mass: f32,
    pub link: Option<Box<SwitchLink>>,
    pub uid: String,
    /// This placement keeps its interactions even in a friendly base.
    pub no_base: bool,
    pub body: bool,
    pub cover: Option<CoverKind>,
    pub interactive: bool,
    pub enabled: bool,
    pub sign: bool,
    pub down: bool,
    pub script: String,
    /// Interact.scrTouch consumes the first interaction before work starts.
    pub script_on_touch: bool,
    /// Box.explcrack accepts a direct attachment while selected.
    pub sticky_target: bool,
    pub triggered: bool,
    pub condition: String,
    pub teleporter: bool,
    pub main: bool,
    pub revealed: bool,
    pub rearmed: bool,
    pub hazard: Option<Hazard>,
    pub device: Option<Box<Device>>,
    pub reinforcement: Option<Box<Reinforcement>>,
    pub terrain: Option<TerrainEffect>,
    pub radiation: f32,
    pub radiation_radius: f32,
    /// Obj.radtip, zero for ionizing sources and 1..=3 for airborne toxins.
    pub radiation_kind: u8,
    pub impact: Option<ImpactSwitch>,
    /// Spawn or dormant value for damageable entities. Active HP belongs to
    /// play::Health. A door uses this as the starting value of each cell.
    pub hp: f32,
    pub threshold: f32,
    pub xp: u32,
    /// Late arrivals award their species XP but are outside the room's
    /// original stealth and resupply budgets. Rebuilt from the spawn record.
    #[serde(skip)]
    pub summoned: bool,
    pub montdam: u32,
    pub die_sound: String,
    pub broken: bool,
    pub lock: Lock,
    pub trap: Option<Trap>,
    pub hack: u8,
    pub all_action: String,
    pub consumes: String,
    pub lock_key: String,
    pub unlock_activates: bool,
    pub group: String,
    pub area: Option<Box<AreaSpec>>,
    pub auto_close: f32,
    pub actions: Vec<Effect>,
    pub on_die: Vec<Effect>,
    pub message: String,
    pub label: String,
    pub open_sound: String,
    pub close_sound: String,
    pub fall_sound: String,
    pub action_time: f32,
    /// Independent of container contents. Rolled once when the land is created.
    pub surface_pickup: Option<Box<LootSpec>>,
    /// Authored or seeded UnitPhoenix perch. The bird is a separate entity.
    pub phoenix: bool,
    pub contents: Vec<LootSpec>,
    pub pool: Option<ContainerPool>,
    /// Trial reward containers cannot be broken, even before the goal is met.
    pub prize: bool,
}

impl Object {
    pub fn restores_power(&self) -> bool {
        self.kind == Kind::Button && self.all_action == "restore_power"
    }

    pub fn in_wave(&self) -> bool {
        self.actor
            .as_ref()
            .is_some_and(|actor| actor.wave.is_some())
    }

    pub fn alarm_panel(&self) -> bool {
        self.all_action == "alarm"
    }

    pub fn is_turret(&self) -> bool {
        self.actor.as_ref().is_some_and(|a| a.mount.is_some())
    }

    /// UnitNPC inherits the location's weapon skill and critical chance.
    /// Story actors do not participate in resident health or wound saves.
    pub(crate) fn gains_levels(&self) -> bool {
        self.kind == Kind::Npc || self.scales_health()
    }

    pub(crate) fn scales_health(&self) -> bool {
        matches!(self.kind, Kind::Creature | Kind::Mine | Kind::Snare) || self.is_turret()
    }

    pub fn defeat_xp(&self) -> u32 {
        if self.actor.as_ref().is_some_and(|a| a.hero != 0) {
            self.xp.saturating_mul(5)
        } else {
            self.xp
        }
    }

    pub fn resident_xp(&self) -> u32 {
        if !self.summoned && (self.kind == Kind::Creature || self.is_turret()) {
            self.defeat_xp()
        } else {
            0
        }
    }

    #[cfg(feature = "physics")]
    pub(crate) fn barriers(&self) -> &[usize] {
        match self.link.as_deref() {
            Some(SwitchLink::Barrier(doors)) => doors,
            _ => &[],
        }
    }

    #[cfg(feature = "physics")]
    pub(crate) fn holds_barrier(&self, health: f32) -> bool {
        health > 0. && health >= self.full_health() * 0.7 && !self.barriers().is_empty()
    }

    pub fn starts_dead(&self) -> bool {
        self.actor.as_ref().is_some_and(|a| a.start_dead)
    }

    pub fn combat_target(&self) -> bool {
        !self.kind.resident()
            && !self.absent_body()
            && self.enabled
            && !self.broken
            && (matches!(self.kind, Kind::Creature | Kind::Training)
                || self.is_turret()
                || self.mechanical_trap())
    }

    /// UnitDamager is the weapon at the end of the wire. Its pressure
    /// plate, beam or tripwire is an independently destructible trigger.
    #[cfg(feature = "physics")]
    pub(crate) fn is_trap_weapon(&self) -> bool {
        self.device
            .as_ref()
            .is_some_and(|d| matches!(d.kind, DeviceKind::Pulse | DeviceKind::Burst))
    }

    pub(crate) fn mechanical_trap(&self) -> bool {
        matches!(self.kind, Kind::Snare | Kind::Mine) || self.device.is_some()
    }

    /// These Avian props use Unit's allegiance and knockback multiplier.
    /// UnitTrap has no initial faction. Rearming switches it to the player.
    #[cfg(feature = "physics")]
    pub(crate) fn movable_unit(&self) -> Option<(i32, f32)> {
        if !self.body {
            return None;
        }
        match self.kind {
            Kind::Mine => Some((self.mine_faction(), 1.)),
            Kind::Snare => Some((if self.rearmed { 100 } else { 0 }, 0.1)),
            Kind::Training => Some((1, 1.)),
            _ => None,
        }
    }

    /// Authored mines belong to raiders unless deployed in a robot room.
    /// Player charges are separate Toss entities and keep the owner's side.
    pub fn mine_faction(&self) -> i32 {
        debug_assert_eq!(self.kind, Kind::Mine);
        if self.hazard.as_ref().is_some_and(|hazard| hazard.robot_mine) {
            4
        } else {
            2
        }
    }

    pub(crate) fn absent_body(&self) -> bool {
        matches!(self.placement, BodyPlacement::Fallen | BodyPlacement::Pit)
    }

    #[cfg(feature = "physics")]
    pub(crate) fn fall_in_pit(&mut self) {
        self.placement = BodyPlacement::Pit;
        self.raised_rank = None;
    }

    /// The same rule governs activation and the completeness of a live save.
    #[cfg(feature = "physics")]
    pub(crate) fn spawns_entity(&self) -> bool {
        if self.absent_body() {
            return false;
        }
        match self.kind {
            Kind::Spawn | Kind::EnemySpawn | Kind::Area => false,
            // A disabled encounter has no body or sprite until its group
            // receives Unit.command("activate"). It is still alive on disk.
            Kind::Creature => self.enabled && self.hp > 0.,
            Kind::Snare => self.hp > 0.,
            _ if self.is_turret() => self.hp > 0.,
            _ => true,
        }
    }

    #[cfg(feature = "physics")]
    pub(crate) fn has_health(&self) -> bool {
        matches!(
            self.kind,
            Kind::Creature | Kind::Snare | Kind::Container | Kind::Training
        ) || self.is_turret()
            || self.device.is_some()
            || (self.kind == Kind::Mine && !self.broken)
    }

    /// A placement can give ordinary furniture a container interaction.
    /// Once searched, the open state outlives the contents.
    #[cfg(feature = "physics")]
    pub(crate) fn is_loot_container(&self) -> bool {
        self.kind == Kind::Container
            || self.kind == Kind::Movable && (self.opened || self.has_loot())
    }

    /// A single opening consumes both explicit contents and the random roll.
    #[cfg(feature = "physics")]
    pub(crate) fn take_loot(&mut self) -> (Vec<LootSpec>, Option<ContainerPool>) {
        // Interact.setAct("loot") also spends information terminals. A
        // reusable controller has no contents to spend.
        if self.kind == Kind::Terminal && self.has_loot() {
            self.opened = true;
            self.interactive = false;
        }
        (std::mem::take(&mut self.contents), self.pool.take())
    }

    pub(crate) fn has_loot(&self) -> bool {
        self.pool.is_some() || !self.contents.is_empty()
    }
}

#[cfg(feature = "physics")]
impl Object {
    pub(crate) fn breakaway_turret(&self) -> bool {
        self.is_turret() && matches!(self.id.as_str(), "turret0" | "turret2" | "turret4")
    }

    pub(crate) fn anchored_turret(&self) -> bool {
        self.breakaway_turret()
            && !self.turret_loose()
            && self.id != "turret2"
            && self.path.is_none()
            && self.enabled
            && !self.broken
    }

    pub(crate) fn tearable_mount(&self) -> bool {
        self.breakaway_turret()
            && !self.turret_loose()
            && !self.reprogrammed()
            && !self.turret_sleeping()
    }

    pub(crate) fn turret_loose(&self) -> bool {
        self.actor
            .as_ref()
            .and_then(|a| a.mount)
            .is_some_and(|m| m.loose)
    }

    /// UnitTurret.otryv cuts the supply only on ceiling and wall mounts.
    /// Land and armored turrets can keep firing after they are moved.
    pub(crate) fn severed(&self) -> bool {
        self.turret_loose() && self.breakaway_turret()
    }

    pub(crate) fn barrel_angle(&self) -> f32 {
        self.actor.as_ref().unwrap().mount.unwrap().barrel_angle
    }

    pub(crate) fn set_barrel_angle(&mut self, angle: f32) {
        self.actor
            .as_mut()
            .unwrap()
            .mount
            .as_mut()
            .unwrap()
            .barrel_angle = angle;
    }

    pub(crate) fn detach_turret(&mut self) {
        if self.id == "turret5" {
            return;
        }
        if let Some(mount) = self.actor.as_mut().and_then(|a| a.mount.as_mut()) {
            if !mount.loose {
                // Imported placements can lack a live pose.
                mount.barrel_angle = -std::f32::consts::FRAC_PI_2;
            }
            mount.loose = true;
            self.path = None;
        }
        if self.severed() {
            self.body = true;
            self.power_down_turret();
        }
    }

    pub(crate) fn reprogrammed(&self) -> bool {
        self.actor
            .as_ref()
            .is_some_and(|a| a.mount.is_some() && a.ai == "ally")
    }

    pub(crate) fn turret_faction(&self) -> Option<i32> {
        debug_assert!(self.is_turret());
        // Salvage keeps the capture record for XP, but has no combat owner.
        (!self.severed()).then(|| if self.reprogrammed() { 100 } else { 4 })
    }

    pub(crate) fn turret_xp_claimed(&self) -> bool {
        self.reprogrammed() || self.severed()
    }

    pub(crate) fn turret_sleeping(&self) -> bool {
        self.actor
            .as_ref()
            .and_then(|a| a.mount)
            .is_some_and(|mount| mount.powered_down)
    }

    pub(crate) fn power_down_turret(&mut self) {
        if let Some(mount) = self.actor.as_mut().and_then(|a| a.mount.as_mut()) {
            mount.powered_down = true;
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ContainerPool {
    Case,
    Ammo,
    Trash,
    Food,
    Fridge,
    Cup,
    Table,
    Chest,
    Instr,
    Expl,
    Instr2,
    Med,
    Info,
    Safe,
    Wbattle,
    Med2,
    Filecab,
    Book,
    Bibl,
    Wbig,
    Bloat,
    RandomSafe,
    PrizeSafe,
    Cryo,
    Robocell,
    Bigexpl,
    Specalc,
    Specweap,
    Speclp,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GearChoice {
    pub chance: f32,
    pub difficulty: f32,
    pub item: LootSpec,
    pub elite: Option<EliteGear>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct EliteGear {
    pub chance: f32,
    /// The unique model can have its own floor outline.
    pub size: [f32; 2],
}

impl EliteGear {
    pub(crate) fn equip(self, item: &LootSpec) -> LootSpec {
        LootSpec {
            variant: 1,
            size: self.size,
            ..item.clone()
        }
    }
}

#[cfg(feature = "physics")]
impl FailedAttempts {
    pub(crate) fn record(&mut self) {
        self.0 = self.0.saturating_add(1);
    }

    // Only the roll sees the assistance. A 1% lock may need 990 misses.
    pub(crate) fn chance(self, base: f32) -> f32 {
        (base * (1. + f32::from(self.0) / 10.)).clamp(0., 1.)
    }
}

#[cfg(all(test, feature = "physics"))]
#[test]
fn retry_chance_grows_linearly_from_the_unmodified_probability() {
    let mut failed = FailedAttempts::default();
    for expected in [0.30, 0.33, 0.36] {
        assert!((failed.chance(0.30) - expected).abs() < 1e-6);
        failed.record();
    }
    assert_eq!(failed.chance(0.95), 1.);
    for _ in 3..990 {
        failed.record();
    }
    assert_eq!(failed.chance(0.01), 1.);
    assert_eq!(failed.chance(0.), 0.);
}

impl Lock {
    /// Interact.allDif is computed once, before any changes to the lock.
    pub(crate) fn challenge(&self) -> u32 {
        match self.kind {
            _ if self.initial >= 100 => 0,
            1 | 2 => u32::from(self.initial) + 2 * u32::from(self.mastery),
            _ => 3 * u32::from(self.initial),
        }
    }
}

impl Trap {
    pub const MAX_LEVEL: u8 = 7;

    pub fn active(&self) -> bool {
        self.level > 0
    }

    pub fn generate(&mut self, rng: &mut fastrand::Rng) {
        let mut level = self.base;
        if !self.fixed && level > 0 {
            // Interact rolls the chance and the strength separately. A
            // successful chance roll can still leave the object unguarded.
            let mech = self.difficulty / 4.;
            let base = f32::from(level);
            level = match self.chance {
                Some(chance) if rng.f32() >= chance => 0,
                Some(_) => (rng.f32() * (base + rng.f32() * mech + 1.)) as u8,
                None => (base + rng.f32() * mech) as u8,
            };
            if level >= 2 && rng.f32() < 0.25 {
                level -= 1;
            }
        }
        self.initial = level.min(Self::MAX_LEVEL);
        self.level = self.initial;
        self.alarm = self.active() && rng.f32() < self.alarm_chance;
        self.roll_damage(rng);
    }

    pub(crate) fn roll_damage(&mut self, rng: &mut fastrand::Rng) {
        self.damage = if self.active() && !self.alarm {
            let range = self.damage_range();
            range.start() + rng.f32() * (range.end() - range.start())
        } else {
            0.
        };
    }

    pub fn damage_range(&self) -> std::ops::RangeInclusive<f32> {
        let base = if self.alarm {
            0.
        } else {
            f32::from(self.initial) * 50. * (1. + self.difficulty * 0.1)
        };
        (base * 0.8)..=(base * 1.2)
    }
}

/// Interact.command controls the track clock separately from the door state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Motion {
    Start,
    Toggle,
    Stop,
    Return,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Effect {
    Platform(String, Motion),
    ReturnGroup(String),
    Open(String),
    Check(String),
    DisableTurret(String),
    Fraction(String, i32),
    Break(String),
    Message { id: String, down: bool },
    Dialog(String),
    Quest(String),
    Count(String),
    Raise(String),
    GoToLand(String, Option<RoomKey>),
    Passed,
    Enable(String, bool),
    Sign(String, bool),
    Equip(String),
    Unlock(String),
    Damage(String, f32),
    Alarm,
    Script(String),
    ToggleArea(String),
    Shoot(String),
    Stage(String, u8),
    ActivateTrial,
    ActivateCells,
    BeginWave,
}

/// Grafon applies colorfon to the distant sky independently of terrain.
#[derive(Clone, Serialize, Deserialize)]
pub struct SkyLayer {
    pub image: String,
    pub outdoor: bool,
    pub tint: [f32; 3],
}

impl SkyLayer {
    pub fn new(image: String, filter: &str, outdoor: bool) -> Option<Self> {
        (!image.is_empty()).then(|| Self {
            image,
            outdoor,
            tint: tint_rgb(filter),
        })
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct Region {
    pub start: RoomKey,
    pub rooms: BTreeMap<RoomKey, Room>,
    pub colors: BTreeMap<RoomKey, String>,
    pub music: BTreeMap<RoomKey, String>,
    pub skies: BTreeMap<RoomKey, SkyLayer>,
    /// Location.bezdna allows descent even during combat or arrival cooldown.
    pub shafts: BTreeSet<RoomKey>,
    pub exit: Option<RoomKey>,
    /// One origin per interior. A lobby can contain several different doors.
    pub trial_origins: BTreeMap<RoomKey, RoomKey>,
    /// An autolevel land freezes its difficulty when it is created.
    pub scaled_level: Option<u32>,
    /// Seed and floor of a freshly generated region, transferred into Journey on entry.
    #[serde(skip)]
    pub(crate) run: Option<expedition::Run>,
    #[serde(skip)]
    pub(crate) difficulty_per_row: f32,
    pub on_take: BTreeMap<String, Vec<Effect>>,
    pub encounters: BTreeMap<String, Object>,
}

impl Region {
    pub fn trial_destination(&self, from: RoomKey, id: &str) -> Option<RoomKey> {
        self.trial_origins.iter().find_map(|(&at, &origin)| {
            (origin == from && self.rooms.get(&at)?.trial.as_ref()?.id == id).then_some(at)
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LootSpec {
    pub origin: LootOrigin,
    pub kind: crate::catalog::Kind,
    pub id: String,
    pub variant: u8,
    pub quantity: Quantity,
    pub fall_sound: String,
    pub size: [f32; 2],
}

/// Only a live floor item holds a claim. Taking it into inventory
/// consumes the claim, so a later manual discard cannot recreate it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub enum LootOrigin {
    #[default]
    Ordinary,
    /// A successful roll counts against this pool until picked up.
    Limited(String),
    /// The authored source code, shared by all of its Flash @imp slots.
    Important(String),
    /// A one-off merchant delivery in a transient trial.
    TrialDelivery,
}

/// The exported image retains the source name, including the optional variant.
pub fn loot_art_name(id: &str, variant: u8) -> String {
    if variant == 0 {
        id.to_owned()
    } else {
        format!("{id}^{variant}")
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum Quantity {
    /// Stack size for items, condition tier for weapons and armor.
    Fixed(u32),
    /// Equipment generated without an explicit condition tier.
    Pristine,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct BodySpec {
    pub width: f32,
    pub height: f32,
    pub speed: f32,
    pub acceleration: f32,
    /// Terminal speed in tiles per second before local gravity scaling.
    pub terminal_speed: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Sight {
    pub map_off: bool,
    pub clear: bool,
    pub fade: bool,
    pub range: f32,
    pub water: f32,
    /// Only changes affecting light propagation invalidate stationary vision.
    #[serde(skip)]
    pub revision: u32,
}

impl Default for Sight {
    fn default() -> Self {
        Self {
            map_off: false,
            clear: false,
            fade: false,
            range: 1.,
            water: 0.,
            revision: 0,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
pub struct Radiation {
    pub air: f32,
    pub water: f32,
    /// Location.wdam / wtipdam. Contact hurts independently of radiation.
    pub contact: Option<(u8, f32)>,
}

#[derive(Resource, Debug, Clone, Serialize, Deserialize)]
pub struct Room {
    #[serde(skip)]
    pub last_spawn: u32,
    pub trial: Option<Box<expedition::Trial>>,
    pub open_sky: bool,
    pub tremor: u8,
    /// A land-wide sound and camera effect until this trigger is set.
    pub artillery: Option<String>,
    pub train: bool,
    pub base: bool,
    pub levit_off: bool,
    pub port_off: bool,
    pub des_off: bool,
    pub pet_off: bool,
    pub sight: Sight,
    pub radiation: Radiation,
    pub region: String,
    /// A test gallery can host interiors from several loot tables.
    #[serde(skip)]
    pub source_region: Option<String>,
    pub name: String,
    /// Multiple independent instances may share a single set of source layers.
    pub template: Option<String>,
    pub mirrored: bool,
    pub apertures: Vec<[i32; 2]>,
    /// Derived from breached cells. Unchanged rooms need no simulation state.
    #[serde(skip)]
    pub flow: Option<Box<WaterFlow>>,
    pub columns: i32,
    pub rows: i32,
    pub player: BodySpec,
    pub tiles: Vec<Tile>,
    pub objects: Vec<Object>,
    /// Indices into the room placements, with the strength of each circuit.
    pub power_sources: Vec<(usize, f32)>,
}

impl Object {
    /// Remove both layers, keeping the initial challenge for XP and loot.
    pub(crate) fn clear_security(&mut self) {
        self.lock.level = 0;
        if let Some(trap) = &mut self.trap {
            trap.level = 0;
        }
    }

    pub(crate) fn disarm_open_door(&mut self) {
        debug_assert_eq!(self.kind, Kind::Door);
        // A disabled field is physically open only because it has no
        // power. Its authored lock is still present when the power returns.
        if !self.broken && (self.enabled || self.lock.kind != 4) {
            self.clear_security();
            if self.unlock_activates {
                self.interactive = false;
            }
        }
    }

    /// Box.initDoor covers tile centers, independent of the artwork's
    /// overhang. A 50 px high hatch still seals a single 40 px grid row.
    pub(crate) fn door_bounds(&self) -> IRect {
        debug_assert_eq!(self.kind, Kind::Door);
        let center = Vec2::from(self.center);
        let half = Vec2::from(self.size) * 0.5;
        IRect::from_corners(
            (center - half).round().as_ivec2(),
            (center + half).round().as_ivec2(),
        )
    }
}

impl Room {
    pub(crate) const STOREROOM: &str = "rbl/room_-1_0";

    #[cfg(test)]
    pub(crate) fn test_grid(columns: i32, rows: i32) -> Self {
        Room {
            trial: None,
            template: None,
            mirrored: false,
            apertures: Vec::new(),
            power_sources: Vec::new(),
            flow: None,
            last_spawn: 0,
            open_sky: false,
            tremor: 0,
            artillery: None,
            train: false,
            base: false,
            levit_off: false,
            port_off: false,
            des_off: false,
            pet_off: false,
            sight: Default::default(),
            radiation: Default::default(),
            source_region: None,
            region: String::new(),
            name: String::new(),
            columns,
            rows,
            player: BodySpec {
                width: 1.25,
                height: 1.75,
                speed: 0.,
                acceleration: 0.,
                terminal_speed: 20. * REFERENCE_HZ / TILE,
            },
            tiles: vec![Tile::default(); (columns * rows) as usize],
            objects: vec![],
        }
    }

    pub fn camp_base(&self) -> bool {
        self.base && self.region == "rbl"
    }

    /// The storeroom shares practice costs, but keeps its own furniture
    /// and destructible interior when the player leaves.
    pub fn practice(&self) -> bool {
        self.train || self.name == Self::STOREROOM
    }

    pub fn player_only_exits(&self) -> bool {
        self.practice() || self.camp_base()
    }

    /// Lock only the solid boundary left after all map passages are cut.
    /// Zero HP is an indestructible cell. Doors and lifts own their state.
    pub fn protect_rim(&mut self) {
        for tile in self.rim_walls() {
            if tile.lift.is_none() && !tile.fake {
                tile.hp = 0.;
            }
        }
    }

    fn rim_walls(&mut self) -> impl Iterator<Item = &mut Tile> {
        let (width, height) = (self.columns as usize, self.rows as usize);
        self.tiles
            .chunks_exact_mut(width)
            .enumerate()
            .flat_map(move |(y, row)| {
                let edge = y == 0 || y + 1 == height;
                row.iter_mut().enumerate().filter_map(move |(x, t)| {
                    ((edge || x == 0 || x + 1 == width) && t.solid && t.door.is_none()).then_some(t)
                })
            })
    }

    /// Location.electroCheck uses the strongest closed panel. No separate
    /// power state needs to be saved or synchronized with the switch.
    pub fn electro_damage(&self) -> f32 {
        self.power_sources
            .iter()
            .filter_map(|&(i, value)| {
                let source = self.objects.get(i)?;
                (source.enabled && !source.broken && !source.opened).then_some(value)
            })
            .fold(0., f32::max)
    }

    // UnitZombie.setPos checks the two cells ten source pixels below the feet.
    // The room boundary and one-way platforms are not solid soil.
    pub(crate) fn supports_ambush(&self, feet: Vec2) -> bool {
        let y = (feet.y - 10. / TILE).floor() as i32;
        (0..self.rows).contains(&y)
            && [-10., 10.].into_iter().all(|dx| {
                let x = (feet.x + dx / TILE).floor() as i32;
                (0..self.columns).contains(&x) && self.tile(x, y).solid
            })
    }

    pub fn loot_region(&self) -> &str {
        self.source_region.as_deref().unwrap_or(&self.region)
    }

    pub fn artwork(&self) -> &str {
        self.template.as_deref().unwrap_or(&self.name)
    }

    #[cfg(feature = "client")]
    pub(crate) fn power(&self) -> Option<GridPower> {
        let (tag, _) = self.artwork().strip_prefix('@')?.split_once('/')?;
        GridPower::from_tag(tag)
    }

    #[cfg(feature = "physics")]
    pub(crate) fn set_power(&mut self, power: GridPower) {
        // Replace the regional palette or previous switch state in the virtual key.
        let art = self.artwork();
        let source = art
            .strip_prefix('@')
            .and_then(|key| key.split_once('/'))
            .map_or(art, |(_, source)| source);
        self.template = Some(format!("@{}/{source}", power.tag()));
    }

    pub fn gravity_at(&self, point: Vec2) -> f32 {
        let cell = point.floor().as_ivec2();
        self.tile(cell.x, cell.y)
            .lift
            .and_then(|id| self.objects.get(usize::from(id.get() - 1)))
            .filter(|area| area.enabled)
            .and_then(|obj| obj.area.as_ref()?.gravity)
            .unwrap_or(1.)
    }

    pub fn install_lift(&mut self, i: usize) {
        let area = &self.objects[i];
        let half = Vec2::from(area.size) * 0.5;
        let min = (Vec2::from(area.center) - half)
            .floor()
            .as_ivec2()
            .max(IVec2::ZERO);
        let max = (Vec2::from(area.center) + half)
            .floor()
            .as_ivec2()
            .min(ivec2(self.columns, self.rows));
        let owner = NonZeroU16::new(u16::try_from(i + 1).expect("room object limit"));
        for y in min.y..max.y {
            for x in min.x..max.x {
                self.tiles[(y * self.columns + x) as usize].lift = owner;
            }
        }
    }

    pub fn install_checkpoint(&mut self, i: usize) {
        let marker = &self.objects[i];
        let [x, y] = marker.center;
        let row = (y - marker.size[1] * 0.5 - 0.25).floor() as i32;
        if !(0..self.rows).contains(&row) {
            return;
        }
        for column in [x as i32 - 1, x as i32] {
            if (0..self.columns).contains(&column) {
                self.tiles[(row * self.columns + column) as usize].shelf = true;
            }
        }
    }

    pub(crate) fn contains_point(&self, point: Vec2) -> bool {
        (0.0..self.columns as f32).contains(&point.x) && (0.0..self.rows as f32).contains(&point.y)
    }

    pub(crate) fn blocks_ray(&self, tile: Tile) -> bool {
        tile.solid
            && !tile
                .door_index()
                .and_then(|i| self.objects.get(i))
                .is_some_and(|door| door.permeable)
    }

    // Only authored support counts. Blank backdrop between supports is not
    // a newly broken floor, and a single surviving contact still holds.
    /// The synthetic boundary stops motion but cannot support a mount or a roost.
    pub(crate) fn solid_support(&self, at: Vec2) -> bool {
        self.contains_point(at) && self.tile(at.x.floor() as i32, at.y.floor() as i32).solid
    }

    pub(crate) fn lost_support(&self, at: Vec2, width: f32) -> bool {
        let first = (at.x - width * 0.5).floor() as i32;
        let end = (at.x + width * 0.5).ceil() as i32;
        if !(0.0..self.rows as f32).contains(&at.y) {
            return false;
        }
        let mut broken = false;
        for x in first.max(0)..end.min(self.columns) {
            let tile = self.tile(x, at.y.floor() as i32);
            if tile.solid || tile.shelf {
                return false;
            }
            broken |= tile.broken;
        }
        broken
    }

    pub fn tile(&self, x: i32, y: i32) -> Tile {
        if x < 0 || y < 0 || x >= self.columns || y >= self.rows {
            return Tile {
                solid: true,
                ..default()
            };
        }
        self.tiles[(y * self.columns + x) as usize]
    }

    pub fn wet(&self, point: Vec2) -> bool {
        self.tile(point.x.floor() as i32, point.y.floor() as i32)
            .water
    }

    /// Door bounds are snapped to the tile centers they cover (Box.initDoor).
    /// The same tile mask feeds the motor and the physics geometry.
    pub fn set_door(&mut self, index: usize, open: bool) {
        let obj = &mut self.objects[index];
        obj.pushed_open = false;
        if open {
            obj.disarm_open_door();
        }
        self.swing_door(index, open);
    }

    /// Interact.setDoor only changes the physical door. An NPC passing
    /// through it does not disarm the trap or use up a one-use switch.
    #[cfg(feature = "physics")]
    pub(crate) fn push_door(&mut self, index: usize) {
        self.objects[index].pushed_open = true;
        self.swing_door(index, true);
    }

    fn swing_door(&mut self, index: usize, open: bool) {
        let obj = &mut self.objects[index];
        assert_eq!(obj.kind, Kind::Door);
        obj.opened = open || obj.broken;
        self.sight.revision = self.sight.revision.wrapping_add(1);
        let bounds = obj.door_bounds();
        let start = bounds.min.max(IVec2::ZERO);
        let end = bounds.max.min(ivec2(self.columns, self.rows));
        let owner = NonZeroU16::try_from(u16::try_from(index + 1).expect("room object limit"))
            .expect("one-based door index");
        for y in start.y..end.y {
            for x in start.x..end.x {
                let tile = &mut self.tiles[(y * self.columns + x) as usize];
                tile.solid = !obj.opened;
                tile.opacity = if obj.opened || obj.permeable {
                    0.
                } else {
                    obj.opacity
                };
                tile.mat = obj.mat;
                // Opening and closing preserve accumulated damage per cell.
                tile.hp = if tile.door == Some(owner) {
                    tile.hp.min(obj.hp)
                } else {
                    obj.hp
                };
                tile.door = Some(owner);
                tile.threshold = obj.threshold;
            }
        }
        #[cfg(feature = "physics")]
        if obj.broken {
            for y in start.y..end.y {
                for x in start.x..end.x {
                    self.breach((y * self.columns + x) as usize);
                }
            }
        }
    }

    pub fn spawn_point(&self) -> Option<Vec2> {
        self.objects
            .iter()
            .find(|o| o.kind == Kind::Spawn)
            .map(|o| o.center.into())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Clip {
    Idle,
    Crouch,
    Walk,
    Trot,
    Run,
    Crawl,
    Jump,
    Fall,
    Climb,
    Punch,
    Kick,
    Land,
    CrouchIn,
    CrouchOut,
    CrouchLand,
    TrotUp,
    TrotDown,
    Roll,
    Swim,
    Balance,
    FreeOne,
    FreeTwo,
    FreeThree,
    Die,
    Res,
    Levitate,
    CoverRecess,
    CoverEdge,
    CoverCenter,
    CrouchPunch,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Frame {
    pub page: u8,
    pub rect: [u32; 4],
    pub anchor: [f32; 2],
    pub scale: f32,
}

#[derive(Resource, Default, Serialize, Deserialize)]
pub struct Language(
    pub BTreeMap<String, (String, String)>,
    /// Optional GUI color classes, independently defined for each language.
    pub BTreeMap<String, u8>,
    /// Localized remarks grouped by speaker and action in source order.
    pub BTreeMap<String, Vec<RemarkLine>>,
    /// Alternate readings of marked labels. Swap them only when the player
    /// changes the setting so all lookups still see the same localized text.
    pub AlternativeLabels,
);

#[derive(Default, Serialize, Deserialize)]
pub struct AlternativeLabels {
    pub other: BTreeMap<String, String>,
    #[serde(skip)]
    unfiltered: bool,
}

impl Language {
    pub fn set_filter(&mut self, enabled: bool) {
        let unfiltered = !enabled;
        if self.3.unfiltered == unfiltered {
            return;
        }
        for (key, other) in &mut self.3.other {
            let (current, _) = self
                .0
                .get_mut(key)
                .expect("compiled alternative has a label");
            std::mem::swap(current, other);
        }
        self.3.unfiltered = unfiltered;
    }
}

#[derive(Serialize, Deserialize)]
pub struct RemarkLine {
    pub text: Box<str>,
    pub feminine: Option<Box<str>>,
    pub flagged: bool,
}

impl RemarkLine {
    /// Res.repText uses #masculine|feminine# even for an empty suffix.
    /// Expand authored forms once, before a player's name can introduce markup.
    pub fn parse(text: String, flagged: bool) -> Result<Self, &'static str> {
        let (text, feminine) = if let Some((start, rest)) = text.split_once('#') {
            let (forms, end) = rest.split_once('#').ok_or("unclosed remark forms")?;
            let (male, female) = forms.split_once('|').ok_or("missing remark form")?;
            (
                format!("{start}{male}{end}"),
                Some(format!("{start}{female}{end}").into_boxed_str()),
            )
        } else {
            (text, None)
        };
        Ok(Self {
            text: text.into_boxed_str(),
            feminine,
            flagged,
        })
    }
}

#[derive(Resource, Default, Serialize, Deserialize)]
pub struct HudArt(pub BTreeMap<String, [f32; 4]>);

#[derive(Default, Serialize, Deserialize)]
pub struct SpikeArt {
    pub back: Vec<Frame>,
    pub front: Vec<Frame>,
}

#[derive(Resource, Default, Serialize, Deserialize)]
pub struct HazardArt {
    pub spikes: BTreeMap<String, SpikeArt>,
    pub snare: Vec<Frame>,
    pub bonus: Vec<Frame>,
    pub heal_bonus: Vec<Frame>,
    pub heal_fade: Vec<Frame>,
    pub devices: BTreeMap<String, Vec<Frame>>,
}
