//! Small ground and flying creatures. Timers and animation follow the source cadence,
//! while collision and movement share the player's fixed time step and terrain.
use crate::{
    catalog::Catalog,
    inventory::Inventory,
    motor::{GRAVITY, MotionEvent, Player},
    pip_data::{Affliction, Flare, PipData},
    play::health::{DirectHit, Protection, Susceptible, shock},
    play::{
        CombatNumber, Critical, Cue, Drop, Health, LootRolls, NumberKind, PlayerId, Prop,
        SpatialCue, Vitals,
    },
    progression::Bonuses,
    room::{Frame, Kind, REFERENCE_HZ, Room, TILE},
};
use avian2d::prelude::Position;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod animation;
mod ballistics;
pub(crate) use ballistics::{
    Passed, Penetration, ResidentRound, damage_roll, hit_player, projectile_dexterity,
};
mod barrel;
mod blood_moon;
mod crossing;
mod doors;
pub(crate) use crossing::{Departing, Pursuit};
pub(crate) use doors::DoorContact;
mod grip;
pub(crate) use grip::{EnemyLift, Thrown};
mod curse;
pub(crate) use curse::cast_curse;
mod drone;
mod enclave;
pub(crate) use drone::Incoming;
mod faction;
pub(crate) use faction::{Hostility, Offender};
mod field;
mod fish;
mod hellhound;
mod opponents;
pub(crate) use opponents::SlimeSurface;
mod resident;
pub use faction::{Group, Relation};
pub(crate) use resident::{ResidentField, ResidentMark};
mod flight;
pub(crate) use flight::{CrossingProjectile, entry_fraction};
mod ghoul;
#[cfg(all(feature = "client", feature = "coop"))]
pub(crate) use ghoul::Wave as GhoulWave;
mod ground;
/// Untargetable by physical contacts while buried, or throughout a spectre's life.
#[derive(Component, Clone)]
pub(crate) struct Intangible;

/// Physical height of a crouching target in world units. Position stays
/// anchored to the full sprite, so switching poses cannot move its feet.
#[derive(Component, Clone)]
#[component(storage = "SparseSet")]
pub(crate) struct LowProfile(pub f32);
mod hearing;
mod impact;
mod inhibitor;
mod level;
#[cfg(feature = "client")]
pub(crate) use level::HealthScale;
pub(crate) use level::{Defense, Level};
mod levitation;
mod machine;
mod necromancer;
pub(crate) mod nest;
pub(crate) mod passive;
mod phase;
mod quake;
pub(crate) use quake::Quake;
mod raider;
#[cfg(feature = "client")]
pub(crate) use raider::Projectile;
pub(crate) use raider::{Attack as WeaponAttack, ShotScene, mount_shot};
mod remains;
#[cfg(feature = "client")]
mod speech;
mod status;
pub(crate) use status::Ailments;
use status::Immersion;
pub(crate) mod support;
pub(crate) use remains::{FatalHit, Remains};
mod thunder;
mod turret;
pub(crate) use turret::ScriptedShot;
pub(crate) use turret::Turret;
mod ultra;
mod veil;
mod wings;
pub(crate) use hearing::{Alarm, Provocation, Radio, Ripple};
use hearing::{Noises, alarms};
pub(crate) use impact::WallContact;
pub(crate) use impact::{BOX_DAMAGE_SPEED2, ImpactTarget, box_contact, box_damage, box_impact};
pub(crate) use wings::AmbushResponse;

const SPEED: f32 = REFERENCE_HZ / TILE;
pub(crate) const REACH: f32 = 80. / TILE;
const MEMORY: u8 = 30;
// UnitMonstrik's animation and WPunch's windup start on the same pulse.
const STRIKE_FRAMES: u8 = 15;
const STRIKE_RELEASE: u8 = STRIKE_FRAMES - 5 + 1;

/// One decision shared by the simulation, death animation and feedback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Death {
    Physical,
    Shatter,
    Burn,
    Liquid,
    Magic,
    Freeze,
}

impl Death {
    pub(crate) fn sounds(
        self,
        species: Option<&Species>,
        postmortem: bool,
    ) -> impl Iterator<Item = &str> {
        // Unit.die can play both sndDie and trup on one fatal hit. Only
        // the latter belongs to the later destruction of a resting body.
        let voice = species
            .filter(|_| !postmortem && matches!(self, Self::Physical | Self::Shatter))
            .and_then(|s| fastrand::choice(&s.sounds))
            .map(String::as_str);
        let effect = match self {
            Self::Shatter if species.is_some_and(|s| s.stats.blood != "metal") => Some("trup"),
            Self::Physical | Self::Shatter => None,
            Self::Burn | Self::Magic => Some("desintegr_f"),
            Self::Liquid => Some("liquid_f"),
            Self::Freeze => Some("freezing_f"),
        };
        voice.into_iter().chain(effect)
    }
}

/// One event per successful contact, including the final impact. The original
/// damage determines particle density even if the victim had little HP left.
#[cfg(feature = "client")]
#[derive(Message, Clone)]
pub(crate) struct Burst {
    pub source: Entity,
    pub center: Vec2,
    pub size: Vec2,
    pub contact: Vec2,
    pub direction: Vec2,
    pub wound: WoundFx,
    pub periodic: bool,
    pub death: Option<Death>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
#[serde(rename_all = "lowercase")]
pub enum Clip {
    #[default]
    Stay,
    Walk,
    Run,
    Jump,
    Plav,
    Fly,
    Attack,
    Die,
    Death,
    Trot,
    Fall,
    Derg,
    Laz,
    Dig,
    Wake,
    Bac,
    Punch,
    Kick,
    Pre,
    Super,
    Sit,
    Polz,
    Cast,
    Signal,
}

#[derive(Serialize, Deserialize, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Rig {
    Normal,
    Roller,
    Msp,
    Spritebot,
    Robot,
    Gutsy,
    Protect,
    Fish,
    Bossraider,
    Vortex,
    Eqd,
    Sentinel,
    Bossultra,
    Zebra,
    Ranger,
    Encl,
    Bossencl,
    Hellhound,
    Merc,
    Alicorn,
    Necros,
    Bossalicorn,
    Scythe,
    Transmitter,
    Spectre,
    Bossnecr,
    Dron,
    Bossdron,
    Thunderhead,
    Ttur,
    Dront,
    Destr1,
    Ant,
}

impl Rig {
    fn winged(self) -> bool {
        matches!(self, Self::Merc | Self::Alicorn | Self::Encl)
    }

    fn robot_guard(self) -> bool {
        matches!(
            self,
            Self::Robot | Self::Protect | Self::Gutsy | Self::Eqd | Self::Sentinel
        )
    }

    pub(crate) fn machine(self) -> bool {
        !matches!(
            self,
            Self::Normal
                | Self::Ant
                | Self::Necros
                | Self::Fish
                | Self::Bossraider
                | Self::Zebra
                | Self::Ranger
                | Self::Encl
                | Self::Bossencl
                | Self::Hellhound
                | Self::Merc
                | Self::Alicorn
                | Self::Bossalicorn
                | Self::Bossnecr
        )
    }
}

