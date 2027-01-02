//! Room data shared by the XML importer and the game. Runtime behavior lives in room.rs.
use serde::{Deserialize, Serialize};
use std::num::NonZeroU16;

pub const TILE: f32 = 40.0;

/// Location.colorFilter multiplies sRGB before applying light to the scene.
pub(crate) fn tint(name: &str) -> [f64; 3] {
    match name {
        "green" => [0.8, 1.16, 0.8],
        "red" => [1.1, 0.9, 0.7],
        "fire" => [1.1, 0.7, 0.5],
        "lab" => [0.9, 1.1, 0.7],
        "black" => [0.5, 0.6, 0.7],
        "blue" => [0.8, 0.8, 1.16],
        "sky" => [0.85, 1.12, 1.12],
        "yellow" => [1.25, 1.2, 0.9],
        "purple" => [1.08, 0.8, 1.12],
        "pink" => [1.1, 0.9, 1.0],
        "blood" => [1.08, 0.6, 0.6],
        "blood2" => [1.0, 0.1, 0.1],
        "dark" => [0.0, 0.0, 0.0],
        "mf" => [0.5, 0.5, 1.08],
        _ => [1.; 3],
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Tile {
    pub solid: bool,
    /// Light absorption per ray sample. A closed door can transmit light.
    pub opacity: f32,
    pub broken: bool,
    pub slope: i8,
    pub hp: f32,
    pub threshold: f32,
    pub cut: u8,
    pub shelf: bool,
    pub ladder: i8,
    pub water: bool,
    /// A recessed backdrop. Both foot probes must find one to enter cover.
    pub cover: bool,
    /// A wall or floor marked by Area at map load, independent of remaining HP.
    pub fake: bool,
    pub mat: u8,
    /// One-based object index. Door cells keep their own HP like walls.
    pub door: Option<NonZeroU16>,
    /// One-based area index, shared with the switch and saved enabled bit.
    pub lift: Option<NonZeroU16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Spawn,
    EnemySpawn,
    Passage,
    StageGate,
    Backtrack,
    NextStage,
    Trial,
    Map,
    Area,
    Door,
    Button,
    Container,
    Movable,
    Terminal,
    Station,
    Creature,
    Checkpoint,
    Spikes,
    Snare,
    Fixture,
    Npc,
    Platform,
    Mine,
    Training,
    Captive,
    Bonus,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    Noise,
    Link,
    Burst,
    Beam,
    Plate,
    Pulse,
    Charge,
    /// A laser that sends its group command without alerting robots.
    ControlBeam,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Device {
    pub kind: DeviceKind,
    pub faction: i32,
    pub skill: String,
    pub difficulty: f32,
    // Native saves keep the partial magazine in the placement's outcome.
    #[serde(skip)]
    pub fired: u32,
    #[serde(skip)]
    pub rank: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Reinforcement {
    pub family: String,
    /// The quota is shared by all entry points in a room.
    pub limit: u16,
    pub tile_chance: f32,
    pub enemy: u8,
    // Filled when an expedition template becomes an actual location.
    #[serde(skip)]
    pub biome: u8,
    #[serde(skip)]
    pub ranger_rank: u8,
    pub difficulty: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TerrainEffect {
    pub radius: f32,
    pub damage: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Pulse {
    pub period: NonZeroU16,
    pub phase: u16,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct Hazard {
    pub pulse: Option<Pulse>,
    pub damage: f32,
    pub damage_type: u8,
    pub side: u8,
    pub radius: f32,
    pub delay: f32,
    /// Mine.putLoc derives allegiance from the rolled room population.
    #[serde(skip)]
    pub robot_mine: bool,
}

/// In rising priority when several objects overlap the player's feet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CoverKind {
    Recess,
    Edge,
    Center,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurretSweep {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AreaGroup {
    #[serde(rename = "en")]
    Necromancer,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum AreaVisual {
    #[serde(rename = "lift")]
    Lift,
    #[serde(rename = "Port")]
    Portal,
    Necr,
    #[serde(rename = "jmp")]
    Jump,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum AreaEmitter {
    Lift,
    PurpleSpark,
    Flame,
    DieSpark,
    Poison,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum SwitchLink {
    Toggle(Vec<usize>),
    Open(Vec<usize>),
    Call(Vec<usize>),
    /// A caster sustains these doors until its concentration breaks.
    Barrier(Vec<usize>),
}

/// Progress belongs to the individual mechanism. A trap and the lock
/// underneath it have independent rolls, even on the same object.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedAttempts(pub(super) u16);

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct Lock {
    pub level: i32,
    /// The rolled level survives opening or jamming the lock.
    pub initial: u8,
    pub mastery: u8,
    pub kind: u8,
    pub base: f32,
    pub chance: f32,
    pub low: f32,
    pub difficulty: f32,
    pub boost: bool,
    pub health: f32,
    /// Remaining terminal attempts or discharge stages, not a failure count.
    pub attempts: i32,
    #[serde(skip)]
    pub failures: FailedAttempts,
    pub no_block: bool,
    pub no_bypass: bool,
}

/// An extra interaction before the lock. The room pack carries the authoring
/// rule only. A visit rolls it once and keeps the result after deactivation.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Trap {
    pub base: u8,
    pub fixed: bool,
    pub chance: Option<f32>,
    pub difficulty: f32,
    pub alarm_chance: f32,
    #[serde(skip)]
    pub initial: u8,
    #[serde(skip)]
    pub level: u8,
    #[serde(skip)]
    pub alarm: bool,
    #[serde(skip)]
    pub damage: f32,
    #[serde(skip)]
    pub failures: FailedAttempts,
}