#[derive(Serialize, Deserialize)]
pub struct Animation {
    pub rate: f32,
    pub repeat: i32,
    pub frames: Vec<Frame>,
    /// Per-pose offsets relative to the feet, only for independent attachments.
    pub mounts: Vec<[f32; 2]>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct CombatTrack {
    pub name: String,
    pub priority: u8,
    pub boss: bool,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Aspect {
    Veil,
    Blink,
    Psy,
}

#[derive(Serialize, Deserialize)]
pub struct Stats {
    /// Loaded separately from combat_music.csv, including inherited snd tags.
    #[serde(default)]
    pub combat_track: Option<CombatTrack>,
    pub corpse: bool,
    pub sit_x: f32,
    pub sit_y: f32,
    pub water_gravity: f32,
    pub rig: Rig,
    pub arm: String,
    pub grip_x: f32,
    pub grip_y: f32,
    pub burst: u8,
    pub reaction: u8,
    pub grenades: u8,
    pub aspect: Option<Aspect>,
    pub magic_armor: f32,
    pub emp: f32,
    pub spark: f32,
    pub explosive: f32,
    pub poison: f32,
    pub pink: f32,
    pub id: String,
    pub slime: bool,
    pub ghoul: bool,
    pub ghoul_power: u8,
    /// Unit.opt.robot and Unit.mech are separate authored flags.
    pub robot: bool,
    pub mechanism: bool,
    pub levit_attack: f32,
    pub resurrects: bool,
    pub clings: bool,
    pub pony: bool,
    pub roost: bool,
    pub engagement: f32,
    /// Distance at which a flying shooter stops closing, in authored pixels.
    pub stalk: f32,
    pub floating_weapon: bool,
    pub telecolor: u32,
    pub speech: Option<String>,
    pub female: bool,
    pub step_height: f32,
    /// UnitRaider's shooting trait is independent of a stationary room order.
    pub sniper: bool,
    pub ignores_grenades: bool,
    /// Species orders apply even when the room supplies a different loadout.
    pub no_stroll: bool,
    pub death_throw: Option<String>,
    pub armor: f32,
    pub armor_chance: f32,
    /// Zero means Unit.getXmlParam used HP before level scaling.
    pub armor_hp: f32,
    pub skill: f32,
    pub mass: f32,
    pub knocked: f32,
    pub retaliates: bool,
    pub heal_bonus: bool,
    pub climb: f32,
    pub walk: f32,
    pub run: f32,
    pub acceleration: f32,
    pub jump: f32,
    pub brake: f32,
    pub damage: f32,
    pub max_hp: f32,
    pub agile: u8,
    pub blood: String,
    pub sound: String,
    pub fragments: u8,
    pub noise: f32,
    pub faction: i32,
    pub hearing: f32,
    pub levit: bool,
    pub levit_max: f32,
    pub levit_accel: f32,
    pub acttrap: u8,
    pub flying: bool,
    pub vision: f32,
    pub observ: f32,
    pub overlook: bool,
    pub rush_range: f32,
    pub rush_chance: f32,
    pub skin: f32,
    pub bul: f32,
    pub fire: f32,
    pub laser: f32,
    pub plasma: f32,
    pub cryo: f32,
    pub damwall: f32,
    pub bleed: f32,
    pub fixed: bool,
    pub contact: u8,
    pub contact_radiation: f32,
    pub blade: f32,
    pub phis: f32,
    pub venom: f32,
    pub acid: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WeaponMount {
    Separate,
    Integrated,
}

impl Stats {
    fn weapon_mount(&self) -> WeaponMount {
        // A griffon's arm ends at the grip. A complete arm cannon ends at the muzzle.
        if self.arm.is_empty() || self.rig == Rig::Merc {
            WeaponMount::Separate
        } else {
            WeaponMount::Integrated
        }
    }

    fn hunter(&self) -> bool {
        self.ghoul || self.rig == Rig::Hellhound
    }

    fn raider(&self) -> bool {
        // UnitMerc inherits UnitRaider control even though griffons are
        // excluded from pony-specific anatomy and environmental effects.
        self.pony && self.rig == Rig::Normal
            || matches!(self.rig, Rig::Ranger | Rig::Zebra | Rig::Merc | Rig::Encl)
    }

    // These controllers reset aiState and aiTCh on stun. Their attack
    // methods, not the contact test, decide which actions shok inhibits.
    fn stun_resets_order(&self) -> bool {
        self.raider() || matches!(self.rig, Rig::Alicorn | Rig::Hellhound | Rig::Bossencl)
    }

    pub fn frame_mount(&self) -> bool {
        self.raider() || matches!(self.rig, Rig::Alicorn | Rig::Bossalicorn | Rig::Bossencl)
    }

    // Unit.otbros scales force by the authored susceptibility before
    // clamping. A light body can absorb the entire impulse.
    pub(crate) fn knockback(&self, variation: f32) -> f32 {
        (variation * self.knocked / (self.mass / 50.)).min(3.)
    }

    // Anatomy is independent of faction. A ranger in power armor is
    // still a living pony, while wasteland fauna have adapted to fallout.
    pub(crate) fn susceptible(&self, obj: &crate::room::Object) -> bool {
        self.pony
            && !self.ghoul
            && !self.rig.machine()
            && !obj.is_boss()
            && !obj.main
            && obj.script.is_empty()
            && obj.on_die.is_empty()
            && obj.actor.as_ref().is_some_and(|actor| {
                actor.wave.is_none()
                    && !actor.unres
                    && actor.captive.is_none()
                    && actor.dialogue.is_empty()
                    && actor.alarm.is_empty()
                    && !matches!(actor.ai.as_str(), "sleep" | "ally")
            })
    }

    pub(crate) fn damage_taken(&self, amount: f32, kind: u8) -> f32 {
        // Unit.getXmlParam only overrides the vulnerabilities present on a
        // species. Unspecified damage classes keep the default multiplier.
        amount
            * match kind {
                0 => self.bul,
                1 => self.blade,
                2 => self.phis,
                3 => self.fire,
                4 => self.explosive,
                5 => self.laser,
                6 => self.plasma,
                7 => self.venom,
                8 => self.emp,
                9 => self.spark,
                10 => self.acid,
                11 => self.cryo,
                12 => self.poison,
                13 => self.bleed,
                15 if self.rig == Rig::Thunderhead => 0.7,
                16 | 18 | 101 if self.rig == Rig::Thunderhead => 0.8,
                16 if self.rig.machine() || self.rig == Rig::Necros => 0.,
                19 => self.pink,
                _ => 1.,
            }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum ParticleBlend {
    Normal,
    Screen,
    Multiply,
}

#[derive(Serialize, Deserialize)]
pub struct Effect {
    pub id: String,
    pub w: u32,
    pub h: u32,
    pub ax: f32,
    pub ay: f32,
    pub scale: f32,
    pub count: u32,
    pub columns: u32,
    pub cloud: bool,
    pub minliv: f32,
    pub rliv: f32,
    pub grav: f32,
    pub minv: f32,
    pub rv: f32,
    pub dy: f32,
    pub rot: f32,
    pub anim: u8,
    pub alph: u8,
    pub sloy: u8,
    pub rgrav: f32,
    pub rdx: f32,
    pub rdy: f32,
    pub rsc: f32,
    pub rx: f32,
    pub ry: f32,
    pub blend: ParticleBlend,
    pub brake: f32,
    pub water: u8,
    pub tint: bool,
    pub frame_step: f32,
    pub fade_in: bool,
}

#[cfg(feature = "client")]
pub(crate) fn effect_cell(size: Vec2, columns: u32, frame: u32) -> Rect {
    let start = uvec2(frame % columns, frame / columns).as_vec2() * size;
    Rect::from_corners(start, start + size)
}

impl Effect {
    pub fn atlas_size(&self) -> [u32; 2] {
        [
            self.w * self.columns,
            self.h * self.count.div_ceil(self.columns),
        ]
    }

    #[cfg(feature = "client")]
    fn cell(&self, frame: u32) -> Rect {
        debug_assert!(frame < self.count);
        let size = vec2(self.w as f32, self.h as f32);
        effect_cell(size, self.columns, frame)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ProjectileEffect {
    Psy,
    Cut,
    Acid,
    Poison,
    Igni,
    Blind,
    Pink,
}

impl ProjectileEffect {
    pub(crate) fn affliction(self) -> Option<Affliction> {
        Some(match self {
            Self::Psy => return None,
            Self::Cut => Affliction::Cut,
            Self::Pink => Affliction::PinkCloud,
            Self::Poison => Affliction::Poison,
            Self::Blind => Affliction::Blindness,
            Self::Acid => Affliction::Chemburn,
            Self::Igni => Affliction::Burning,
        })
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ProjectileStretch {
    Fixed,
    Speed,
    Beam,
}

#[derive(Serialize, Deserialize)]
pub struct Secretion {
    pub crit: f32,
    pub crit_damage: f32,
    pub penetration: f32,
    pub pierce: f32,
    pub punch: bool,
    pub airburst: bool,
    pub wave: bool,
    pub knock: f32,
    pub decal: u8,
    pub flare: Option<Flare>,
    pub screen: bool,
    pub shell: bool,
    pub warmup: u8,
    /// Idle barrel rotation in degrees per reference frame (drot).
    pub turn: f32,
    /// Barrel rotation in degrees per reference frame (drot2).
    pub tracking_turn: f32,
    /// Projectile steering impulse in pixels per reference frame (navod).
    pub guidance: f32,
    pub effect: Option<ProjectileEffect>,
    pub effect_chance: f32,
    pub effect_power: f32,
    pub model: String,
    pub mount: String,
    pub acceleration: f32,
    pub radius: f32,
    pub splash: f32,
    pub lifetime: u16,
    pub count: u8,
    pub pulses: u8,
    pub recoil: u8,
    pub sound: String,
    pub frames: u32,
    pub stretch: ProjectileStretch,
    pub animated: bool,
    pub chance: f32,
    pub level: u32,
    pub secondary: u8,
    pub id: String,
    pub symbol: String,
    pub width: u32,
    pub height: u32,
    pub ax: f32,
    pub ay: f32,
    pub scale: f32,
    pub damage: f32,
    pub kind: u8,
    pub delay: u16,
    pub speed: f32,
    pub gravity: f32,
    pub spread: f32,
    pub stream: u8,
    pub destroy: f32,
    pub precision: f32,
    pub capacity: u16,
    pub reload: u16,
}

impl Species {
    fn punch(&self) -> Option<&Secretion> {
        self.projectiles.first().filter(|weapon| weapon.punch)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Species {
    pub stats: Stats,
    pub projectiles: Vec<Secretion>,
    pub clips: BTreeMap<Clip, Animation>,
    pub sounds: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub struct TurretSpec {
    pub id: String,
    pub body: u8,
    pub x: f32,
    pub y: f32,
    pub sound: String,
    /// Masses are in kg, as in the rest of the creature table.
    pub mass: f32,
    pub mount_mass: f32,
    pub fixed: bool,
    pub damwall: f32,
    pub knocked: f32,
    pub armor: f32,
    pub magic_armor: f32,
    pub armor_hp: f32,
    pub armor_chance: f32,
    pub damage: f32,
    pub contact: u8,
    pub fire: f32,
    pub cryo: f32,
    pub spark: f32,
    pub explosive: f32,
    pub acid: f32,
    #[serde(default)]
    pub combat_track: Option<CombatTrack>,
}

/// Cages, blinking residents and doors share an atlas, not a Cartesian
/// product of every outfit, cage and frame.
#[derive(Default, Serialize, Deserialize)]
pub struct CaptiveArt {
    pub rear: Vec<Frame>,
    /// Exclusive end tick and pose, per appearance.
    pub portraits: Vec<Vec<(u16, Frame)>>,
    /// Door pose, resident opacity and release glow.
    pub opening: Vec<(Frame, f32, f32)>,
}

pub type CreatureData = crate::content::Table<CreatureTable>;

#[derive(Default, Serialize, Deserialize)]
pub struct CreatureTable {
    pub fixed_music: Vec<String>,
    pub turrets: BTreeMap<String, TurretSpec>,
    pub turret_shots: BTreeMap<usize, Secretion>,
    pub entries: BTreeMap<String, Species>,
    pub effects: BTreeMap<String, Effect>,
    pub captive: CaptiveArt,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Mode {
    #[default]
    Idle,
    Patrol,
    Search,
    Pursue,
    Strike,
    Spray,
}

impl Mode {
    fn chasing(self) -> bool {
        matches!(self, Self::Search | Self::Pursue)
    }

    fn moving(self) -> bool {
        self == Self::Patrol || self.chasing()
    }
}

/// Unit.emergence suspends movement and attacks for 30 reference frames.
/// The unit can still be selected, damaged or killed during the fade.
#[derive(Component, Clone)]
pub(crate) struct Emergence {
    remaining: f32,
    order: ArrivalOrder,
}

#[derive(Clone, Copy)]
enum ArrivalOrder {
    Wait,
    Search,
    Report(Vec2),
}

impl Default for Emergence {
    fn default() -> Self {
        Self {
            remaining: 30.,
            order: ArrivalOrder::Search,
        }
    }
}

impl Emergence {
    /// Interact.genRobot calls createUnit without the follow-up alarma
    /// used by enemySpawn and waveSpawn. The guard must find its target.
    pub(crate) fn unalerted() -> Self {
        Self {
            order: ArrivalOrder::Wait,
            ..default()
        }
    }

    pub(crate) fn reported(point: Vec2) -> Self {
        Self {
            order: ArrivalOrder::Report(point),
            ..default()
        }
    }

    // Reattaching the cached controller must not replay the original alarm.
    pub(crate) fn for_return(&self) -> Self {
        Self {
            remaining: self.remaining,
            order: ArrivalOrder::Wait,
        }
    }

    pub(crate) fn finished(&mut self, dt: f32) -> bool {
        self.remaining -= dt * REFERENCE_HZ;
        self.remaining <= 0.
    }

    #[cfg(feature = "client")]
    pub(crate) fn strength(&self) -> f32 {
        self.remaining / 31.
    }
}

// Unit.levit_r accumulates over consecutive grabs. Voluntary release
// leaves the unit eligible, but a forced escape requires a full recovery.
#[derive(Component, Clone)]
pub(crate) struct Resistance {
    pub(crate) mass: f32,
    enabled: bool,
    strain: u16,
    exhausted: bool,
}

impl Resistance {
    fn new(stats: &Stats) -> Self {
        Self {
            mass: stats.mass / 50.,
            enabled: stats.levit,
            strain: 0,
            exhausted: false,
        }
    }

    pub(crate) fn available_for_lift(&self) -> bool {
        self.enabled && !self.exhausted
    }

    fn tick(&mut self, held_limit: Option<f32>) {
        if let Some(limit) = held_limit {
            self.strain = self.strain.saturating_add(1);
            self.exhausted = limit > 0. && f32::from(self.strain) > limit;
        } else {
            self.strain = self.strain.min(60).saturating_sub(1);
            if self.strain == 0 {
                self.exhausted = false;
            }
        }
    }
}

/// Unit.t_hp is independent of timed magical effects. Stacking another
/// wound changes the next tick's strength without restarting its clock.
#[derive(Default, Clone)]
struct Wounds {
    bleeding: f32,
    poison: f32,
    until_tick: u8,
}

impl Wounds {
    fn tick(&mut self) -> Option<(f32, f32)> {
        if self.until_tick != 0 {
            self.until_tick -= 1;
            return None;
        }
        if self.bleeding <= 0. && self.poison <= 0. {
            return None;
        }
        let damage = (self.bleeding.sqrt(), self.poison.sqrt());
        // Unit.critHeal for non-player characters, once per reference second.
        const RECOVERY: f32 = 0.2;
        self.bleeding = (self.bleeding - RECOVERY).max(0.);
        self.poison = (self.poison - RECOVERY).max(0.);
        self.until_tick = REFERENCE_HZ as u8 - 1;
        Some(damage)
    }
}

/// Unit.turnX records which way is clear. The body can still be sliding
/// towards the old wall when its next steering decision has already turned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WallSide {
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VerticalSide {
    Floor,
    Ceiling,
}

impl VerticalSide {
    fn from_motion(dy: f32) -> Self {
        if dy < 0. { Self::Floor } else { Self::Ceiling }
    }
}

impl WallSide {
    fn from_motion(dx: f32) -> Self {
        if dx < 0. { Self::Left } else { Self::Right }
    }

    fn away(self) -> f32 {
        match self {
            Self::Left => 1.,
            Self::Right => -1.,
        }
    }

    fn blocks(self, heading: f32) -> bool {
        heading != 0. && Self::from_motion(heading) == self
    }
}

#[derive(Clone)]
enum Mobility {
    /// The offset measured at the last scan, independent of the current
    /// course. Crossing the waypoint between scans cannot reverse a rush.
    Standard {
        sighting: Option<Vec2>,
    },
    Warp,
    Swim(fish::Swim),
    Hover {
        thrust: u16,
    },
    Blink {
        cooldown: u8,
        left: u8,
    },
}

impl Default for Mobility {
    fn default() -> Self {
        Self::Standard { sighting: None }
    }
}

impl Mobility {
    fn new(rig: Rig, hero: bool) -> Self {
        match rig {
            Rig::Fish => Self::Swim(fish::Swim::default()),
            Rig::Eqd => Self::Blink {
                cooldown: 0,
                left: if hero { 20 } else { 5 },
            },
            Rig::Protect | Rig::Sentinel => Self::Hover { thrust: 100 },
            _ => Self::default(),
        }
    }

    fn sighting(&mut self) -> &mut Option<Vec2> {
        let Self::Standard { sighting } = self else {
            unreachable!("ordinary pursuit requires standard mobility");
        };
        sighting
    }

    fn flying(&self) -> bool {
        matches!(self, Self::Hover { thrust: 6.. })
    }

    fn rising(&self) -> bool {
        matches!(self, Self::Hover { thrust: 1.. })
    }
}

const ROBOT_KZ: u8 = 75;

#[cfg(feature = "client")]
pub(crate) fn warp_effects(
    commands: &mut Commands,
    source: Entity,
    center: Vec2,
    destination: Vec2,
) {
    for (position, name) in [(center, "tele"), (destination, "teleport")] {
        commands.write_message(view::StatusParticle {
            source,
            position,
            name,
        });
    }
}

#[cfg(feature = "client")]
fn discharge_particles(commands: &mut Commands, source: Entity, position: Vec2) {
    commands.write_message(view::StatusParticle {
        source,
        position,
        name: "discharge",
    });
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Anchor {
    Slime,
    Surface(field::Mount, IVec2),
}

#[derive(Component, Default, Clone)]
pub(crate) struct Brain {
    previous: Vec2,
    velocity: Vec2,
    origin: Option<crossing::Origin>,
    inactive: crossing::Inactive,
    shove: Vec2,
    field: Option<field::Field>,
    flight: Option<flight::Flight>,
    anchor: Option<Anchor>,
    rotation: f32,
    #[cfg(feature = "client")]
    turns: crate::motion::ControlHistory<f32>,
    #[cfg(feature = "client")]
    poses: crate::motion::ControlHistory<Option<(Clip, u16)>>,
    awake: bool,
    projectile: Option<usize>,
    quiet: bool,
    mobility: Mobility,
    guard: machine::Guard,
    wings: Option<Box<wings::Wings>>,
    ultra: Option<Box<ultra::Ultra>>,
    moon: Option<Box<blood_moon::Moon>>,
    necr: Option<Box<necromancer::State>>,
    drone: Option<Box<drone::Drone>>,
    pilot: Option<Box<enclave::Pilot>>,
    collapse: Option<phase::Collapse>,
    power: Option<Box<ghoul::Power>>,
    level: level::Level,
    armor: level::Armor,
    veil: veil::Veil,
    demask: Demask,
    combat: raider::Combat,
    facing: f32,
    walk: f32,
    mode: Mode,
    decision: u8,
    notice_delay: u8,
    memory: u8,
    turn: i16,
    shock: u8,
    stun: u8,
    emission: u8,
    roll_rate: f32,
    slow_frames: u8,
    pub(crate) ailments: Ailments,
    contact_immunity: u8,
    door_recovery: f32,
    thrown: u8,
    pub(crate) player_throw: Option<PlayerId>,
    noise_timer: u8,
    swimming: u8,
    immersion: Immersion,
    through: bool,
    wall: Option<WallSide>,
    vertical_wall: Option<VerticalSide>,
    jump_blocked: bool,
    slope: i8,
    ground: Option<Vec2>,
    ground_mat: u8,
    ride: Option<support::Ride>,
    tracking: bool,
    quarry: PlayerId,
    target: Vec2,
    aimed_at_pet: bool,
    pub(super) rival: Option<Entity>,
    pub(super) allegiance: Option<Group>,
    shooter_id: Option<Offender>,
    pub(crate) hostility: Hostility,
    pub(crate) killed_by_rival: bool,
    pub(crate) reward_owner: PlayerId,
    pub(crate) hit_alarm: bool,
    retaliation: Option<(Offender, u8)>,
    last_hp: f32,
    clip: Clip,
    cursor: f32,
    frame: usize,
}

/// Unit.demask adds pixels to the observer's sight range. It is independent
/// of a unit's opacity and the sound of its attacks.
#[derive(Clone, Copy, Default)]
struct Demask(f32);

impl Demask {
    // Weapon.shine for intrinsic weapons and turret barrels.
    const DEFAULT_SHINE: f32 = 500.;

    fn fade(&mut self) {
        self.0 = (self.0 - 5.).max(0.);
    }

    fn expose(&mut self, pixels: f32) {
        self.0 = self.0.max(pixels);
    }
}

impl Brain {
    pub(crate) fn demask(&self) -> f32 {
        self.demask.0
    }

    pub(crate) fn expose(&mut self, pixels: f32) {
        self.demask.expose(pixels);
    }

    pub(crate) fn previous_center(&self) -> Vec2 {
        self.previous
    }

    pub(crate) fn aim_point(&self, center: Vec2, width: f32) -> Vec2 {
        unit_target(center, width, self.facing)
    }

    pub(crate) fn velocity(&self) -> Vec2 {
        self.velocity
    }

    pub(crate) fn accepts_box(&self) -> bool {
        self.contact_immunity == 0 && !self.veil.underground() && !self.collapsing()
    }

    #[cfg(test)]
    pub(crate) fn tracks_player(&self) -> bool {
        self.tracked_player().is_some()
    }

    pub(crate) fn tracked_player(&self) -> Option<PlayerId> {
        (self.tracking && self.rival.is_none() && !self.aimed_at_pet).then_some(self.quarry)
    }

    // Area.step checks UnitRaider.areaTestTip. Hearing a noise is
    // sufficient to search, but does not enable the wall panel.
    pub(crate) fn trips_alarm(&self, stats: &Stats) -> bool {
        self.rival.is_none() && self.combat.siren_ready && stats.raider()
    }

    pub(crate) fn telekinetic_blast(&mut self, velocity: Vec2, stun: u8, player: Option<PlayerId>) {
        self.player_throw = player;
        self.velocity = velocity;
        self.ground = None;
        self.slope = 0;
        self.stun = self.stun.saturating_add(stun);
        self.thrown = 30;
    }

    pub(crate) fn stun(&mut self, frames: u8) {
        self.stun = frames;
    }

    pub(crate) fn short_circuit(&mut self) {
        self.stun = self.stun.max(ROBOT_KZ);
    }

    // Unit.actions runs even on machines with no AI decision this frame.
    fn tick_circuit(&mut self, _commands: &mut Commands, _source: Entity, _position: Vec2) {
        if self.stun == 0 {
            return;
        }
        self.stun -= 1;
        #[cfg(feature = "client")]
        if self.stun.is_multiple_of(10) {
            discharge_particles(_commands, _source, _position);
        }
    }

    pub(crate) fn airborne(&self) -> bool {
        self.ground.is_none() && !self.immersed() && !self.combat.climbing()
    }

    // A nonlethal periodic tick does not raise the alarm. Preserve direct
    // damage from this same step and leave fatal ticks to react_to_damage.
    pub(crate) fn exclude_periodic_loss(&mut self, loss: f32) {
        self.last_hp -= loss;
    }

    /// Consume each wound where it occurred. Returning to a room must not
    /// replay an alarm for a shot already handled there. UnitRaider.damage
    /// cancels the first-sighting speech, but leaves the defeat script armed.
    pub(crate) fn record_health_loss(
        &mut self,
        health: Health,
        obj: &crate::room::Object,
        triggers: &mut BTreeSet<String>,
    ) -> bool {
        if health.0 >= self.last_hp {
            return false;
        }
        self.notice_delay = 0;
        self.last_hp = health.0;
        if !self.killed_by_rival
            && let Some(actor) = &obj.actor
            && !actor.alarm.is_empty()
        {
            triggers.insert(actor.alarm.clone());
        }
        true
    }

    pub(crate) fn standing(&self) -> bool {
        self.ground.is_some()
    }

    /// Teleporting detaches the old contacts and starts a fresh motion
    /// segment. Area portals preserve momentum while a blink can stop it.
    pub(crate) fn teleport(&mut self, center: Vec2) {
        self.detach();
        self.ground = None;
        self.slope = 0;
        self.ride = None;
        self.wall = None;
        self.vertical_wall = None;
        self.jump_blocked = false;
        self.previous = center;
        #[cfg(feature = "client")]
        {
            self.turns = crate::motion::ControlHistory::new(self.rotation);
            self.poses = default();
        }
        self.combat.recovery = 0;
    }

    // Unit.sit keeps the feet fixed. Position is always the authored
    // center, even in a sleeping room, regardless of the current stance.
    pub(crate) fn low_profile(&self, stats: &Stats) -> Option<LowProfile> {
        self.combat
            .crouched
            .then_some(LowProfile(stats.sit_y / TILE))
    }

    pub(crate) fn intangible(&self) -> bool {
        self.veil.underground() || self.in_shadow()
    }

    fn stance_size(&self, stats: &Stats, mut size: Vec2) -> Vec2 {
        if let Some(low) = self.low_profile(stats) {
            size.y = low.0;
        }
        size
    }

    fn feet_at(center: Vec2, size: Vec2) -> Vec2 {
        let half = size.y * 0.5;
        let y = center.y - half;
        // A center -> feet round trip can put a body one ULP below a floor,
        // even after telekinesis clears its support. Restore a quarter-tile
        // surface only if it reproduces the stored center exactly.
        let surface = (y * 4.).round() * 0.25;
        vec2(
            center.x,
            if surface + half == center.y {
                surface
            } else {
                y
            },
        )
    }

    fn wall_ahead(&self) -> bool {
        self.wall.is_some_and(|wall| wall.blocks(self.facing))
    }

    // Losing control cancels steering, but keeps the last waypoint and
    // memory. Each controller owns the delay before its next decision.
    fn pause_control(&mut self) {
        self.mode = Mode::Idle;
        self.through = false;
        self.tracking = false;
    }

    fn roll_wall_hop(&self) -> bool {
        !self.jump_blocked && fastrand::f32() >= 0.03
    }

    // aiTTurn runs down faster when a jump fails. Raiders and hunters
    // still spend the timer in midair, but wait for footing to turn.
    fn turn_at_wall(&mut self, wall: WallSide, jumped: bool, can_turn: bool) -> bool {
        self.turn = self.turn.saturating_sub(if jumped { 1 } else { 11 });
        if self.turn >= 0 || !can_turn {
            return false;
        }
        self.facing = wall.away();
        self.turn = fastrand::i16(5..25);
        true
    }

    /// Only an active search, pursuit or escape can push a door. The
    /// contact cell comes from the swept leading edge, not the aim ray.
    fn passage(&self, stats: &Stats, body: &Body, cell: IVec2) -> Option<usize> {
        if !self.mode.moving() || body.lifted || self.thrown > 0 || self.soaring() {
            return None;
        }
        let index = body.room.tile(cell.x, cell.y).door_index()?;
        let door = &body.room.objects[index];
        if door.opened || door.broken || !door.enabled || !door.interactive {
            return None;
        }
        let allowed = if stats.rig.robot_guard() {
            (self.guard.advancing() || self.following().is_some()) && door.lock.level == 0
        } else {
            stats.raider()
                && (self.memory > 0 || self.following().is_some())
                && !self.combat.climbing()
                && door.lock.level <= 0
                && door.lock.kind != 4
        };
        allowed.then_some(index)
    }

    fn at_edge(&self, x: f32) -> bool {
        self.at_edge_toward(x, self.facing)
    }

    fn at_edge_toward(&self, x: f32, heading: f32) -> bool {
        self.ground
            .is_some_and(|span| if heading < 0. { x < span.x } else { x > span.y })
    }

    // The sampled target can trigger a lunge. Actual contact still
    // depends on the current positions of both bodies.
    fn in_lunge_range(&self, delta: Vec2) -> bool {
        self.tracking && delta.x.abs() < 100. / TILE && delta.y.abs() < REACH
    }

    fn jump(&mut self, stats: &Stats, factor: f32, wet: bool) {
        if self.ground.is_some() {
            self.velocity.y = stats.jump * SPEED * factor;
            self.velocity.x += self.facing * stats.acceleration * 5. * SPEED;
        }
        if wet {
            // UnitAnt strokes at a quarter of its land acceleration.
            let stroke = if stats.rig == Rig::Ant { 0.25 } else { 1. };
            self.velocity.y += stats.acceleration * SPEED * stroke;
        } else if self.swimming > 0 {
            self.velocity.y = stats.jump * SPEED * 0.6;
        }
    }

    // A loud sound can start a search before the observation meter fills.
    // Unit.findCel only supplies an approximate position after it fills.
    fn lose_sight(&mut self, contact: Detection, loud: bool, player: &Player, eye: Vec2) {
        self.tracking = false;
        if contact == Detection::Heard {
            self.target = heard_position(player);
        } else if loud && self.memory == 0 {
            self.target = eye + Vec2::X * self.facing * (100. / TILE);
        }
        self.memory = if loud {
            self.memory_limit() - 1
        } else {
            self.memory.saturating_sub(1)
        };
    }

    fn search(&mut self, contact: Detection, loud: bool, player: &Player, eye: Vec2) {
        self.lose_sight(contact, loud, player, eye);
        if self.memory == 0 {
            self.through = false;
            if self.mode == Mode::Pursue {
                self.mode = Mode::Idle;
                self.decision = 0;
            }
        }
    }

    // turnX is consumed once by control(), after any physics substeps.
    fn flight_turn(&mut self) {
        if let Some(side) = self.wall.take() {
            self.facing = side.away();
        }
    }

    fn scan_ground(
        &mut self,
        species: &Species,
        body: &Body,
        observer: Observer,
        view: &mut Perception,
    ) {
        let stats = &species.stats;
        let hunter = stats.hunter();
        let (contact, loud) = self.scan_target(stats, body, observer, view);
        if self.tracking {
            self.memory = if hunter { MEMORY + 10 } else { MEMORY };
        } else {
            let alert = hunter && loud;
            self.lose_sight(contact, alert, view.player, observer.eye);
            if self.memory == 0 {
                self.target = body.feet + vec2(self.facing * body.size.x * 2., body.size.y);
            } else if contact == Detection::None && !alert {
                self.target.x += (fastrand::f32() - 0.5) * REACH;
            }
        }
    }

    // Return whether attack() should attempt an actual body collision.
    fn decide(&mut self, species: &Species, body: &Body, view: &mut Perception) -> bool {
        let Body {
            room,
            feet,
            size,
            wet,
            lifted,
        } = *body;
        let stats = &species.stats;
        if stats.rig == Rig::Fish {
            return self.swim(stats, body, view);
        }
        if stats.rig.machine() {
            return self.automate(species, body, view);
        }
        if let Some(mut flight) = self.flight.take() {
            let contact = self.fly(&mut flight, stats, body, view);
            self.flight = Some(flight);
            return contact;
        }
        if lifted {
            self.shock = 15;
            if !self.mode.chasing() {
                self.memory = MEMORY;
            }
        }
        self.swimming = if wet {
            5
        } else {
            self.swimming.saturating_sub(1)
        };
        // UnitMonstrik keeps moving under ordinary shock but drops its
        // current decision under a stun, then waits two frames to replan.
        if species.punch().is_some() {
            // A stun changes the AI order, not a weapon already in motion.
            self.emission = self.emission.saturating_sub(1);
        }
        if self.stun > 0 && !stats.slime {
            self.stun -= 1;
            self.pause_control();
            self.decision = 2;
            return false;
        }
        if stats.slime {
            // UnitSlime.control has no attack windup. Its surface stays
            // dangerous during recoil and stuns, even when levitated.
            self.stun = self.stun.saturating_sub(1);
            self.mode = if self.anchor.is_some() {
                Mode::Idle
            } else {
                Mode::Patrol
            };
            if self.wall_ahead() || self.at_edge(feet.x) {
                self.facing = -self.facing;
                self.wall = None;
            }
            self.decision = self.decision.saturating_sub(1);
            if self.anchor.is_some()
                && (lifted || self.decision.is_multiple_of(5) && !flight::ceiling(room, feet))
            {
                self.anchor = None;
            }
            if self.decision == 0 {
                self.decision = 5;
            }
            // Body contact is independent of the ceiling probe.
            return false;
        }
        let (replan, scan) = self.plan_ground(species, body, view);
        if stats.rig == Rig::Ant {
            if scan
                && !wet
                && self.tracking
                && self.mode == Mode::Pursue
                && !species.projectiles.is_empty()
            {
                let delta = self.target - feet - Vec2::Y * size.y;
                if delta.x.abs() < 120. / TILE && delta.y.abs() < REACH && fastrand::f32() < 0.7 {
                    self.mode = Mode::Spray;
                }
            }
            return self.ant_step(species, body, replan, scan);
        }
        if stats.ghoul {
            let delta = self.target - feet - Vec2::Y * size.y;
            self.move_hunter(body, stats.jump, delta);
            return self.in_ghoul_range(stats, delta);
        }
        self.ground_step(species, body, scan)
    }

    // UnitMonstrik and UnitAnt keep a short preference for jumping
    // before turning. A room limit or a head strike shortens that wait.
    fn jump_at_wall(&mut self, target_dx: f32) -> bool {
        let Some(wall) = self.wall.filter(|wall| wall.blocks(self.facing)) else {
            return false;
        };
        self.wall = None;
        if target_dx * self.facing < 0. {
            self.facing = -self.facing;
            return false;
        }
        let jump = self.roll_wall_hop();
        self.turn_at_wall(wall, jump, true);
        jump
    }

    fn accelerate(&mut self, stats: &Stats, body: &Body, dt: f32) {
        let Body { wet, lifted, .. } = *body;
        let grounded = self.ground.is_some();
        let chase = self.mode.chasing();
        let run = if stats.raider() {
            self.raider_run(stats)
        } else {
            chase && stats.rig != Rig::Alicorn
        };
        let v = &mut self.velocity;
        let frames = dt * REFERENCE_HZ;
        let brake = stats.brake * SPEED * frames;
        if self.immersion == Immersion::Wading && !wet && !lifted {
            v.x *= 0.5_f32.powf(frames);
        }
        if grounded && !wet && self.ailments.modifiers.drag != 1. {
            v.x *= self.ailments.modifiers.drag.powf(frames);
        }
        if lifted {
            // Guidance already applied Unit.forces drag. A living monster
            // can still struggle against the pull; a corpse stays passive.
            let (heading, limit) = if self.guard.advancing() && self.stun == 0 {
                let speed = if self.guard.searching() {
                    stats.run
                } else {
                    stats.walk
                };
                (self.guard.heading(self.facing), speed)
            } else if chase {
                (self.facing, stats.run)
            } else {
                return;
            };
            if v.x * heading < limit * SPEED {
                v.x += heading * stats.levit_accel * SPEED * frames;
            }
            return;
        }
        if self.mode.moving() {
            let mut max = if run {
                stats.run * self.level.run()
            } else {
                self.walk
            } * SPEED;
            if self.combat.crouched {
                max = 6. * SPEED;
            } else if stats.ghoul && self.mode == Mode::Search {
                max *= 0.6;
            } else if self.combat.escaping() || self.combat.charging() {
                max *= 1.5;
            } else if self.combat.dashing() {
                max *= 2.5;
            }
            if v.x * f32::from(self.slope) > 0. {
                max *= 0.5;
            }
            let accel = stats.acceleration
                * SPEED
                * frames
                * if !chase && self.memory == 0 && stats.raider() {
                    1. / 3.
                } else if chase && !grounded && !wet && !stats.hunter() && !stats.rig.machine() {
                    0.25
                } else {
                    1.
                };
            let heading = if stats.rig.robot_guard() {
                max *= self.guard.pace(stats.rig);
                self.guard.heading(self.facing)
            } else {
                self.facing
            };
            let speed = v.x * heading;
            if speed < max {
                v.x = heading * (speed + accel).min(max);
            } else if grounded {
                v.x = heading * (speed - brake).max(max);
            }
        } else if grounded {
            v.x = v.x.signum() * (v.x.abs() - brake).max(0.);
        }
        if wet {
            // A dead fish loses its swim drive and rises slowly (UnitFish.control).
            let gravity = if stats.rig == Rig::Fish {
                -0.2
            } else {
                stats.water_gravity
            };
            passive::water_drag(v, gravity, frames);
        } else {
            v.y = body.fall_velocity(v.y, dt);
        }
        if stats.rig == Rig::Gutsy && v.y < 0. {
            v.y *= 0.9_f32.powf(frames);
        }
    }

    fn integrate(&mut self, stats: &Stats, body: &Body, dt: f32) -> (Vec2, Contacts) {
        self.door_recovery = (self.door_recovery - dt * REFERENCE_HZ).max(0.);
        if let Some(step) = self.traverse_ladder(body, dt) {
            return step;
        }
        self.steer_inside(body, stats, dt);
        let suspended = self.power.as_ref().is_some_and(|power| power.leaping())
            || (!body.lifted && self.soaring());
        if !suspended && self.flight.is_none() && !(stats.rig == Rig::Fish && body.wet) {
            self.accelerate(stats, body, dt);
        }
        // Unit.checkWater still applies drag to plav=0 units, but their
        // feet retain support on the submerged floor and on slopes.
        let mut walking = *body;
        if stats.rig.robot_guard() || stats.rig == Rig::Msp {
            walking.wet = false;
        }
        // UnitRaider, UnitZombie and UnitAlicorn stop stepping up a lip
        // when chasing downhill, slightly before dropping through a shelf.
        let descending = self.memory != 0
            && (stats.hunter()
                || stats.raider()
                || matches!(stats.rig, Rig::Alicorn | Rig::Bossraider))
            && body.feet.y + body.size.y - self.target.y > 70. / TILE;
        let rise = if descending {
            0.
        } else {
            stats.step_height / TILE
        };
        let bounce = if stats.rig == Rig::Roller { 0.8 } else { 0. };
        self.travel_over(&walking, dt, self.wall_damage(stats), rise, bounce)
    }

    fn wall_damage(&self, stats: &Stats) -> f32 {
        stats.damwall * (1. + self.level.value * 0.04)
    }

    // Unit.collisionTile treats phis 3 as solid for ordinary creatures.
    // The player and pets have transT, and vision rays ignore these tiles.
    fn ghost_tile(&mut self, tile: Vec2, from: Vec2, to: &mut Vec2, size: Vec2) {
        let edge = (size + Vec2::ONE) * 0.5;
        let a = from - tile;
        let b = *to - tile;
        if a.y.abs() < edge.y && a.x.abs() >= edge.x && a.x.signum() * b.x < edge.x {
            to.x = tile.x + edge.x.copysign(a.x);
            self.wall = Some(WallSide::from_motion(-a.x));
            self.velocity.x = 0.;
        }
        if (to.x - tile.x).abs() < edge.x && a.y.abs() >= edge.y && a.y.signum() * b.y < edge.y {
            to.y = tile.y + edge.y.copysign(a.y);
            let flying = self.flight.is_some() || self.alicorn_flight();
            if flying {
                self.vertical_wall = Some(VerticalSide::from_motion(-a.y));
            }
            self.velocity.y = 0.;
            if a.y > 0. && !flying {
                self.ground = Some(vec2(tile.x - 0.5, tile.x + 0.5));
                self.ground_mat = 0;
                self.slope = 0;
            }
        }
    }

    fn travel(&mut self, body: &Body, dt: f32, damwall: f32) -> (Vec2, Contacts) {
        self.travel_over(body, dt, damwall, 10. / TILE, 0.)
    }

    fn cross_terrain(&mut self, room: &Room, center: Vec2, size: Vec2, dt: f32) -> Vec2 {
        let wanted = center + self.velocity * dt;
        let next = room.resident_center(wanted, size);
        if next.x != wanted.x {
            self.velocity.x = 0.;
        }
        if next.y != wanted.y {
            self.velocity.y = 0.;
        }
        next
    }

    fn travel_over(
        &mut self,
        body: &Body,
        dt: f32,
        damwall: f32,
        rise: f32,
        bounce: f32,
    ) -> (Vec2, Contacts) {
        self.sweep_body(body, dt, damwall, rise, bounce, false)
    }

    fn sweep_body(
        &mut self,
        body: &Body,
        dt: f32,
        damwall: f32,
        rise: f32,
        bounce: f32,
        physical: bool,
    ) -> (Vec2, Contacts) {
        if self.phasing() {
            self.ground = None;
            self.slope = 0;
            let center = body.center();
            let next = self.cross_terrain(body.room, center, body.size, dt);
            return (next, Contacts::default());
        }
        // The terrain queries assume at most one new tile per axis. Normal
        // walking satisfies that bound, but a throw plus knockback may not.
        let distance = self.velocity.abs().max_element() * dt;
        if distance <= 1. {
            return self.travel_step(body, dt, damwall, rise, bounce, physical);
        }
        let steps = distance.ceil() as u32;
        let mut step = *body;
        let mut contact = Contacts::default();
        for _ in 0..steps {
            let (center, next) =
                self.travel_step(&step, dt / steps as f32, damwall, rise, bounce, physical);
            step.feet = Self::feet_at(center, step.size);
            contact.impact = contact.impact.or(next.impact);
            contact.side = contact.side.or(next.side);
            contact.bottom |= next.bottom;
            if next.rim.x != 0. {
                contact.rim.x = next.rim.x;
            }
            if next.rim.y != 0. {
                contact.rim.y = next.rim.y;
            }
            if self.velocity == Vec2::ZERO || physical && next.bottom {
                break;
            }
        }
        (step.center(), contact)
    }

    fn travel_step(
        &mut self,
        body: &Body,
        dt: f32,
        damwall: f32,
        step_height: f32,
        bounce: f32,
        physical: bool,
    ) -> (Vec2, Contacts) {
        let body = body.for_motion(physical);
        let Body {
            room,
            feet,
            size,
            wet,
            lifted,
        } = body;
        let climb = self.at_edge_toward(feet.x, self.velocity.x);
        let alicorn_flight = !lifted && !wet && self.alicorn_flight();
        let free = lifted || self.flight.is_some() || wet || alicorn_flight;
        let armed_flight = !lifted && !wet && self.wings.as_ref().is_some_and(|w| w.armed_flight());
        let v = &mut self.velocity;
        let incoming = *v;
        let mut wall = None;
        let mut rim = Vec2::ZERO;
        let rise = if free || armed_flight || self.thrown > 0 || !self.mode.moving() {
            0.
        } else if self.ground.is_some() {
            step_height
        } else {
            4. / TILE
        };
        let dx = v.x * dt;
        let (step, side) = body.horizontal_step(dx, rise, physical);
        if step.x != feet.x + dx {
            if side.is_some_and(|cell| cell.x < 0 || cell.x >= room.columns) {
                rim.x = v.x;
            }
            let rebound = if let Some(flight) = &mut self.flight {
                self.wall = Some(WallSide::from_motion(v.x));
                flight.rebound
            } else if let Mobility::Swim(swim) = &mut self.mobility {
                self.facing = -v.x.signum();
                swim.direction.x = swim.direction.x.abs() * self.facing;
                0.2
            } else {
                self.wall = Some(WallSide::from_motion(v.x));
                self.jump_blocked |= rim.x != 0.;
                if armed_flight { 0.5 } else { bounce }
            };
            // A room seam is resolved after the sweep. Only real terrain
            // can consume the throw and its attribution.
            if self.thrown > 0 && rim.x == 0. {
                wall = WallContact::new(*v, Vec2::X, damwall);
            }
            v.x *= -rebound;
        }
        // Flight and roller steering must see contact at the next AI tick,
        // even if substeps have already carried it away from the wall.
        if bounce == 0.
            && self.flight.is_none()
            && !armed_flight
            && !alicorn_flight
            && step.x != feet.x
            && self.wall.is_some_and(|side| !side.blocks(step.x - feet.x))
        {
            self.wall = None;
        }
        let thrown = self.thrown > 0 && wall.is_none();
        let through = self.through || self.flight.is_some() || alicorn_flight;
        let follow = self.ground.is_some().then_some((self.slope, climb));
        let (mut hit, seam) = body.vertical_step(step, v.y * dt, through, thrown, follow, physical);
        let mut feet = step;
        let bottom = hit.y == 0.
            && v.y < 0.
            && if physical {
                !lifted && body.over_pit(feet.x)
            } else {
                !free && !armed_flight
            };
        if hit.y == 0. && v.y < 0. || hit.y == room.rows as f32 - size.y && v.y > 0. {
            rim.y = v.y;
        }
        // A flyer can pass through a shaft under pursuit or knockback,
        // but the bottom rim cannot support a landing or fold its wings.
        let wing_at_rim = (alicorn_flight || armed_flight) && hit.y == 0.;
        if seam || wing_at_rim || physical && bottom {
            // The synthetic rim isn't terrain: it only cancels normal
            // velocity, never an ongoing throw or a lateral component.
            if seam && (self.flight.is_some() || alicorn_flight) {
                self.vertical_wall = Some(VerticalSide::Ceiling);
            }
            v.y = 0.;
            hit.support = None;
        } else if hit.y != feet.y + v.y * dt || hit.support.is_some() {
            // Unit.run queues turnY for control(). A resting support
            // probe between AI ticks must not replace a real impact.
            if (self.flight.is_some() || alicorn_flight) && v.y != 0. {
                self.vertical_wall = Some(VerticalSide::from_motion(v.y));
            }
            if let Some(flight) = &mut self.flight {
                if flight.phase == flight::Phase::SeekCeiling
                    && v.y > 0.
                    && rim.y == 0.
                    && flight::ceiling(room, vec2(feet.x, hit.y))
                    && !self.tracking
                    && !lifted
                    && self.thrown == 0
                {
                    flight.phase = flight::Phase::Hanging;
                    self.memory = 0;
                    self.decision = 10;
                    v.x = 0.;
                }
            } else if let Mobility::Swim(swim) = &mut self.mobility
                && v.y != 0.
            {
                swim.direction.y = -swim.direction.y.abs() * v.y.signum();
            }
            self.jump_blocked |= v.y > 0.;
            // A horizontal impact already consumes the throw. Otherwise use
            // the velocity before restitution for the vertical contact.
            if thrown && rim.y == 0. && (v.y > 0. || !free && hit.slope == 0) {
                wall = WallContact::new(incoming, Vec2::Y, damwall);
            }
            v.y = 0.;
        }
        if let Some(hit) = &mut wall {
            hit.player_throw = std::mem::take(&mut self.player_throw);
            self.thrown = 0;
        }
        feet.y = hit.y;
        self.record_ground(hit, free);
        (
            feet + Vec2::Y * size.y * 0.5,
            Contacts {
                impact: wall,
                side,
                bottom,
                rim,
            },
        )
    }

    fn record_ground(&mut self, hit: crate::terrain::VerticalContact, free: bool) {
        self.ground = hit.support.filter(|_| !free).map(|_| hit.span);
        self.slope = hit.slope;
        self.ground_mat = hit.mat;
    }
}

#[derive(Default)]
struct Contacts {
    impact: Option<WallContact>,
    side: Option<IVec2>,
    bottom: bool,
    // Only a synthetic outer wall can initiate a passage. Keep the
    // component it absorbed until both sides of the seam are checked.
    rim: Vec2,
}

#[derive(Clone, Copy)]
struct Body<'a> {
    room: &'a Room,
    feet: Vec2,
    size: Vec2,
    wet: bool,
    lifted: bool,
}

impl Room {
    /// A moved container can sit closer to the edge than the body it releases.
    /// Establish the entire collider inside the room before its first step.
    pub(crate) fn resident_center(&self, center: Vec2, size: Vec2) -> Vec2 {
        let bounds = vec2(self.columns as f32, self.rows as f32);
        let half = size.min(bounds) * 0.5;
        center.clamp(half, bounds - half)
    }
}

#[derive(Clone, Copy)]
struct Observer {
    delay: u8,
    eye: Vec2,
    center: Vec2,
    facing: Option<f32>,
    vision: f32,
    hearing: f32,
    scent_range: f32,
    perception: f32,
}

#[cfg(test)]
impl Observer {
    fn test_at(eye: Vec2, facing: Option<f32>) -> Self {
        Self {
            eye,
            center: eye,
            facing,
            vision: 1.,
            hearing: 1.,
            scent_range: 0.,
            perception: 0.,
            delay: 0,
        }
    }
}

impl Body<'_> {
    fn for_motion(mut self, physical: bool) -> Self {
        if physical {
            self.feet = self.physical_feet();
        }
        self
    }

    fn horizontal_step(&self, dx: f32, rise: f32, physical: bool) -> (Vec2, Option<IVec2>) {
        let feet = self.feet;
        let wanted = feet.x + dx;
        let (mut next, contact) = self.room.step_for(feet, self.size, dx, rise);
        // In a narrow gap a wall can project behind the starting point.
        // Clamp to the requested segment before applying the physical rim.
        next.x = next.x.clamp(feet.x.min(wanted), feet.x.max(wanted));
        if physical {
            next.x = self.physical_x(next.x);
        }
        (next, contact.map(|(cell, _)| cell))
    }

    fn vertical_step(
        &self,
        step: Vec2,
        dy: f32,
        through: bool,
        thrown: bool,
        follow: Option<(i8, bool)>,
        physical: bool,
    ) -> (crate::terrain::VerticalContact, bool) {
        use crate::terrain::Platforms;
        let skip = through || self.lifted;
        if !skip
            && !self.wet
            && dy <= 0.
            && let Some((previous, climb)) = follow
            && let Some(hit) = self.room.follow_slope_for(
                vec2(self.feet.x, step.y),
                self.size,
                step.x - self.feet.x,
                previous,
                climb,
            )
        {
            return (hit, false);
        }
        // A throw passes through beams, but can still land on a ramp.
        // A solid floor takes priority in that case.
        let platforms = if skip || thrown && (self.wet || dy >= 0.) {
            Platforms::None
        } else if thrown {
            Platforms::SlopesOnly
        } else {
            Platforms::All
        };
        let (hit, seam) = self.vertical_motion(step, dy, platforms);
        if physical
            && hit.y < 1.
            && let Some(floor) = self.room.exit_support(step.x, self.size.x)
            && hit.y < floor.y
        {
            return (floor, false);
        }
        (hit, seam)
    }

    fn center(&self) -> Vec2 {
        self.feet + Vec2::Y * (self.size.y * 0.5)
    }

    fn authored_center(&self, center: Vec2, size: Vec2) -> Vec2 {
        center + Vec2::Y * ((size.y - self.size.y) * 0.5)
    }

    fn gravity_field(&self) -> f32 {
        self.room
            .gravity_at(self.feet + Vec2::Y * (self.size.y * 0.25))
    }

    fn fall_velocity(&self, speed: f32, dt: f32) -> f32 {
        // Unit.forces uses World.maxdy even where the player has a
        // different room-specific limit, and samples the lower quarter.
        crate::motor::fall_velocity(speed, self.gravity_field(), GRAVITY, 20. * SPEED, dt)
    }

    fn observer(&self, stats: &Stats, facing: f32, level: level::Level, delay: u8) -> Observer {
        Observer {
            delay,
            eye: self.feet + self.size * vec2(0.25 * facing, 0.75),
            center: self.center(),
            facing: (!stats.overlook).then_some(facing),
            vision: stats.vision,
            hearing: stats.hearing,
            scent_range: if stats.rig == Rig::Hellhound {
                400. / TILE
            } else {
                0.
            },
            perception: stats.observ + level.perception(),
        }
    }
}

// Noise and exposure are shared stimuli. Each observer evaluates them independently.
#[derive(Message)]
pub(crate) struct Disturbance {
    pub owner: PlayerId,
    pub noise: f32,
    pub shine: f32,
}

/// Equipment modifies the observation gain and the exposure from running.
/// An active field also shortens visual range and suppresses instant spotting.
#[derive(Clone)]
struct Signature {
    socks: bool,
    visibility: f32,
    field: f32,
    #[cfg(feature = "client")]
    indicator: bool,
}

impl Default for Signature {
    fn default() -> Self {
        Self {
            socks: false,
            visibility: 1.,
            field: 1.,
            #[cfg(feature = "client")]
            indicator: false,
        }
    }
}

impl Signature {
    fn from_gear(bonuses: &Bonuses, gear: &Protection) -> Self {
        let worn = gear.visibility();
        Self {
            socks: gear.wears_socks(),
            visibility: bonuses.value("visiMult", 1.) * worn,
            field: bonuses.value("stealthMult", 1.),
            #[cfg(feature = "client")]
            indicator: worn < 1. || bonuses.value("showObsInd", 0.) > 0.,
        }
    }
}

const SPOTTED: f32 = 20.;

// The assault is already underway. Cap the initial grace period without
// rearming observers that have been alerted by damage or communication.
fn arrival_grace(alicorn: bool) -> u8 {
    if alicorn { REFERENCE_HZ as u8 } else { u8::MAX }
}

/// Unit.setNull staggers awareness by ±10% of World.oduplenie. A direct
/// return preserves the brain. Summoned waves have their own entrance.
fn notice_delay(obj: &crate::room::Object) -> u8 {
    if obj.summoned || obj.is_boss() {
        0
    } else {
        (100. * (0.9 + fastrand::f32() * 0.2)).round() as u8
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Detection {
    None,
    Heard,
    Seen,
}

// Unit.setCel aims from the centre of the current stance toward the front.
fn unit_target(center: Vec2, width: f32, facing: f32) -> Vec2 {
    center + Vec2::X * (width * facing * 0.25)
}

fn player_target(room: &Room, player: &Player) -> Vec2 {
    let (center, size) = player.bounds(room);
    unit_target(center, size.x, f32::from(player.facing))
}

// A boss can track the companion without spotting the player.
fn boss_target(
    room: &Room,
    (id, player): (PlayerId, &Player),
    pet: Option<Vec2>,
    chance: f32,
    journey: &mut crate::play::Journey,
    music: Option<&CombatTrack>,
) -> (Vec2, bool) {
    if let Some(point) = pet
        && chance > 0.
        && fastrand::f32() < chance
    {
        return (point, true);
    }
    journey.spotted(id, music);
    (player_target(room, player), false)
}

fn heard_position(player: &Player) -> Vec2 {
    let jitter = || (fastrand::f32() - 0.5) * (200. / TILE);
    player.feet + vec2(jitter(), jitter())
}

#[derive(Default, Clone)]
struct Suspicion {
    amount: f32,
    hold: u8,
}

impl Suspicion {
    fn fade(&mut self) -> bool {
        if self.hold > 0 {
            self.hold -= 1;
        } else {
            self.amount -= 0.1;
        }
        self.amount > 0.
    }
}

// Hearing and sight share one meter, in that order. Preselection only
// compares the scores. The controller commits the update on its own cadence.
struct Observation {
    signal: Detection,
    strength: f32,
    noise_alert: bool,
    update: Option<Suspicion>,
}

struct Perception<'a> {
    player: &'a Player,
    bonuses: &'a Bonuses,
    senses: &'a mut Senses,
    population: &'a mut opponents::Population,
    journey: &'a mut crate::play::Journey,
}

#[derive(Component, Default, Clone)]
pub(crate) struct Senses {
    observer: Option<Entity>,
    signature: Signature,
    carried: Option<levitation::Lift>,
    suspicion: std::collections::HashMap<Option<Entity>, Suspicion>,
    pub(crate) hoof_hits: Vec<Entity>,
    immune: u8,
    immune_limit: Option<u8>,
    noise: f32,
    demask: Demask,
}

impl Senses {
    pub(crate) fn clear_detection(&mut self) {
        self.suspicion.clear();
        self.noise = 0.;
    }

    #[cfg(test)]
    pub(crate) fn with_socks() -> Self {
        Self {
            signature: Signature {
                socks: true,
                ..default()
            },
            ..default()
        }
    }

    pub(crate) fn pacifies(&self, provoked: bool) -> bool {
        Relation::Rival.effective(self.signature.socks, provoked) == Relation::Neutral
    }

    pub(crate) fn party_pacifies<'a>(
        players: impl Iterator<Item = (&'a PlayerId, &'a Vitals, &'a Self)>,
        hostility: Option<&Hostility>,
    ) -> bool {
        let mut players = players.peekable();
        players.peek().is_some()
            && players.all(|(&id, stats, senses)| {
                !stats.active() || senses.pacifies(hostility.is_some_and(|h| h.player(id)))
            })
    }

    #[cfg(feature = "client")]
    pub(crate) fn indicator(&self) -> Option<f32> {
        self.signature
            .indicator
            .then(|| self.suspicion.values().map(|m| m.amount).fold(0., f32::max) / SPOTTED)
    }

    #[cfg(test)]
    fn observed(&self) -> f32 {
        self.suspicion.get(&self.observer).map_or(0., |m| m.amount)
    }

    #[cfg(test)]
    pub(crate) fn alerted() -> Self {
        let mut senses = Self::default();
        #[cfg(feature = "client")]
        {
            senses.signature.indicator = true;
        }
        senses.suspicion.insert(
            None,
            Suspicion {
                amount: SPOTTED,
                hold: 0,
            },
        );
        senses
    }

    #[cfg(feature = "client")]
    pub(crate) fn cloaked(&self) -> bool {
        self.signature.field < 1.
    }

    // Contact during simulation can expose the player to the very next
    // observer. Shots, traps and other systems can hit between AI steps.
    fn notice_hit(&mut self, vitals: &mut Vitals) {
        if vitals.take_hit_exposure() {
            self.demask.expose(200.);
        }
    }

    fn tick(&mut self, player: &Player) {
        self.noise = (self.noise - 20.).max(0.);
        self.demask.fade();
        let velocity = player.velocity.abs() / SPEED;
        if velocity.max_element() > 10. {
            self.demask.expose(200. * self.signature.visibility);
        }
        if player.support.is_some() {
            self.noise = self
                .noise
                .max(hearing::running(velocity.x, player.exertion.run_noise));
        }
        self.immune = self.immune.saturating_sub(1);
    }

    // Unit.findCel passes observ only to the visual check. A sound uses
    // the same meter and stance penalty, but skips the skill comparison.
    fn gain(
        &self,
        mut gain: f32,
        player: &Player,
        bonuses: &Bonuses,
        perception: Option<f32>,
    ) -> f32 {
        if let Some(perception) = perception {
            let stealth = (bonuses.value("sneak", 0.) - self.demask.0 / 20.).max(0.);
            if perception > stealth {
                gain *= 1. + (perception - stealth) * 0.2;
            } else if perception < stealth {
                gain /= 1. + (stealth - perception) * 0.3;
            }
        }
        gain *= self.signature.visibility * self.signature.field;
        if player.in_cover() {
            gain -= bonuses.value("sneakLurk", 2.5);
        }
        if player.crouched {
            gain -= bonuses.value("sneakLurk", 2.5) / 5.;
        }
        gain
    }

    fn detect(
        &mut self,
        room: &Room,
        player: &Player,
        bonuses: &Bonuses,
        observer: Observer,
    ) -> Detection {
        self.find_target(room, player, bonuses, observer).0
    }

    fn find_target(
        &mut self,
        room: &Room,
        player: &Player,
        bonuses: &Bonuses,
        observer: Observer,
    ) -> (Detection, bool) {
        let scan = self.preview_scan(room, player, bonuses, observer, self.observer);
        if let Some(meter) = scan.update {
            self.suspicion.insert(self.observer, meter);
        }
        let contact = if scan.strength >= SPOTTED {
            scan.signal
        } else {
            Detection::None
        };
        (contact, contact == Detection::Seen || scan.noise_alert)
    }

    fn preview_scan(
        &self,
        room: &Room,
        player: &Player,
        bonuses: &Bonuses,
        observer: Observer,
        source: Option<Entity>,
    ) -> Observation {
        let (noise, sight) = self.signal(room, player, observer);
        let mut scan = Observation {
            signal: Detection::None,
            strength: 0.,
            noise_alert: sight <= 0. && noise > 1.,
            update: None,
        };
        if noise <= 0. && sight <= 0. {
            return scan;
        }
        let mut amount = self.suspicion.get(&source).map_or(0., |m| m.amount);
        for (channel, stimulus, perception) in [
            (Detection::Heard, noise, None),
            (Detection::Seen, sight, Some(observer.perception)),
        ] {
            if stimulus <= 0. {
                continue;
            }
            let gain = self.gain(stimulus, player, bonuses, perception);
            if gain > 0. {
                amount = (amount + gain).min(2. * SPOTTED);
                scan.update = Some(Suspicion { amount, hold: 30 });
            } else if amount < SPOTTED {
                continue;
            }
            scan.signal = channel;
            scan.strength = amount.min(SPOTTED);
        }
        scan
    }

    fn signal(&self, room: &Room, player: &Player, observer: Observer) -> (f32, f32) {
        // Unit.findCel suspends both senses on arrival. The resident can
        // still patrol, fall or receive an alarm while the clock runs.
        if observer.delay > 0 {
            return (0., 0.);
        }
        let height = player.height(room);
        let center = player.feet + Vec2::Y * height * 0.6;
        let d = center - observer.eye;
        let distance = d.length_squared();
        let speed = player.velocity.abs().max_element() / SPEED;
        let mut visibility = if speed < 2. { 1500. } else { 2000. };
        if player.in_cover() {
            visibility *= 0.5;
        }
        let mut range = (visibility * self.signature.field * room.sight.range + self.demask.0)
            / TILE
            * observer.vision;
        // Hearing raises the same observation meter. A sound heard through a
        // wall is insufficient to give a creature a visible attack target.
        let mut sound = 0.;
        let mut scent = false;
        let audible = (self.noise * observer.hearing * player.exertion.ear_mult / TILE).powi(2);
        if audible > 0. || observer.scent_range > 0. {
            // Obj.getRasst2 uses body center and three quarters of the
            // player's height. Turning in place does not shift the listener.
            let source = player.feet + Vec2::Y * height * 0.75;
            let sound_distance = source.distance_squared(observer.center);
            scent = sound_distance < observer.scent_range * observer.scent_range;
            if sound_distance < audible {
                sound = (1. - sound_distance / audible) * 4.;
            }
        }
        if observer.facing.is_some() && -d.y > d.x.abs() {
            range *= 0.5 + 0.5 * (d.x / d.y).abs();
        }
        // UnitHellhound.look can smell through a wall. The initial delay,
        // stealth modifiers and observation threshold still apply.
        if !scent
            && (observer.vision <= 0.
                || distance > range * range * 16.
                || (observer.facing.is_some_and(|side| d.x * side < 0.)
                    && distance > REACH * REACH)
                || !room.line_open(observer.eye, center))
        {
            return (sound, 0.);
        }
        // Cover zeros the target's instant detection radius. The observer's
        // own rear vision radius above is independent of that.
        let gain = if scent
            || !player.in_cover() && self.signature.field >= 0.5 && distance < REACH * REACH
        {
            20.
        } else if distance <= range * range {
            4.
        } else {
            4. * range * range / distance
        };
        (sound, gain)
    }

    fn touch(&mut self, body: &Body, player: &Player) -> bool {
        let Body {
            room, feet, size, ..
        } = *body;
        let player_size = player.size(room);
        if (player.feet.x - feet.x).abs() > (player_size.x + size.x) * 0.5
            || feet.y + size.y < player.feet.y
            || player.feet.y + player_size.y < feet.y
        {
            return false;
        }
        self.take_contact()
    }

    pub(crate) fn accepts_box(&self) -> bool {
        self.immune == 0
    }

    pub(crate) fn take_counter(&mut self, source: Entity) -> bool {
        self.hoof_hits.contains(&source) && self.take_contact()
    }

    // Unit.udarUnit consumes this window even on a miss. Spikes and
    // other contact hazards share the same player timer.
    pub(crate) fn take_contact(&mut self) -> bool {
        if self.immune > 0 {
            return false;
        }
        self.immune = self.immune_limit.unwrap_or(30);
        true
    }
}

/// Damage after protection. Keep the actual critical roll for the particle
/// pass, including sneak attacks. No combat rolls are repeated in rendering.
#[cfg(feature = "client")]
#[derive(Clone, Copy, Default)]
pub(crate) struct WoundFx {
    pub kind: u8,
    pub amount: f32,
    pub boosted: bool,
}

#[cfg(feature = "client")]
impl WoundFx {
    pub(crate) fn direct(hit: DirectHit, amount: f32) -> Self {
        Self {
            kind: hit.kind,
            amount,
            boosted: hit.critical.is_some(),
        }
    }

    fn bleeds(self) -> bool {
        self.amount > 0. && matches!(self.kind, 0..=2 | 13 | 14)
    }
}

#[cfg(feature = "client")]
#[derive(Message, Clone)]
pub(crate) enum HitFx {
    Contact {
        contact: Option<Vec2>,
        body: Option<Rect>,
        scale: f32,
        wound: WoundFx,
    },
    Projectile {
        body: Rect,
        at: Vec2,
        direction: Vec2,
        wound: WoundFx,
    },
}

#[cfg(feature = "client")]
impl HitFx {
    // Keep the victim's pose at contact. The next draw may run after a
    // teleport, a transformation or a change of room.
    pub(crate) fn body(player: &Player, stats: &Vitals, room: &Room) -> Option<Rect> {
        if stats.alicorn {
            return None;
        }
        let size = player.size(room);
        Some(Rect::from_center_size(
            player.feet + Vec2::Y * (size.y * 0.5),
            size,
        ))
    }

    fn projectile(
        commands: &mut Commands,
        body: Option<Rect>,
        at: Vec2,
        direction: Vec2,
        hit: DirectHit,
        amount: f32,
    ) {
        let wound = WoundFx::direct(hit, amount);
        if let Some(body) = body
            && wound.bleeds()
        {
            commands.write_message(Self::Projectile {
                body,
                at,
                direction,
                wound,
            });
        }
    }

    // Unit.udarUnit sizes contact flashes before armor. A wall impact
    // instead uses the emitter's original size.
    pub(crate) fn contact_scale(raw: f32) -> f32 {
        (raw / 20.).clamp(0.5, 3.)
    }
}

#[derive(Clone, Copy)]
enum Contact {
    Body,
    Blade(f32),
    Retaliation,
}

// Every slime surface sizzles, without changing its actual damage type.
pub(crate) const SLIME_SIZZLE: &str = "acid";

/// Unit.udarUnit emits the same feedback for a collision and a bare-hoof
/// retaliation, even if armor absorbs all of the damage.
pub(crate) fn contact_feedback(
    commands: &mut Commands,
    (feet, _center, _attacker): (Vec2, Vec2, Vec2),
    hit: DirectHit,
    _victim: Option<(&Player, &Vitals, &Room, f32)>,
    slime: bool,
) {
    let kind = hit.kind;
    #[cfg(feature = "client")]
    if kind == 9 {
        commands.write_message(view::ElectricArc::Contact {
            from: _center,
            to: _attacker,
        });
    } else {
        let (body, amount) = _victim.map_or((None, 0.), |(actor, stats, room, amount)| {
            (HitFx::body(actor, stats, room), amount)
        });
        commands.write_message(HitFx::Contact {
            contact: Some((_center + _attacker) * 0.5),
            body,
            scale: HitFx::contact_scale(hit.raw),
            wound: WoundFx::direct(hit, amount),
        });
    }
    let sound = match kind {
        _ if slime => SLIME_SIZZLE.into(),
        9 => "electro".into(),
        10 => "acid".into(),
        14 => format!("fang_hit{}", fastrand::u8(1..=3)),
        16 => "hit_necr".into(),
        _ => "hit_flesh".into(),
    };
    commands.write_message(SpatialCue(Cue(sound, 1.), feet));
}

struct Victim<'a> {
    id: PlayerId,
    player: &'a mut Player,
    vitals: &'a mut Vitals,
    bag: &'a mut Inventory,
    focus: &'a mut crate::play::Focus,
    senses: &'a mut Senses,
}

impl Brain {
    // Unit.attKorp's burn guard refers to a disintegrating corpse.
    // Burning living enemies use shok, with the same exceptions as any hit.
    fn can_make_contact(&self, stats: &Stats) -> bool {
        // A short overlap can begin and end between two five-frame AI
        // checks. Resolve a live slime's surface every physics tick. The
        // entry delay and the victim's shared immunity still use AS time.
        if stats.slime {
            return self.notice_delay == 0;
        }
        if stats.rig == Rig::Necros || stats.nest() {
            return true;
        }
        self.stun == 0
            && (self.shock == 0
                || self.diving()
                || self.boss_active()
                || stats.ghoul
                || stats.stun_resets_order()
                || stats.rig.robot_guard())
    }

    // Unit.udarUnit rolls once per contact. UnitBat and UnitFish double
    // a dive/lunge, UnitZombie halves a shocked bite. These modifiers
    // belong to the attacker, regardless of who receives the hit.
    fn contact_force(&self, stats: &Stats, source: Contact, target_vx: f32) -> f32 {
        let scale = match source {
            Contact::Blade(scale) => scale,
            Contact::Body if stats.ghoul && self.shock > 0 => 0.5,
            _ => 1.,
        };
        self.body_strength(stats.rig, target_vx)
            * scale
            * (0.8 + fastrand::f32() * 0.4)
            * if self.diving() { 2. } else { 1. }
    }

    fn after_body_contact(&mut self, rig: Rig) {
        self.raider_contact();
        match rig {
            Rig::Fish => self.after_bite(),
            Rig::Dron | Rig::Dront => self.break_away(),
            _ => {}
        }
    }

    // Unit.udarUnit combines the body's damage with half the equipped
    // weapon's damage for tip 1. The two level and elite scales differ.
    fn body_attack(
        &self,
        stats: &Stats,
        actor: Option<&crate::room::ActorSpec>,
        pip: &PipData,
    ) -> (f32, u8) {
        let damage = stats.damage * self.level.contact();
        if let Some(club) = actor.and_then(|a| pip.melee_weapon(a)) {
            (damage + club.damage * self.level.weapon() * 0.5, club.kind)
        } else {
            (damage, stats.contact)
        }
    }
}

impl Victim<'_> {
    // Both an ordinary touch and a bare-hoof retaliation use Unit.udarUnit.
    // The caller has already claimed the player's shared contact window.
    fn contact(
        &mut self,
        (commands, catalog, pip, time): (&mut Commands, &Catalog, &PipData, f64),
        source: Contact,
        (brain, species, actor, center): (
            &mut Brain,
            &Species,
            Option<&crate::room::ActorSpec>,
            Vec2,
        ),
        room: &Room,
    ) -> bool {
        let player_center = self.player.center(room);
        let protection = Protection::equipped(self.bag, catalog, pip);
        let undodge = f32::from(matches!(
            species.stats.rig,
            Rig::Necros | Rig::Bossdron | Rig::Spectre
        ));
        let (kind, amount) =
            if ballistics::dodges_contact(self.player, self.vitals, &protection, undodge) {
                (NumberKind::Miss(self.id), 0.)
            } else {
                let (impact, amount) = self.bite(
                    brain,
                    &species.stats,
                    brain.body_attack(&species.stats, actor, pip),
                    &protection,
                    room.protects_player(),
                    source,
                );
                self.senses.notice_hit(self.vitals);
                // A miss still spent the contact window. Armor may absorb
                // the blow without preventing body contact effects. Bare-hoof
                // retaliation does not trigger a second contact.
                let stats = &species.stats;
                let damage = stats.contact;
                if matches!(source, Contact::Body) {
                    brain.after_body_contact(stats.rig);
                    if stats.rig == Rig::Spectre && self.vitals.add_effect(pip, "curse", 0.) {
                        self.focus.notify("eff_start/curse");
                    }
                    if stats.clings
                        && let Some(flight) = &mut brain.flight
                    {
                        flight.phase = flight::Phase::Clinging;
                    }
                    if stats.slime
                        && self.vitals.active()
                        && let Some(key) = self.vitals.slime_contact(
                            pip,
                            damage,
                            stats.damage * brain.level.contact(),
                        )
                    {
                        self.focus.notify(key);
                    }
                }
                contact_feedback(
                    commands,
                    (self.player.feet, player_center, center),
                    DirectHit::new(impact, damage),
                    Some((self.player, self.vitals, room, amount)),
                    species.stats.slime,
                );
                (NumberKind::Player(self.id), amount)
            };
        commands.write_message(CombatNumber {
            kind,
            center: player_center,
            amount,
            time,
        });
        !matches!(kind, NumberKind::Miss(_))
    }

    fn bite(
        &mut self,
        brain: &mut Brain,
        stats: &Stats,
        (damage, kind): (f32, u8),
        protection: &Protection,
        protected: bool,
        source: Contact,
    ) -> (f32, f32) {
        let player = &mut self.player;
        let force = brain.contact_force(stats, source, player.velocity.x);
        // These actors use collisionTip=0. Neither body rebounds.
        if !stats.slime
            && !matches!(
                stats.rig,
                Rig::Necros | Rig::Scythe | Rig::Bossdron | Rig::Spectre
            )
        {
            let mass = stats.mass / 50.;
            let mean =
                (player.velocity * Player::MASS + brain.velocity * mass) / (Player::MASS + mass);
            player.velocity = mean + (mean - player.velocity) * player.exertion.knocked;
            brain.velocity = mean + (mean - brain.velocity) * stats.knocked;
        }
        // UnitPlayer.udarUnit refreshes residual exposure after a successful
        // collision, even if the armor absorbs all of the impact.
        if stats.contact_radiation > 0. {
            self.vitals
                .contaminate(stats.contact_radiation * (1. + brain.level.value * 0.1));
        }
        let diving = brain.diving();
        // Unit.udarUnit adds half the club's damage to the wound only. The
        // contact flash and a diving bloodwing's cut use the body's own power.
        let body = stats.damage * brain.level.contact();
        let impact = body * force;
        if protected {
            return (impact, 0.);
        }
        let raw = damage * force;
        let amount =
            protection.hit_with_impact(player, self.vitals, raw, kind, self.bag, self.focus);
        // UnitBat adds cut on a successful contact, independently of the
        // damage roll and absorption. A collapse has already cleared wounds.
        if diving && stats.roost && self.vitals.active() {
            self.vitals.bleeding += body / 3.;
        }
        (impact, amount)
    }
}

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct CreatureStep;

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Decisions;

pub struct CreaturePlugin;
impl Plugin for CreaturePlugin {
    fn build(&self, app: &mut App) {
        // Take the initial HP snapshot before a strike on the first frame of
        // a visit. Resolve deaths before FixedLast persists the room's drops.
        app.add_observer(hearing::witness)
            .init_resource::<opponents::Population>()
            .add_message::<ghoul::Wave>()
            .add_message::<raider::Attack>()
            .add_message::<Ripple>()
            .add_message::<nest::Hatch>()
            .add_message::<necromancer::Conjuration>()
            .add_systems(FixedPreUpdate, (attach, turret::attach))
            .add_systems(FixedUpdate, spikes.before(crate::play::InteractStep))
            .add_systems(
                FixedPostUpdate,
                (
                    levitation::observe,
                    inhibitor::loose_units,
                    status::training.run_if(any_with_component::<Ailments>),
                )
                    .before(Decisions)
                    .in_set(CreatureStep),
            )
            .add_systems(
                FixedPostUpdate,
                (
                    alarms,
                    perceive.pipe(simulate).in_set(Decisions),
                    grip::ward_cleanup.run_if(any_with_component::<EnemyLift>),
                    grip::wall_damage.run_if(any_with_component::<grip::Thrown>),
                    blood_moon::fly_blades.run_if(any_with_component::<blood_moon::Blade>),
                    curse::advance.run_if(any_with_component::<curse::Glyph>),
                    quake::step.run_if(any_with_component::<quake::Quake>),
                    ghoul::heal.run_if(on_message::<ghoul::Wave>),
                    turret::move_turrets.run_if(any_with_component::<Turret>),
                    turret::update,
                    flight::droplets,
                    raider::advance_projectiles.run_if(any_with_component::<raider::Projectile>),
                    raider::resolve.run_if(on_message::<raider::Attack>),
                    nest::hatch.run_if(on_message::<nest::Hatch>),
                    necromancer::resolve_conjurations
                        .run_if(on_message::<necromancer::Conjuration>),
                )
                    .chain()
                    .in_set(CreatureStep),
            );
        #[cfg(feature = "client")]
        {
            speech::install(app);
            view::messages(app);
        }
    }
}

#[cfg(feature = "client")]
pub(crate) fn install_view(app: &mut App) {
    view::install(app);
    turret::install_view(app);
}

#[cfg(all(feature = "client", feature = "coop"))]
pub(crate) use {flight::Droplet, thunder::Gun as DeckGun};

type SpikeTarget<'a> = (
    Entity,
    &'a Prop,
    &'a Position,
    Option<&'a LowProfile>,
    Option<&'a Remains>,
    &'a mut Health,
    &'a mut Brain,
);

impl Brain {
    pub(crate) fn spike_contact(
        &mut self,
        room: &Room,
        stats: &Stats,
        position: Vec2,
        (center, size): (Vec2, Vec2),
        level: f32,
    ) -> Option<(f32, u8)> {
        let carried_up = self.ride.is_some() && position.y > self.previous.y;
        if !self.accepts_box()
            || self.velocity.y == 0. && !carried_up
            || stats.acttrap == 0
            || self.flight.is_some()
            || self.soaring()
        {
            return None;
        }
        let feet = center - Vec2::Y * size.y * 0.5;
        let hit = room.objects.iter().find_map(|spike| {
            let damage = crate::play::hazards::spike_damage(
                spike,
                feet,
                size.y,
                self.velocity.y,
                carried_up,
                stats.mass / 50.,
                level,
            )?;
            Some((damage, spike.hazard.as_ref()?.damage_type))
        })?;
        self.try_ram().then_some(hit)
    }
}

// Trap.step accepts any nonzero activateTrap. UnitTrap.control requires > 1;
// both small ground species can land on spikes but pass over a snare.
fn spikes(
    mut commands: Commands,
    room: Res<Room>,
    journey: Res<crate::play::Journey>,
    (pip, catalog): (Res<PipData>, Res<Catalog>),
    data: Res<CreatureData>,
    time: Res<Time<Fixed>>,
    mut creatures: Query<SpikeTarget, Without<Intangible>>,
) {
    if creatures.is_empty() || !room.objects.iter().any(|o| o.kind == Kind::Spikes) {
        return;
    }
    let level = journey.room_difficulty(&room, &pip);
    for (entity, prop, pos, low, remains, mut hp, mut brain) in &mut creatures {
        let obj = &room.objects[prop.0];
        if !obj.enabled {
            continue;
        }
        let species = &data.entries[&obj.id];
        let Some((center, size)) = obj.impact_bounds((pos, low), Some(&hp), remains) else {
            continue;
        };
        let Some((amount, kind)) =
            brain.spike_contact(&room, &species.stats, pos.0, (center, size), level)
        else {
            continue;
        };
        ImpactTarget {
            entity,
            prop: prop.0,
            center,
            health: &mut hp,
            brain: &mut brain,
            object: obj,
            species,
            weapons: (&pip, &catalog),
        }
        .damage(&mut commands, time.elapsed_secs_f64(), amount, kind, None);
    }
}

type NewProp<'a> = (
    Entity,
    &'a Prop,
    &'a mut Position,
    &'a mut Health,
    Option<&'a Brain>,
);

impl CreatureData {
    /// A hit through an open seam can wake a resident before the player
    /// enters. Construct its actual equipment, armor and locomotion once.
    pub(crate) fn resident(
        &self,
        room: &Room,
        obj: &crate::room::Object,
        position: &mut Position,
        hp: Health,
        highest_difficulty: bool,
    ) -> (Brain, Resistance) {
        let stats = &self.entries[&obj.id].stats;
        let feet = position.0 - Vec2::Y * obj.size[1] * 0.5;
        let veil = if stats.ghoul
            && let Some(veil) = veil::Veil::ambush_start(room, obj, feet)
        {
            veil
        } else {
            veil::Veil::new(obj, stats.rig)
        };
        let turn = obj.actor.as_ref().map_or(0, |a| a.facing);
        let mut facing = if turn != 0 {
            f32::from(turn.signum())
        } else if stats.fixed || fastrand::bool() {
            1.
        } else {
            -1.
        };
        let mut rotation = 0.;
        let anchor = if stats.rig == Rig::Msp {
            machine::spider_mount(room, &mut position.0, obj.size.into())
        } else if stats.rig == Rig::Transmitter {
            field::transmitter_mount(room, &mut position.0, obj, &mut facing, &mut rotation)
        } else if !veil.slime()
            && stats.slime
            && flight::ceiling(room, feet)
            && !room
                .tile(feet.x.floor() as i32, (feet.y - 10. / TILE).floor() as i32)
                .solid
        {
            Some(Anchor::Slime)
        } else {
            None
        };
        let field = match stats.rig {
            Rig::Spectre => Some(field::Field::Spectre { visible: false }),
            Rig::Transmitter => Some(field::Field::Transmitter { gain: 0. }),
            _ => None,
        };
        let mounted = stats.rig == Rig::Transmitter && anchor.is_some();
        let mut resistance = Resistance::new(stats);
        resistance.enabled &= !mounted;
        let level = level::Level::for_object(obj);
        let mut flight = stats
            .flying
            .then(|| flight::Flight::spawn(facing, stats, room, feet));
        if stats.rig == Rig::Necros
            && let Some(state) = &mut flight
        {
            state.direction = Vec2::ZERO;
        }
        let mut wings = wings::Wings::new(stats, highest_difficulty);
        let airborne = wings.is_some()
            && matches!(stats.rig, Rig::Encl | Rig::Merc | Rig::Alicorn)
            && ![-0.4, 0., 0.4].into_iter().any(|x| {
                let tile = room.tile(
                    (feet.x + obj.size[0] * x).floor() as i32,
                    (feet.y - 2. / TILE).floor() as i32,
                );
                tile.solid || tile.shelf || tile.slope != 0
            });
        if airborne && let Some(state) = &mut wings {
            state.start_airborne();
        }
        let hanging = flight
            .as_ref()
            .is_some_and(|f| f.phase == flight::Phase::Hanging);
        let frame = if mounted || veil.slime() {
            1 // UnitSlime.putLoc stops the mine on the second pose.
        } else if stats.slime {
            fastrand::usize(..self.entries[&obj.id].clips[&Clip::Stay].frames.len())
        } else {
            0
        };
        resistance.enabled &= !veil.slime() && !veil.underground();
        let rotation = if stats.rig == Rig::Roller {
            fastrand::f32() * std::f32::consts::TAU
        } else {
            rotation
        };
        let brain = Brain {
            // Unit.setPos calls setCel() before any alarm. With no
            // explicit report the initial waypoint is the unit's centre.
            target: position.0,
            previous: position.0,
            notice_delay: if stats.slime {
                veil::SLIME_WARMUP
            } else {
                notice_delay(obj)
            },
            field,
            level,
            armor: level::Armor::new(obj, stats, level),
            frame,
            veil,
            quiet: obj
                .actor
                .as_ref()
                .is_some_and(|a| a.ai == "quiet" || stats.rig == Rig::Necros && a.ai == "stay"),
            mobility: Mobility::new(stats.rig, obj.actor.as_ref().is_some_and(|a| a.hero == 1)),
            ultra: (stats.rig == Rig::Bossultra).then(|| Box::new(ultra::Ultra::new(obj))),
            drone: drone::Drone::spawn(stats),
            necr: (stats.rig == Rig::Bossnecr)
                .then(|| Box::new(necromancer::State::new(obj.triggered))),
            moon: (stats.rig == Rig::Bossalicorn)
                .then(|| Box::new(blood_moon::Moon::new(obj.triggered))),
            wings,
            pilot: obj
                .actor
                .as_ref()
                .and_then(|actor| actor.command_slot)
                .map(|slot| Box::new(enclave::Pilot::new(slot, &self.entries[&obj.id]))),
            power: ghoul::Power::new(
                stats.ghoul_power,
                obj.actor.as_ref().is_some_and(|a| a.hero == 1),
            ),
            combat: raider::Combat::new(stats, obj, facing),
            anchor,
            rotation,
            #[cfg(feature = "client")]
            turns: crate::motion::ControlHistory::new(rotation),
            emission: if anchor == Some(Anchor::Slime) {
                100
            } else {
                0
            },
            walk: if stats.rig == Rig::Spectre {
                stats.walk
            } else {
                level.walk()
                    * if stats.slime {
                        stats.walk * (0.85 + fastrand::f32() * 0.3)
                    } else if stats.roost || stats.rig == Rig::Spritebot {
                        stats.walk + fastrand::f32() * 2. - 1.
                    } else if stats.pony
                        || stats.rig.winged()
                        || stats.rig.robot_guard()
                        || matches!(
                            stats.rig,
                            Rig::Msp | Rig::Necros | Rig::Dron | Rig::Bossdron
                        )
                    {
                        stats.walk
                    } else {
                        stats.walk * (0.9 + fastrand::f32() * 0.2)
                    }
            },
            facing,
            flight,
            clip: if airborne
                || stats.flying
                    && !stats.rig.machine()
                    && !hanging
                    && !matches!(stats.rig, Rig::Necros | Rig::Spectre)
            {
                Clip::Fly
            } else {
                Clip::Stay
            },
            cursor: frame as f32,
            decision: if stats.rig == Rig::Thunderhead {
                20
            } else if stats.rig == Rig::Spritebot {
                fastrand::u8(5..55)
            } else if stats.rig == Rig::Fish || stats.rig == Rig::Normal && stats.flying {
                fastrand::u8(5..15)
            } else if stats.slime {
                fastrand::u8(1..=5)
            } else if matches!(stats.rig, Rig::Necros | Rig::Vortex) || field.is_some() {
                0
            } else {
                fastrand::u8(0..10)
            },
            noise_timer: 30,
            turn: 10,
            last_hp: hp.0,
            ..default()
        };
        (brain, resistance)
    }
}

fn attach(
    mut commands: Commands,
    room: Res<Room>,
    journey: Option<Res<crate::play::Journey>>,
    data: Res<CreatureData>,
    mut props: Query<NewProp, Added<Prop>>,
    vitals: Query<&Vitals, With<Player>>,
) {
    let highest_difficulty = vitals.iter().any(|v| v.difficulty == 4);
    let grace = arrival_grace(vitals.iter().any(|v| v.alicorn));
    for (entity, prop, mut position, mut hp, returning) in &mut props {
        let obj = &room.objects[prop.0];
        if obj.kind != Kind::Creature || !hp.alive() {
            continue;
        }
        let stats = &data.entries[&obj.id].stats;
        // Unit.postDie places a body. Never give it a living speaker, an
        // attack controller or a transition from positive health to zero.
        if returning.is_none() && obj.starts_dead() {
            hp.0 = 0.;
            let (mut brain, _) = data.resident(&room, obj, &mut position, *hp, highest_difficulty);
            let feet = Brain::feet_at(position.0, obj.size.into());
            if let Some(parts) =
                Death::Physical.body_parts(feet, &data.entries[&obj.id], &mut brain, 0.)
            {
                commands.entity(entity).insert((brain, parts));
            }
            continue;
        }
        if stats.rig == Rig::Thunderhead {
            let hull = thunder::Carrier::new(obj, &room);
            position.0 = hull.position(0.);
            commands.entity(entity).insert(hull);
            commands.write_message(nest::Hatch::Batteries(prop.0));
        } else if stats.rig == Rig::Ttur {
            commands.entity(entity).insert(thunder::Gun::new(obj));
        }
        #[cfg(feature = "client")]
        if stats.speech.is_some()
            && !(stats.rig.robot_guard()
                && obj.actor.as_ref().is_some_and(|actor| actor.ai == "quiet"))
        {
            commands.entity(entity).insert(speech::Speaker::new(hp.0));
        }
        if stats.rig == Rig::Alicorn && wings::Channel::active(&room, obj) {
            commands.entity(entity).insert(wings::Channel::default());
        }
        if stats.rig == Rig::Bossalicorn {
            commands.entity(entity).insert(blood_moon::Anchor);
        } else if stats.rig == Rig::Scythe {
            commands
                .entity(entity)
                .insert(blood_moon::Blade::spawn(&room, obj));
        }
        if returning.is_none() && stats.susceptible(obj) {
            commands.entity(entity).insert(Susceptible::default());
        }
        if stats.rig == Rig::Spectre {
            commands.entity(entity).insert(Intangible);
        }
        if stats.rig == Rig::Vortex {
            commands.entity(entity).insert(impact::Rotor::default());
        }
        // A direct return restores the existing brain, including a dig in
        // progress. Rebuild the contact filter on the new entity only.
        if let Some(brain) = returning {
            if brain.intangible() {
                commands.entity(entity).insert(Intangible);
            }
            if let Some(low) = brain.low_profile(stats) {
                commands.entity(entity).insert(low);
            }
            continue;
        }
        let (mut brain, resistance) =
            data.resident(&room, obj, &mut position, *hp, highest_difficulty);
        brain.notice_delay = brain.notice_delay.min(grace);
        if brain.veil.underground() {
            commands.entity(entity).insert(Intangible);
        }
        if let Some(journey) = journey.as_deref()
            && let Some(home) = journey.original_room(prop.0)
        {
            brain.teleport(position.0);
            brain.displaced(home, journey.scene.at);
        }
        commands.entity(entity).insert((resistance, brain));
    }
}

#[derive(bevy::ecs::query::QueryData)]
#[query_data(mutable)]
struct Creature {
    entity: Entity,
    prop: &'static Prop,
    pos: &'static mut Position,
    health: &'static mut Health,
    brain: &'static mut Brain,
    resistance: &'static mut Resistance,
    remains: Option<&'static mut Remains>,
    emergence: Option<&'static mut Emergence>,
    channel: Option<&'static mut wings::Channel>,
    blade: Option<&'static mut blood_moon::Blade>,
    rotor: Option<&'static mut impact::Rotor>,
    deck_gun: Option<&'static mut thunder::Gun>,
}

impl CreatureItem<'_, '_> {
    fn react_to_damage(
        &mut self,
        interact: &mut Interactions,
        players: &[AvatarItem],
        room: &Room,
        species: &Species,
        fell: bool,
    ) {
        // Unit.die defers the reward for a recoverable body. Keep last_hp
        // positive so removing it later can commit the final defeat once.
        let obj = &room.objects[self.prop.0];
        let journey = &mut interact.journey;
        if self.remains.as_ref().is_some_and(|r| r.reforming())
            || !self.brain.record_health_loss(
                *self.health,
                obj,
                &mut journey.campaign.write().triggers,
            )
        {
            return;
        }
        let commands = &mut interact.commands;
        let avatar = players
            .iter()
            .find(|p| *p.id == self.brain.reward_owner)
            .unwrap_or(&players[0]);
        let vitals = &avatar.vitals;
        let player_attack = !self.brain.killed_by_rival;
        if player_attack && obj.id == "bossraider" && self.brain.calls_backup(obj, self.health.0) {
            commands.write_message(nest::Hatch::Reinforce(crate::play::ReserveCall::Report(
                avatar.player.feet,
            )));
        }
        if !self.health.alive() {
            if player_attack && species.stats.rig == Rig::Alicorn {
                journey.land.alicorn_alarm = true;
            }
            // UnitSlime is a passive hazard (doop). Its death does not
            // shorten a fight with another enemy.
            if !species.stats.slime {
                journey.enemy_died(self.brain.quarry);
            }
            if let Some(track) = species
                .stats
                .combat_track
                .as_ref()
                .filter(|track| track.boss)
            {
                journey.scene.score.boss_defeated(track);
            }
            if species.stats.rig == Rig::Bossnecr {
                commands.write_message(necromancer::Conjuration::Dismiss(self.prop.0));
                commands.write_message(SpatialCue(Cue("unreal".into(), 1.), self.pos.0));
                #[cfg(feature = "client")]
                commands.write_message(view::Flash("necrblast", self.pos.0));
            }
            // UnitBossNecr.spawn clears the generated loot on its children.
            let loot_at = if fell {
                avatar.player.center(room)
            } else {
                self.pos.0
            };
            if obj.conjurer().is_none() {
                interact.rolls.actor(
                    commands,
                    (room, &interact.pip),
                    self.prop.0,
                    loot_at,
                    vitals,
                    journey,
                );
            }
            if species.stats.heal_bonus {
                crate::play::HealBonus::drop_at(commands, loot_at, vitals);
            }
            if species.stats.nest() {
                commands.write_message(nest::Hatch::Release(self.prop.0));
            } else if species.stats.id == "bloat3" {
                let feet = self.pos.0 - Vec2::Y * obj.size[1] * 0.5;
                commands.write_message(nest::Hatch::Split(self.prop.0, feet));
            }
            crate::play::creature_death(commands, &species.stats, obj, self.pos.0);
        }
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct Interactions<'w, 's> {
    targets: grip::Targets<'w, 's>,
    shelves: support::Shelves<'w, 's>,
    ghost_tiles: Query<'w, 's, &'static crate::play::summon::Ghost>,
    companion: crate::play::summon::Companion<'w, 's>,
    noises: Noises<'w>,
    journey: ResMut<'w, crate::play::Journey>,
    commands: Commands<'w, 's>,
    sounds: MessageWriter<'w, SpatialCue>,
    rolls: ResMut<'w, LootRolls>,
    time: Res<'w, Time<Fixed>>,
    throws: MessageReader<'w, 's, crate::play::TeleThrow>,
    #[cfg(feature = "client")]
    particles: MessageWriter<'w, view::StatusParticle>,
    catalog: Res<'w, Catalog>,
    pip: Res<'w, PipData>,
    story: Res<'w, crate::story::StoryState>,
}

impl<'w, 's> Interactions<'w, 's> {
    fn contact_resources(&mut self) -> (&mut Commands<'w, 's>, &Catalog, &PipData, f64) {
        (
            &mut self.commands,
            &self.catalog,
            &self.pip,
            self.time.elapsed_secs_f64(),
        )
    }
}

/// Collect the immutable targeting snapshot before any actor advances.
/// The pulse is piped directly to motion, never stored as a second clock.
fn perceive(
    mut players: Query<(
        &PlayerId,
        &Player,
        &mut Vitals,
        &mut Senses,
        &Inventory,
        &crate::play::Focus,
    )>,
    units: opponents::Units,
    mounts: opponents::Mounts,
    companion: crate::play::summon::Companion,
    mut population: ResMut<opponents::Population>,
    story: Res<crate::story::StoryState>,
    (room, data): (Res<Room>, Res<CreatureData>),
    (catalog, pip): (Res<Catalog>, Res<PipData>),
    time: Res<Time<Fixed>>,
    mut disturbances: MessageReader<Disturbance>,
) -> bool {
    let pulse = population.tick(time.delta_secs());
    for (&id, player, mut vitals, mut senses, bag, focus) in &mut players {
        senses.signature =
            Signature::from_gear(&vitals.bonuses, &Protection::equipped(bag, &catalog, &pip));
        senses.immune_limit = match vitals.difficulty {
            3 => Some(20),
            4 => Some(15),
            _ => None,
        };
        if pulse {
            senses.tick(player);
        }
        if story.for_actor(id).is_some_and(|s| s.defeat > 0.) || !vitals.active() {
            senses.clear_detection();
        }
        if pulse {
            senses.suspicion.retain(|id, meter| {
                meter.fade()
                    && id.is_some_and(|id| {
                        units.get(id).is_ok_and(|unit| unit.health.alive())
                            || mounts.get(id).is_ok_and(|(_, _, _, hp, _)| hp.alive())
                    })
            });
        }
        senses.notice_hit(&mut vitals);
        if focus.carried.is_some()
            || player.hovering().is_some()
            || (pulse && player.exertion.lifted)
        {
            senses.demask.expose(200.);
        }
        if let Some(speed) = player.audible_landing() {
            senses.noise = senses
                .noise
                .max(hearing::landing(speed / SPEED, player.exertion.run_noise));
        }
    }
    if pulse {
        population.collect(&room, &data, &units, &mounts);
        for (&id, _, vitals, ..) in &players {
            if let Some(target) = companion.target(&room, (id, vitals)) {
                population.add_companion(target);
            }
        }
    }
    for signal in disturbances.read() {
        if let Some((_, _, _, mut senses, ..)) = players.iter_mut().find(|p| *p.0 == signal.owner) {
            senses.noise = senses.noise.max(signal.noise);
            senses.demask.expose(signal.shine);
        }
    }
    pulse
}

#[derive(bevy::ecs::query::QueryData)]
#[query_data(mutable)]
struct Avatar {
    entity: Entity,
    id: &'static PlayerId,
    focus: &'static mut crate::play::Focus,
    aim: crate::play::LiftAim,
    player: &'static mut Player,
    vitals: &'static mut Vitals,
    senses: &'static mut Senses,
    bag: &'static mut Inventory,
}

impl AvatarItem<'_, '_> {
    fn perception<'a>(
        &'a mut self,
        journey: &'a mut crate::play::Journey,
        population: &'a mut opponents::Population,
    ) -> Perception<'a> {
        Perception {
            player: &self.player,
            bonuses: &self.vitals.bonuses,
            senses: &mut self.senses,
            population,
            journey,
        }
    }

    fn victim(&mut self) -> Victim<'_> {
        Victim {
            id: *self.id,
            player: &mut self.player,
            vitals: &mut self.vitals,
            senses: &mut self.senses,
            bag: &mut self.bag,
            focus: &mut self.focus,
        }
    }
}

impl CreatureItem<'_, '_> {
    fn motion_size(&self, obj: &crate::room::Object) -> Vec2 {
        self.remains
            .as_deref()
            .map_or_else(|| obj.size.into(), |body| body.size)
    }

    /// Resolve exits before processing contacts with terrain in this room.
    fn advance_motion(
        &mut self,
        body: Body,
        interact: &mut Interactions,
        players: &[AvatarItem],
        species: &Species,
        pulse: bool,
        patrol: bool,
    ) {
        let room = body.room;
        let obj = &room.objects[self.prop.0];
        let stats = &species.stats;
        let size = self.motion_size(obj);
        let dt = interact.time.delta_secs();
        let brain = &mut *self.brain;
        let thrown = brain.thrown;
        let door_force = self.remains.is_none().then(|| {
            let force = brain.door_force(stats, obj);
            if brain.following().is_some() {
                // A returning player needs a fresh local sighting. A teammate
                // who merely stayed in the room does not erase the trail.
                let returned = brain
                    .pursuing_player()
                    .is_some_and(|id| players.iter().any(|p| *p.id == id));
                if returned
                    || brain.tracking
                    || brain.rival.is_some()
                    || patrol && brain.investigating()
                    || body.lifted
                {
                    brain.stop_following();
                } else {
                    brain.advance_route(&body, stats, interact.journey.scene.at, dt, force);
                }
            }
            force
        });
        let incoming = brain.velocity;
        let falling = -incoming.y / SPEED;
        let (next, contacts) = if self.remains.is_some() {
            brain.move_body(stats, &body, dt, &mut interact.shelves)
        } else {
            let (mut next, contacts) = interact.shelves.advance(brain, stats, body, dt);
            if stats.rig == Rig::Roller {
                brain.roller_landing(falling);
            }
            // Navigation shrinks around the feet. The authored origin remains
            // unchanged for rendering and for the next fixed step.
            next = body.authored_center(next, size);
            if !brain.phasing() {
                for tile in &interact.ghost_tiles {
                    brain.ghost_tile(tile.0, self.pos.0, &mut next, size);
                }
            }
            (next, contacts)
        };
        self.pos.0 = next;
        let reforming = pulse
            && self.remains.as_deref_mut().is_some_and(|remains| {
                remains.step_revival(|cue| {
                    interact
                        .sounds
                        .write(SpatialCue(Cue(cue.into(), 1.), Brain::feet_at(next, size)));
                })
            });
        if self.leave(
            crossing::Approach {
                body,
                contacts: &contacts,
                thrown,
                dt,
            },
            interact,
            players,
            species,
            size,
        ) {
            return;
        }
        let brain = &mut *self.brain;
        let commands = &mut interact.commands;
        let sounds = &mut interact.sounds;
        if let Some(door_force) = door_force {
            if let Some(contact) = brain.door_contact(stats, &body, &contacts, next, door_force) {
                match contact {
                    DoorContact::Push(index) => {
                        commands.write_message(crate::play::Trigger::PushDoor(index));
                    }
                    DoorContact::Strike(hit) => doors::strike(commands, hit),
                }
            } else if let Some(cell) = contacts.side {
                brain.rush_impact(commands, stats.rig, &body, cell, incoming.x);
            }
            let struck_wall = brain.wall.is_some_and(|side| side.blocks(incoming.x));
            if matches!(stats.rig, Rig::Dron | Rig::Dront) && struck_wall && brain.velocity.x == 0.
            {
                brain.velocity.x = -incoming.x * 0.6;
            }
            if matches!(stats.rig, Rig::Vortex | Rig::Dron) {
                let audible_gain = || {
                    let player = &players[0].player;
                    let listener = player.feet + Vec2::Y * player.height(room) * 0.75;
                    let gain = ((1. - next.distance(listener) * TILE / 800.) * 2.).min(1.);
                    (gain > 0.).then_some(gain)
                };
                if pulse && let Some(volume) = audible_gain() {
                    let sound = if stats.rig == Rig::Dron {
                        "drone"
                    } else {
                        "vortex"
                    };
                    sounds.write(SpatialCue(Cue(sound.into(), volume), next));
                }
                if self.rotor.is_some()
                    && struck_wall
                    && brain.rotor_impact(commands, room, contacts.side, incoming.x)
                {
                    // Each actual blade rebound requests a new course, even at the same wall.
                    brain.decision = 0;
                    #[cfg(feature = "client")]
                    if let Some(volume) = audible_gain() {
                        let cuts = ["vortex_cut1", "vortex_cut2", "vortex_cut3"];
                        let volume = volume * 0.6;
                        sounds.write(SpatialCue(
                            Cue(cuts[fastrand::usize(..cuts.len())].into(), volume),
                            next,
                        ));
                    }
                    #[cfg(feature = "client")]
                    for _ in 0..fastrand::u8(3..=7) {
                        interact.particles.write(view::StatusParticle {
                            source: self.entity,
                            position: next + Vec2::X * incoming.x.signum() * size.x * 0.5,
                            name: "iskr_bul",
                        });
                    }
                }
            }
        }
        if pulse {
            brain.thrown = brain.thrown.saturating_sub(1);
        }
        if let Some(wall) = contacts.impact {
            ImpactTarget {
                entity: self.entity,
                prop: self.prop.0,
                center: next,
                health: &mut self.health,
                brain,
                object: &room.objects[self.prop.0],
                species,
                weapons: (&interact.pip, &interact.catalog),
            }
            .hit_wall(commands, interact.time.elapsed_secs_f64(), wall, size);
            if self.remains.is_none() {
                // A recoverable ghoul keeps its reward until the last revival.
                if !self.health.alive() && stats.resurrects {
                    return;
                }
                self.react_to_damage(interact, players, room, species, false);
                if !self.health.alive() {
                    return;
                }
            }
        }
        if let Some(remains) = self.remains.as_deref() {
            let brain = &mut *self.brain;
            let commands = &mut interact.commands;
            if pulse {
                brain.contact_immunity = brain.contact_immunity.saturating_sub(1);
            }
            if reforming {
                #[cfg(feature = "client")]
                if (2..20).contains(&remains.revival) {
                    let feet = Brain::feet_at(self.pos.0, size);
                    for _ in 0..3 {
                        interact.particles.write(view::StatusParticle {
                            source: self.entity,
                            position: feet
                                + vec2(
                                    (fastrand::f32() - 0.5) * size.x,
                                    fastrand::f32() * 10. / TILE,
                                ),
                            name: "die_spark",
                        });
                    }
                }
                if remains.try_rise(
                    room,
                    obj,
                    stats,
                    (&mut self.pos, &mut self.health, brain),
                    |hit| {
                        commands.write_message(hit);
                    },
                ) {
                    commands.entity(self.entity).remove::<Remains>();
                }
            }
            return;
        }
        interact.noises.movement(self, &body, stats, falling, pulse);
        if pulse {
            self.brain.animate(species, body.lifted);
        }
        #[cfg(feature = "client")]
        if let Some(step) = self.brain.footstep(
            stats,
            Brain::feet_at(next, size),
            players[0].player.feet,
            falling,
            pulse,
        ) {
            interact.commands.write_message(step);
        }
    }
}

fn simulate(
    In(pulse): In<bool>,
    mut interact: Interactions,
    (room, data): (Res<Room>, Res<CreatureData>),
    mut players: Query<Avatar>,
    mut population: ResMut<opponents::Population>,
    mut creatures: Query<Creature>,
    mut coord: Local<enclave::Coord>,
    mut carrier: Query<(Entity, &mut thunder::Carrier)>,
) {
    let mut players = players.iter_mut().collect::<smallvec::SmallVec<[_; 2]>>();
    if players.is_empty() {
        return;
    }
    // Only a solo cutscene pauses local AI. With company, let the remaining
    // actors drive the same targeting and contact rules.
    if players.len() > 1 {
        players.retain(|p| !interact.story.controls(*p.id));
    }
    // A living player supplies the listener and friendly controller
    // context when the host is down.
    players.sort_unstable_by_key(|p| (!p.vitals.active(), *p.id));
    let dt = interact.time.delta_secs();
    let control = !interact.story.controls(*players[0].id);
    if pulse {
        interact.targets.pending.clear();
        population.players.clear();
    }
    interact.targets.carried.clear();
    for (owner, player) in players.iter().enumerate() {
        if !player.vitals.active() {
            continue;
        }
        if let Some(body) = player.focus.carried {
            interact.targets.carried.push(grip::Held {
                body,
                owner,
                recoil: 0.,
            });
        }
        if pulse {
            let rect = player.player.rect(&room);
            population
                .players
                .push((player.entity, opponents::MeleeTarget::Player(rect)));
        }
    }
    interact
        .shelves
        .sample(&room, |id| interact.targets.holder(id).is_some());
    let inhibitor = inhibitor::Field::new(
        &room,
        players.iter().map(|p| (&*p.player, &*p.vitals)),
        pulse,
    );
    // Weapon.step closes one fifth of the gap per reference frame.
    let grip_weight = 1. - 0.8_f32.powf(dt * REFERENCE_HZ);
    if pulse && control {
        coord.step(
            (players[0].entity, interact.journey.scene.at),
            &creatures,
            &mut interact.commands,
        );
    }
    let commands = &mut interact.commands;
    for launch in interact.throws.read() {
        if let Ok(mut target) = creatures.get_mut(launch.entity) {
            let brain = &mut target.brain;
            brain.velocity += launch.impulse;
            brain.thrown = 45;
            brain.player_throw = Some(launch.owner);
            brain.ground = None;
            brain.slope = 0;
        }
    }
    let formation = carrier.single_mut().ok().and_then(|(entity, mut carrier)| {
        let mut hull = creatures.get_mut(entity).ok()?;
        Some(carrier.advance(
            &mut hull,
            &room,
            &mut players,
            commands,
            pulse,
            population.phase,
        ))
    });
    let release = |players: &mut [AvatarItem], holder: Option<usize>| {
        if let Some(owner) = holder {
            players[owner].focus.drop_carried();
        }
    };
    for mut creature in &mut creatures {
        let commands = &mut interact.commands;
        let obj = &room.objects[creature.prop.0];
        let mut holder = interact.targets.holder(creature.entity);
        let species = &data.entries[&obj.id];
        let stats = &species.stats;
        if pulse {
            creature.brain.demask.fade();
        }
        if stats.rig == Rig::Ttur
            && creature.brain.last_hp > 0.
            && !creature.health.alive()
            && let Ok((_, mut carrier)) = carrier.single_mut()
        {
            carrier.lost_gun();
        }
        if creature.collapse_step(commands, pulse, obj, species) {
            release(&mut players, holder);
            continue;
        }
        // Unit.udarBullet can counter each kicker even on a killing blow.
        if control && stats.retaliates {
            for avatar in &mut players {
                if avatar.vitals.active() && avatar.senses.take_counter(creature.entity) {
                    avatar.victim().contact(
                        interact.contact_resources(),
                        Contact::Retaliation,
                        (
                            &mut creature.brain,
                            species,
                            obj.actor.as_ref(),
                            creature.pos.0,
                        ),
                        &room,
                    );
                }
            }
        }
        creature.react_to_damage(&mut interact, &players, &room, species, false);
        let commands = &mut interact.commands;
        // Mounted guns can fire before the common movement pass.
        let offender = obj.offender(creature.prop.0);
        creature.brain.shooter_id = Some(offender);
        // These controllers return before the common movement pass. They
        // keep working through a short circuit, but still emit sparks.
        if pulse && matches!(stats.rig, Rig::Ttur | Rig::Transmitter) {
            creature
                .brain
                .tick_circuit(commands, creature.entity, creature.pos.0);
        }
        match stats.rig {
            Rig::Thunderhead => continue,
            Rig::Ttur => {
                if let Some(battle) = &formation {
                    battle.place_and_fire(
                        &mut creature,
                        species,
                        commands,
                        interact.journey.scene.at,
                        pulse,
                    );
                }
                continue;
            }
            Rig::Destr1 => {
                thunder::reactor(&mut creature, commands, pulse);
                continue;
            }
            _ => {}
        }
        let size = creature.motion_size(obj);
        let brain = &mut *creature.brain;
        let center = creature.pos.0;
        let feet = Brain::feet_at(center, size);
        brain.previous = center;
        let faction = stats.faction_for(obj);
        let group = Group::of(obj).expect("validated creature");
        brain.allegiance = Some(group);
        #[cfg(feature = "client")]
        if pulse {
            brain.turns.push(brain.rotation);
            let key = (brain.clip, brain.pose_frame(species) as u16);
            brain.poses.push(Some(key));
        }
        let remains = creature.remains.is_some();
        if !creature.health.alive() && !remains {
            if creature.emergence.is_some() {
                commands.entity(creature.entity).remove::<Emergence>();
            }
            release(&mut players, holder);
            continue;
        }
        if obj.enabled
            && inhibitor.slow(faction, center, &mut brain.slow_frames, &mut brain.velocity)
            && !stats.fixed
        {
            #[cfg(feature = "client")]
            interact
                .particles
                .write(view::StatusParticle::slow(creature.entity, center, size.y));
        }
        if let Some(timer) = &mut creature.emergence {
            if timer.finished(dt) {
                commands.entity(creature.entity).remove::<Emergence>();
            }
            if pulse && animation::bloat_wing_loop(&obj.id) {
                brain.select_animation(species, Clip::Fly);
            }
            continue;
        }
        if pulse && !remains {
            // Unit.run pauses only the initial grace period. Waking the
            // observer by damage or an alarm already cleared that timer.
            if obj.enabled && !obj.actor.as_ref().is_some_and(|actor| actor.no_agro) {
                brain.notice_delay = brain.notice_delay.saturating_sub(1);
            }
            brain.contact_immunity = brain.contact_immunity.saturating_sub(1);
            let resistance = &mut creature.resistance;
            let limit = holder.map(|i| stats.levit_max * players[i].vitals.lift_duration);
            resistance.tick(limit);
            if resistance.exhausted {
                release(&mut players, holder.take());
            }
        }
        let (grip_center, stance) = if remains {
            (center, size)
        } else {
            obj.stance_bounds(center, brain.low_profile(stats).as_ref())
        };
        let mut body = Body {
            lifted: holder.is_some(),
            room: &room,
            feet,
            size,
            wet: room.swimming_at(feet, stance.y),
        };
        if let Some(index) = holder {
            let caster = &players[index];
            brain.ground = None;
            brain.slope = 0;
            let target = caster.aim.point().unwrap_or(grip_center);
            // Unit.forces combines lift and immersion, each retaining 0.8.
            let drag = if body.wet { 0.8 * 0.8 } else { 0.8 };
            caster.focus.guide.carry(
                &mut brain.velocity,
                target - grip_center,
                dt * REFERENCE_HZ,
                drag,
            );
        }
        brain.check_mount(&room, &mut creature.resistance);
        let environment_hit = |commands: &mut Commands, damage| {
            crate::play::Periodic::Environment.damage(
                commands,
                creature.entity,
                center,
                damage,
                100,
            );
        };
        let enabled = obj.enabled && control;
        if brain.veil.slime() {
            if !enabled
                || !players
                    .iter()
                    .any(|p| p.vitals.active() && brain.stepped_on(&body, &p.player))
            {
                continue;
            }
            crate::play::creature_cloud(
                commands,
                feet + Vec2::Y * (3. / TILE),
                stats.damage * brain.level.contact() * 0.8,
                200. / TILE,
                stats.contact,
                20,
            );
            environment_hit(commands, creature.health.0 * 2.);
            continue;
        }
        let buried = brain.veil.underground();
        let exposed = !buried && brain.field.is_none();
        if exposed {
            brain.water_contact(commands, &body, stance.y, stats.mass / 50., !remains, pulse);
        }
        if pulse && !remains && stats.nest() && room.lost_support(feet - Vec2::Y / TILE, size.x) {
            environment_hit(commands, creature.health.0 * 2.);
            continue;
        }
        let burn_tick = exposed
            && pulse
            && brain.ailments.tick(
                commands,
                creature.entity,
                center,
                (feet, stance.y),
                body.wet,
                &interact.pip,
            );
        if remains {
            creature.advance_motion(body, &mut interact, &players, species, pulse, false);
            continue;
        }
        let scan = pulse.then(|| {
            let observer = body.observer(
                stats,
                brain.look_direction(),
                brain.level,
                brain.notice_delay,
            );
            (body.room, observer)
        });
        let (index, relation) = population.choose(
            brain,
            (creature.entity, group),
            &mut players,
            obj.is_boss(),
            scan,
            |id| interact.companion.owner(id),
        );
        let pacified = relation == Relation::Neutral;
        let can_act = enabled && players[index].vitals.active();
        if let Some(field) = brain.field {
            if pulse && !pacified && can_act {
                brain.field_step(
                    &mut players,
                    index,
                    &body,
                    species,
                    creature.entity,
                    &mut interact,
                );
            }
            match field {
                field::Field::Spectre { .. } => creature.pos.0 += brain.velocity * dt,
                field::Field::Transmitter { .. } if brain.anchor.is_some() => {
                    brain.velocity = Vec2::ZERO
                }
                field::Field::Transmitter { .. } => {
                    creature.pos.0 = interact.shelves.advance(brain, stats, body, dt).0;
                    if pulse {
                        brain.thrown = brain.thrown.saturating_sub(1);
                    }
                }
            }
            continue;
        }
        let holder_entity = holder.map(|i| players[i].entity);
        let avatar = &mut players[index];
        if buried {
            if pulse && !pacified && enabled {
                brain.ambush(
                    &body,
                    (stats.observ, stats.combat_track.as_ref()),
                    &mut avatar.perception(&mut interact.journey, &mut population),
                );
                if !brain.veil.underground() {
                    creature.resistance.enabled = stats.levit;
                    commands.entity(creature.entity).remove::<Intangible>();
                }
            }
            continue;
        }
        #[cfg(feature = "client")]
        let was_stunned = brain.stun > 0;
        if pulse
            && stats.roost
            && let Some(flight) = &mut brain.flight
        {
            flight.wounded = creature.health.0 < obj.full_health();
        }
        let was_low = brain.combat.crouched;
        if pulse && stats.rig == Rig::Alicorn {
            // UnitAlicorn unsits on open ground. Only duck into a gap
            // that actually fits a crouched body, irrespective of aggro.
            let low = vec2(size.x, stats.sit_y / TILE);
            let ahead = feet + Vec2::X * brain.facing * (2. / TILE);
            if brain.ground.is_some()
                && brain.wall_ahead()
                && !room.clear_for(ahead, size)
                && room.clear_for(ahead, low)
            {
                brain.combat.crouched = true;
                brain.wall = None;
            } else if was_low && room.clear_for(feet, size) {
                brain.combat.crouched = false;
            }
        }
        if pulse && let Some(channel) = &mut creature.channel {
            if obj.holds_barrier(creature.health.0) {
                channel.pulse(creature.entity, brain.mount_anchor(species, feet), commands);
            } else {
                commands.write_message(crate::play::Trigger::ReleaseBarrier(creature.prop.0));
                commands.entity(creature.entity).remove::<wings::Channel>();
                creature.channel = None;
            }
        }
        // A truce with the player still permits combat against other factions.
        let patrol = pacified && !population.has_rival(group, brain);
        let friendly = patrol || relation == Relation::Allied;
        let channeling = creature.channel.is_some();
        let active = can_act && !channeling;
        let combat = active && !friendly;
        if combat && let Some(blade) = &mut creature.blade {
            blade.advance_orbit(dt);
        }
        if pulse && active && stats.rig == Rig::Roller && body.wet {
            // UnitRoller dies only when the upper water probe is submerged.
            // Keep the normal death callback, including the plasma discharge.
            environment_hit(commands, creature.health.0);
            continue;
        }
        let stun_resets_order = stats.stun_resets_order();
        let mut decay_shock = stun_resets_order || combat;
        if pulse {
            brain.advance_look();
        }
        if stats.floating_weapon {
            brain.follow_grip(species, feet, grip_weight);
        }
        // Controllers advance once per decision. Grip, orbit and surface
        // contact keep the physics cadence between decisions.
        let mut attacking = false;
        if pulse {
            let manages_weapon = stats.pony
                || stats.rig.winged()
                || stats.rig == Rig::Bossnecr
                || brain.drone.is_some();
            let scripted = !channeling && (manages_weapon || stats.rig == Rig::Hellhound);
            let casts =
                stats.ghoul || !friendly && matches!(stats.rig, Rig::Bossalicorn | Rig::Alicorn);
            let pet = if scripted || casts {
                interact.companion.aim(&room, (*avatar.id, &avatar.vitals))
            } else {
                None
            };
            let mut direct_contact = false;
            if scripted {
                let mut context = raider::Context {
                    source: creature.prop.0,
                    catalog: &interact.catalog,
                    actor: &avatar.player,
                    id: *avatar.id,
                    pet,
                    vitals: &avatar.vitals,
                    targets: &mut interact.targets,
                    senses: &mut avatar.senses,
                    population: &mut population,
                    journey: &mut interact.journey,
                    content: &interact.pip,
                    commands,
                    enabled,
                };
                let defending = stats.raider()
                    && obj.actor.as_ref().is_some_and(|actor| {
                        actor.player_guard
                            && actor.equipped.is_some()
                            && !actor.no_agro
                            && actor.ai != "quiet"
                    });
                if let Some(mut drone) = brain.drone.take() {
                    if relation != Relation::Allied && active {
                        direct_contact = drone.step(
                            brain,
                            species,
                            &body,
                            &mut context,
                            creature.health.0,
                            pacified,
                        );
                    }
                    brain.drone = Some(drone);
                } else if friendly && !defending {
                    brain.peaceful_patrol(stats, &body, obj, enabled);
                } else if stats.rig == Rig::Hellhound {
                    direct_contact = active && brain.hound(species, &body, &mut context, obj);
                } else if brain.pilot.is_some() {
                    direct_contact =
                        active && brain.commander(species, &body, &mut context, &coord);
                } else if stats.rig == Rig::Bossnecr {
                    let shadow = brain.in_shadow();
                    if brain.necr_step(species, &body, &mut context, creature.entity) {
                        // UnitBossNecr sets healHp before applying the campaign multiplier.
                        let full = obj.full_health();
                        let heal = full * 0.1 / brain.level.boss_factor();
                        creature.health.0 = (creature.health.0 + heal).min(full);
                        brain.last_hp = creature.health.0;
                    }
                    if brain.in_shadow() != shadow {
                        creature.resistance.enabled = shadow;
                        if shadow {
                            commands.entity(creature.entity).remove::<Intangible>();
                        } else {
                            commands.entity(creature.entity).insert(Intangible);
                            if let Some(id) = holder_entity {
                                commands
                                    .entity(id)
                                    .entry::<crate::play::Focus>()
                                    .and_modify(|mut focus| focus.drop_carried());
                                body.lifted = false;
                            }
                        }
                    }
                } else if stats.rig == Rig::Bossraider {
                    // The chief advances its clocks even before the arena opens.
                    decay_shock = true;
                    direct_contact = brain.chief(stats, obj, &body, &mut context);
                } else {
                    direct_contact = brain.raider(species, obj, &body, &mut context);
                    if stats.rig.winged() && context.active() {
                        if brain.decision % 10 == 1 && brain.phasing() {
                            brain
                                .materialize(&body, interact.ghost_tiles.iter().map(|tile| tile.0));
                        }
                        direct_contact |=
                            brain.wing_step(species, &body, &mut context, creature.entity);
                    }
                }
                if stats.rig == Rig::Zebra {
                    brain.reveal_zebra(&body, &avatar.player, &avatar.vitals.bonuses);
                }
            }

            if was_low != brain.combat.crouched {
                let mut entity = commands.entity(creature.entity);
                if let Some(low) = brain.low_profile(stats) {
                    entity.insert(low);
                } else {
                    entity.remove::<LowProfile>();
                }
            }
            let on_watch = stats.rig.robot_guard() && !brain.guard.attacking();
            // None delegates movement and contact to the general controller.
            let contact = if stats.rig == Rig::Bossnecr {
                Some(false)
            } else if patrol && active {
                // The general controller can move while pacified. Scripted
                // attackers either patrolled above or stay in place.
                (scripted || stats.fixed || stats.nest() || stats.rig == Rig::Bossultra)
                    .then_some(false)
            } else if patrol || (!active || friendly && !stats.pony) && stats.rig != Rig::Bossultra
            {
                brain.pause_control();
                Some(false)
            } else if stats.nest() {
                let awake = brain.tend_nest(
                    stats,
                    &body,
                    &mut avatar.perception(&mut interact.journey, &mut population),
                );
                if let Some(request) = obj.nest_tick(creature.prop.0, awake, creature.health.0) {
                    commands.write_message(request);
                }
                Some(brain.tracking)
            } else if let Some(blade) = &mut creature.blade {
                Some(blade.step(brain, &body, avatar.player.feet))
            } else if casts {
                let mut battle = grip::Battle {
                    source: creature.entity,
                    index: creature.prop.0,
                    avatar: avatar.entity,
                    pet,
                    player: &mut avatar.player,
                    vitals: &avatar.vitals,
                    journey: &mut interact.journey,
                    commands,
                    targets: &mut interact.targets,
                    faction,
                    control_locked: !control,
                };
                if stats.ghoul {
                    brain.ghoul_step(
                        &body,
                        species,
                        &mut battle,
                        &mut avatar.senses,
                        &mut population,
                    )
                } else if stats.rig == Rig::Alicorn {
                    if !pacified && brain.rival.is_none() {
                        brain.alicorn_lift(&body, stats, &mut battle);
                    }
                    Some(direct_contact)
                } else {
                    let attack = brain.moon_step(&body, species, &mut battle);
                    if let Some(destination) = attack.destination {
                        creature.pos.0 = destination;
                        brain.previous = destination;
                        brain.finish_shock(decay_shock, burn_tick);
                        brain.animate(species, false);
                        continue;
                    }
                    Some(attack.contact)
                }
            } else if stats.rig == Rig::Bossultra {
                Some(if active {
                    let target = player_target(&room, &avatar.player);
                    brain.ultra_step(
                        &body,
                        species,
                        (creature.entity, creature.health.0),
                        target,
                        &mut interact.journey,
                        commands,
                    )
                } else {
                    brain.velocity = Vec2::ZERO;
                    false
                })
            } else {
                scripted.then_some(direct_contact)
            };
            attacking = contact.unwrap_or_else(|| {
                let mut view = avatar.perception(&mut interact.journey, &mut population);
                brain.decide(species, &body, &mut view) && !patrol
            });
            // Keep contacts from all intervening physics substeps for one decision.
            brain.jump_blocked = false;
            brain.remember_player();
            if on_watch && brain.tracking && brain.rival.is_none() && brain.guard.attacking() {
                // UnitAIRobot.budilo gives friendly machines an exact location.
                // Friendly alarms do not recursively release another guard patrol.
                commands.write_message(Alarm::robot_from(feet, 500., brain.target, group));
                commands.write_message(crate::play::Trigger::Apply(
                    crate::room::Effect::ActivateCells,
                ));
            }
            if combat {
                if !pacified
                    && brain.rival.is_none()
                    && matches!(stats.rig, Rig::Eqd | Rig::Alicorn)
                    && let Some(destination) = brain.blink(&body, &avatar.player)
                {
                    release(&mut players, holder);
                    #[cfg(feature = "client")]
                    warp_effects(commands, creature.entity, center, destination);
                    creature.pos.0 = destination;
                    brain.finish_shock(decay_shock, burn_tick);
                    continue;
                }
                if stats.rig == Rig::Msp
                    && brain.spider_triggered(&body, &avatar.player, &population)
                {
                    crate::play::support_hit(
                        commands,
                        creature.entity,
                        center,
                        creature.health.0 * 2.,
                        100,
                    );
                }
                if !species.projectiles.is_empty()
                    && !manages_weapon
                    && !stats.ghoul
                    && !matches!(stats.rig, Rig::Bossultra | Rig::Bossalicorn)
                {
                    brain.secrete(
                        species,
                        &body,
                        interact.journey.scene.at,
                        commands,
                        crate::progression::world_level(avatar.vitals.progress.level),
                    );
                }
            }
        }
        // Unit.sit updates the attack bounds as soon as the pose changes.
        // Keep the sprite origin fixed, but use the same feet and height
        // for a bite, its feedback and the following movement step.
        body.size = brain.stance_size(stats, size);
        let attack_center = body.center();
        if pulse
            && active
            && let Some(slime) = SlimeSurface::touch(
                &population.surfaces,
                brain,
                stats,
                group,
                attack_center,
                body.size * 0.5,
            )
        {
            slime.hit(commands, creature.entity, attack_center, body.size * 0.5);
        }
        let departing = pulse
            && !body.lifted
            && brain.stun == 0
            && creature.rotor.as_mut().is_some_and(|rotor| {
                rotor.steer(
                    creature.prop.0,
                    attack_center,
                    size.x,
                    &population.rotors,
                    stats.acceleration * SPEED / 10.,
                    &mut brain.velocity,
                )
            });
        // Slime touches all exposed players on every physics step. A bite
        // resolves exactly one target chosen by this decision.
        let bite = attacking && !departing && !stats.slime && brain.can_make_contact(stats);
        let mut connected = false;
        let mut recipients: &mut [AvatarItem] = &mut [];
        if bite {
            let rival = brain
                .rival
                .and_then(|id| population.get(id).map(|target| (id, target)));
            if let Some(target) = rival.filter(|(_, target)| target.group != Group::Companions) {
                connected =
                    brain.hit_rival(offender, target, stats, obj, &body, &interact.pip, commands);
            } else if brain.aimed_at_pet || rival.is_some() {
                let (damage, kind) = brain.body_attack(stats, obj.actor.as_ref(), &interact.pip);
                interact.companion.contact(
                    &room,
                    (*avatar.id, &mut avatar.vitals),
                    attack_center,
                    body.size * 0.5,
                    kind,
                    |vx| {
                        connected = true;
                        damage * brain.contact_force(stats, Contact::Body, vx)
                    },
                );
                if connected {
                    brain.after_body_contact(stats.rig);
                }
            } else if control && !pacified {
                recipients = std::slice::from_mut(avatar);
            }
        } else if stats.slime && active && brain.can_make_contact(stats) {
            recipients = &mut players;
        }
        for victim in recipients {
            if !victim.vitals.active()
                || stats.slime && victim.player.in_cover()
                || !victim.senses.touch(&body, &victim.player)
            {
                continue;
            }
            connected |= victim.victim().contact(
                interact.contact_resources(),
                creature
                    .blade
                    .as_ref()
                    .map_or(Contact::Body, |b| Contact::Blade(b.scale)),
                (brain, species, obj.actor.as_ref(), attack_center),
                &room,
            );
        }
        if connected && let Some(rotor) = &mut creature.rotor {
            let facing = brain.facing;
            rotor.cut(&mut brain.velocity, facing, stats.run * SPEED);
        }
        if bite && let Some(power) = &mut brain.power {
            power.after_attack(connected);
        }
        if pulse {
            brain.finish_shock(decay_shock, burn_tick);
            if stun_resets_order {
                brain.stun = brain.stun.saturating_sub(1);
            }
            let machine = stats.rig.machine();
            if machine {
                brain.tick_circuit(&mut interact.commands, creature.entity, center);
            }
            #[cfg(feature = "client")]
            if was_stunned && !machine && brain.stun.is_multiple_of(10) {
                interact.particles.write(view::StatusParticle {
                    source: creature.entity,
                    position: center + Vec2::Y * (size.y * 0.25),
                    name: "stun",
                });
            }
        }
        // The apparition travels through terrain and orbiting blades
        // sample the new boss position only after all actors have moved.
        if creature.blade.is_some() || stats.fixed || brain.anchor.is_some() {
            if creature.blade.is_none() {
                brain.velocity = Vec2::ZERO;
            }
            if pulse {
                brain.animate(species, false);
            }
            continue;
        }
        // Non-material flyers cross interior tiles but stay inside the room.
        if matches!(stats.rig, Rig::Bossdron | Rig::Necros) {
            creature.pos.0 = brain.cross_terrain(&room, center, size, dt);
            if pulse && stats.rig == Rig::Necros {
                brain.animate(species, body.lifted);
            }
            continue;
        }
        creature.advance_motion(body, &mut interact, &players, species, pulse, patrol);
    }
    if pulse {
        for held in interact.targets.carried.iter().filter(|h| h.recoil > 0.) {
            players[held.owner].vitals.guard_recoil(held.recoil);
        }
    }
}

#[cfg(feature = "client")]
pub(crate) mod view;

#[cfg(test)]
#[path = "../tests/unit/creature.rs"]
pub(crate) mod tests;
