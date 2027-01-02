//! Compiled Pip-Buck layout and presentation metadata. Runtime identity and
//! ownership live in Catalog and Inventory, independently of localized labels.
use crate::{
    catalog::{Definition, Kind},
    room::TILE,
};
use bevy::prelude::Resource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BestiaryKind {
    Section,
    Group,
    Species,
}

#[derive(Serialize, Deserialize)]
pub struct BestiaryEntry {
    pub id: String,
    pub kind: BestiaryKind,
    pub icon: Option<BestiaryIcon>,
    pub step: u16,
    pub facts: Vec<BestiaryFact>,
}

#[derive(Serialize, Deserialize)]
pub struct BestiaryIcon {
    pub path: String,
    pub origin: [f32; 2],
    pub size: [f32; 2],
}

/// Values refer to a species before level, difficulty, and individual rolls.
#[derive(Serialize, Deserialize)]
pub enum BestiaryFact {
    Health(u32),
    Skin(u32),
    Armor {
        magic: bool,
        value: u32,
        coverage: u16,
    },
    Attack {
        ranged: bool,
        kind: u8,
        damage: u32,
    },
    Weapon {
        id: String,
        damage: f32,
    },
    Dodge(i16),
    Observation(i16),
    Accuracy(u16),
    Resistance {
        kind: u8,
        percent: i16,
    },
}

#[derive(Serialize, Deserialize, Resource, Default)]
pub struct TitleData {
    pub layout: BTreeMap<String, [f32; 4]>,
    pub fields: BTreeMap<String, Field>,
}

pub type PipData = crate::content::Table<PipTable>;

#[derive(Default, Serialize, Deserialize)]
pub struct PipTable {
    /// Ordered sections, families and species. Discoveries belong to the player.
    pub bestiary: Vec<BestiaryEntry>,
    /// Invent.nextItem follows source order, independent of inventory sorting.
    pub quick_items: Vec<QuickItem>,
    pub loot_pools: BTreeMap<String, LootPools>,
    /// Defeat rolls use a shared fixed table and area-specific levelled groups.
    pub resident_items: LootPools,
    pub resident_loot: BTreeMap<String, Vec<DropRoll>>,
    /// All loose items, including encounter gear, variants and non-discardable rewards.
    pub pickup_sizes: BTreeMap<String, [f32; 2]>,
    pub progression: crate::progression::GrowthData,
    pub carried: Vec<(String, crate::progression::Curve)>,
    pub quests: Vec<Quest>,
    pub recipes: Vec<Recipe>,
    pub vendors: Vec<VendorOffer>,
    pub clinic_parts: BTreeMap<String, Vec<(String, u32)>>,
    pub destinations: Vec<Destination>,
    /// Items with additional use rules. Ordinary healing is on the entry itself.
    pub consumables: BTreeMap<String, Consumable>,
    pub timed_effects: BTreeMap<String, TimedEffect>,
    pub layout: BTreeMap<String, [f32; 4]>,
    pub fields: BTreeMap<String, Field>,
    pub entries: BTreeMap<Kind, BTreeMap<String, Entry>>,
    pub armor: BTreeMap<String, Vec<ArmorSpec>>,
    pub previews: BTreeMap<(String, u16), Preview>,
    pub floor: BTreeMap<String, [f32; 2]>,
    /// Counterclockwise, relative to the center of each floor sprite.
    pub loot_shapes: BTreeMap<String, Vec<[f32; 2]>>,
    /// Box.bulChance is shared by all placements of one object prototype.
    pub bullet_shields: BTreeMap<String, f32>,
    pub swings: BTreeMap<String, Vec<SwingSpec>>,
    pub ranged: BTreeMap<String, Vec<RangedSpec>>,
    pub weapon_loops: BTreeMap<String, WeaponLoop>,
    pub spells: BTreeMap<String, SpellSpec>,
    pub toss: BTreeMap<String, TossSpec>,
    pub sats: BTreeMap<String, Vec<SatsSpec>>,
    pub targets: BTreeMap<String, CombatTarget>,
    pub held: BTreeMap<(String, u16), Model>,
    pub physiology: Physiology,
}

/// Shared by manual fire, melee and S.A.T.S. Creature and turret AI
/// already have their own combat statistics. Passive mechanisms do not.
#[derive(Serialize, Deserialize)]
pub struct CombatTarget {
    pub dexterity: f32,
    pub traits: Vec<String>,
    pub mechanism: Option<MechanismDefense>,
}

#[derive(Serialize, Deserialize)]
pub struct MechanismDefense {
    pub fire: f32,
    pub cryo: f32,
    pub spark: f32,
    pub emp: f32,
}

impl MechanismDefense {
    pub fn multiplier(&self, kind: u8) -> f32 {
        match kind {
            3 => self.fire,
            8 => self.emp,
            9 => self.spark,
            11 => self.cryo,
            // Unit.getXmlParam excludes venom, poison, bleeding and necromancy.
            7 | 12 | 13 | 16 => 0.,
            _ => 1.,
        }
    }
}

/// Source millisecond markers shared by weapons using the same preparation WAV.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct WeaponLoop {
    /// Zero disables looping, while t2 still marks the release.
    pub t1: u32,
    pub t2: u32,
}

#[derive(Serialize, Deserialize)]
pub struct Destination {
    pub id: String,
    pub base: bool,
    pub revisit: bool,
    pub recommended: u32,
    pub floors: bool,
    /// LandAct.fin. A missing tag is distinct from a route available
    /// during both preparations (0).
    pub finale: Option<u8>,
}

#[derive(Serialize, Deserialize)]
pub struct VendorOffer {
    pub vendor: String,
    pub kind: Kind,
    pub id: String,
    pub variant: u8,
    /// Vendor.refill uses the fractional source quantity, unlike Item.kol.
    pub count: f64,
    pub price: f64,
    pub level: u32,
    pub barter: u8,
    pub trigger: String,
    pub used: bool,
    pub refill: bool,
    pub fixed: bool,
    pub group: String,
    pub weight: f32,
    pub min_difficulty: f32,
    pub limited_weight: bool,
}

#[derive(Serialize, Deserialize)]
pub struct QuickItem {
    pub id: String,
    pub art: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CraftStation {
    Stove,
    Lab,
    #[serde(rename = "work")]
    Workbench,
    #[serde(rename = "expl")]
    Explosives,
    #[serde(rename = "mworkbench")]
    PortableRepair,
}

/// All plans, in the order used to break ties in the station menu.
/// The product's display category can differ from its stack in the bag.
#[derive(Serialize, Deserialize, Debug)]
pub struct Recipe {
    pub plan: String,
    pub station: CraftStation,
    pub kind: Kind,
    pub product: String,
    pub output: Kind,
    pub single: bool,
    pub double_yield: Option<String>,
    pub count: u32,
    pub skill: String,
    pub rank: u8,
    pub ingredients: Vec<(String, u32)>,
}

impl Recipe {
    pub fn yield_count(&self, progress: &crate::progression::Progress) -> u32 {
        if self
            .double_yield
            .as_deref()
            .is_some_and(|id| progress.perk(id) > 0)
        {
            self.count * 2
        } else {
            self.count
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UseKind {
    Food,
    Drink,
    Device,
    Memory,
    Medicine,
}

/// Entry holds the item identity, ordinary healing and optional use sound.
#[derive(Serialize, Deserialize)]
pub struct Consumable {
    pub kind: UseKind,
    pub effect: Option<String>,
    pub seconds: f32,
    pub pet: Option<String>,
    pub pet_heal: f32,
    pub reusable: bool,
    /// Initial decaying exposure from a dose, independent of radiation cures.
    pub contamination: f32,
    /// Range before difficulty and perks. The effect's follow-up identifies the addiction.
    pub addiction: Option<(u16, u16)>,
    pub detox: u16,
}

/// What one full-second tick does. A live contact may supply a different
/// dose without changing the definition shared by all actors.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub enum EffectPulse {
    Intoxication(f32),
    Regeneration(f32),
    PinkCloud(f32),
    ChemicalBurn(f32),
    Burning(f32),
}

#[derive(Serialize, Deserialize)]
pub struct TimedEffect {
    /// Unit.addEffect replaces all meals in one shared slot. Other effects
    /// replace only themselves, optionally adding their remaining time.
    pub meal: bool,
    pub stacks: bool,
    pub purifiable: bool,
    pub detoxifiable: bool,
    /// Includes ranks selected by perks and addiction as well as duration.
    pub ranks: u8,
    pub thresholds: Vec<f32>,
    pub seconds: f32,
    pub pulse: Option<EffectPulse>,
    pub after: Option<String>,
    pub cancels: Vec<String>,
    pub curves: Vec<crate::progression::Curve>,
}

impl TimedEffect {
    /// A status without an authored expiry remains until explicitly removed.
    pub fn persistent(&self) -> bool {
        self.seconds == 0.
    }

    /// Effect.checkT uses strict comparisons against remaining seconds.
    pub fn rank(&self, seconds: f32) -> u8 {
        1 + self.thresholds.partition_point(|&limit| seconds > limit) as u8
    }
}

/// Shared per land. A room object only stores its container type.
#[derive(Serialize, Deserialize, Default)]
pub struct LootPools {
    pub difficulty: f32,
    pub biome: u8,
    pub fixed: BTreeMap<String, (u32, Option<DropLimit>)>,
    pub groups: BTreeMap<String, Vec<Candidate>>,
}

#[derive(Serialize, Deserialize)]
pub struct DropRoll {
    pub chance: f32,
    pub condition: RollCondition,
    pub source: DropSource,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum RollCondition {
    Always,
    Hero,
    Miss,
}

#[derive(Serialize, Deserialize)]
pub enum DropSource {
    Group(String),
    Item { id: String, max_stack: u8 },
}

#[derive(Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    pub variant: u8,
    pub count: u32,
    pub weight: f32,
    pub level: f32,
    pub worth: u8,
    pub limit: Option<DropLimit>,
}

#[derive(Serialize, Deserialize)]
pub struct DropLimit {
    pub name: String,
    pub multiplier: f32,
    pub maximum: u32,
}

#[derive(Serialize, Deserialize)]
pub struct Quest {
    pub id: String,
    pub main: bool,
    pub xp: u32,
    pub skill_points: u32,
    pub reputation: i32,
    pub vendor: Option<String>,
    pub land: Option<String>,
    pub requires: Option<String>,
    pub unlock: Option<String>,
    pub intro: Option<String>,
    pub outro: Option<String>,
    /// PipPageInfo skips these tasks in bulk acceptance only.
    pub manual: bool,
    /// Game.prepare repairs the chain on load if the player completed this
    /// mission before its successor was available from the speaker.
    pub next: Vec<String>,
    pub skill: Option<(String, u8)>,
    pub deposits: Vec<QuestGrant>,
    pub rewards: Vec<QuestGrant>,
    pub stages: Vec<QuestStage>,
}

#[derive(Serialize, Deserialize)]
pub struct QuestGrant {
    pub kind: Kind,
    pub name: String,
    pub variant: u8,
    pub count: u32,
}

#[derive(Serialize, Deserialize)]
pub enum Collection {
    Item(String),
    Event(String),
    Weapon(String),
}

#[derive(Serialize, Deserialize)]
pub struct QuestStage {
    pub quest: String,
    pub id: u8,
    pub invisible: bool,
    pub hidden: bool,
    pub report: bool,
    pub optional: bool,
    /// A usable objective stays complete if the player later spends it.
    pub usable: bool,
    /// Reveal this stage once all preceding stages have completed.
    pub result: bool,
    /// A price, including zero, denotes a delivery in installments.
    pub pay: Option<u32>,
    pub collect: Option<Collection>,
    pub count: u32,
    pub consume: bool,
}

/// Pers.traumaParameters indexes the current severity directly. The four
/// physical conditions cap at level three, magic can reach level four.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Physiology {
    pub heal_mult: f32,
    pub head: [HeadTrauma; 4],
    pub torso: [TorsoTrauma; 4],
    pub legs: [LegsTrauma; 4],
    pub blood: [BloodTrauma; 4],
    pub mana: [ManaTrauma; 5],
}

impl Default for Physiology {
    fn default() -> Self {
        Self {
            heal_mult: 1.,
            head: Default::default(),
            torso: Default::default(),
            legs: Default::default(),
            blood: Default::default(),
            mana: Default::default(),
        }
    }
}

/// Multipliers except for mazil_add, the additional dispersion in degrees.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct HeadTrauma {
    pub precision: f32,
    pub melee_speed: f32,
    pub mana_cost: f32,
    pub mazil_add: f32,
}

impl Default for HeadTrauma {
    fn default() -> Self {
        Self {
            precision: 1.,
            melee_speed: 1.,
            mana_cost: 1.,
            mazil_add: 0.,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct TorsoTrauma {
    pub max_hp: f32,
    pub stamina_run: f32,
    pub stamina_recovery: f32,
}

impl Default for TorsoTrauma {
    fn default() -> Self {
        Self {
            max_hp: 1.,
            stamina_run: 1.,
            stamina_recovery: 1.,
        }
    }
}

/// Apply speed before run_speed. jump_add is measured in source pixels
/// per reference frame and is added to the unmodified jump velocity.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct LegsTrauma {
    pub run_speed: f32,
    pub speed: f32,
    pub jump_add: f32,
}

impl Default for LegsTrauma {
    fn default() -> Self {
        Self {
            run_speed: 1.,
            speed: 1.,
            jump_add: 0.,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct BloodTrauma {
    pub vulnerability: f32,
    pub damage: f32,
}

impl Default for BloodTrauma {
    fn default() -> Self {
        Self {
            vulnerability: 1.,
            damage: 1.,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ManaTrauma {
    pub lift_limit: f32,
    pub spell_damage: f32,
}

impl Default for ManaTrauma {
    fn default() -> Self {
        Self {
            lift_limit: 1.,
            spell_damage: 1.,
        }
    }
}

/// One outfit or accessory level. These are the values shown in the inventory,
/// before wear reduces coverage and flat protection. Resistances (including
/// radx) are fractions, while melee, guns, magic and h2o are multipliers.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ArmorSpec {
    pub id: String,
    pub level: u8,
    pub und: bool,
    pub norep: bool,
    pub clo: u8,
    pub hide: u8,
    pub fly: bool,
    pub h2o: f32,
    pub tre: f32,
    pub melee: f32,
    pub guns: f32,
    pub magic: f32,
    pub crit: f32,
    pub ability: Option<String>,
    pub qual: f32,
    pub armor: f32,
    pub marmor: f32,
    pub dexter: f32,
    pub sneak: f32,
    pub radx: f32,
    pub bullet: f32,
    pub expl: f32,
    pub phis: f32,
    pub blade: f32,
    pub fang: f32,
    pub fire: f32,
    pub laser: f32,
    pub plasma: f32,
    pub spark: f32,
    pub crio: f32,
    pub venom: f32,
    pub acid: f32,
    pub necro: f32,
    pub mana: f32,
    pub activation: f32,
    pub drain: f32,
    pub regen: f32,
    pub component: String,
    pub repair_parts: u32,
    /// Cost of reaching this level, read from its own upd row.
    pub upgrade_parts: u32,
}

impl ArmorSpec {
    /// Armor.read uses the same damage indices as Unit.vulner. None means
    /// this armor has no resistance field for that type of damage.
    pub(crate) fn resistance(&self, kind: u8) -> Option<f32> {
        Some(match kind {
            0 => self.bullet,
            1 => self.blade,
            2 => self.phis,
            3 => self.fire,
            4 => self.expl,
            5 => self.laser,
            6 => self.plasma,
            7 => self.venom,
            9 => self.spark,
            10 => self.acid,
            11 => self.crio,
            14 => self.fang,
            16 => self.necro,
            _ => return None,
        })
    }
}

// New sessions fill the current maxOd. The hard limit is independent of it.
pub const SATS_MAX_OD: f32 = 75.;
pub const SATS_REGEN: f32 = 0.1; // per reference frame while the queue is empty
pub const SATS_MELEE_RADIUS: f32 = 100. / TILE;
pub const SATS_MELEE_OFFSET: f32 = 40. / TILE;

#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub struct SatsSpec {
    /// Cost of the entire queued action before proficiency modifiers.
    pub cost: f32,
    pub shots: u8,
    pub precision: f32,
    pub anti_precision: f32,
    pub deviation: f32,
    /// Weapon.visionMult scales ranged target acquisition in S.A.T.S.
    pub vision: f32,
    pub melee: bool,
    pub hide_chance: bool,
}

impl SatsSpec {
    /// Sats.getPrec displays an estimate. Actual contact uses a separate
    /// accuracy roll. Distance to the target's feet and its height are in tiles.
    pub fn chance(
        &self,
        distance: f32,
        height: f32,
        dexter: f32,
        skill_conf: f32,
        skill: f32,
        mazil: f32,
    ) -> f32 {
        let mut chance = if distance < self.anti_precision {
            (distance / self.anti_precision * 0.75 + 0.25) / (dexter + 0.1) * skill_conf
        } else if self.precision > 0. && distance > 0. {
            self.precision / distance / (dexter + 0.1) * skill_conf
        } else {
            1.
        };
        let spread = self.deviation / (skill + 0.01) + mazil;
        if spread > 0. {
            chance *= (height.atan2(distance).to_degrees() / spread).min(1.);
        }
        chance.min(0.95).min(skill_conf)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SwingMotion {
    Arc,
    Thrust,
    Continuous,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Flare {
    Laser,
    Plasma,
    Plasma2,
    Spark,
    Plevok,
    PinkPlevok,
    Bum,
    Bumn,
    Flame,
    Plasma1,
    Laser2,
    Laser3,
    Sparkl,
    Arson,
    Blood,
}

#[cfg(feature = "client")]
impl Flare {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Laser => "laser",
            Self::Laser2 => "laser2",
            Self::Laser3 => "laser3",
            Self::Plasma => "plasma",
            Self::Plasma1 => "plasma1",
            Self::Plasma2 => "plasma2",
            Self::Spark => "spark",
            Self::Sparkl => "sparkl",
            Self::Plevok => "plevok",
            Self::PinkPlevok => "pinkplevok",
            Self::Bum => "bum",
            Self::Bumn => "bumn",
            Self::Flame => "flame",
            Self::Arson => "arson",
            Self::Blood => "blood",
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct SwingSpec {
    pub id: String,
    pub rapid: f32,
    pub damage: f32,
    pub destroy: f32,
    pub knock: f32,
    pub repeat: bool,
    pub length: f32,
    pub inset: f32,
    pub sound: String,
    pub hit_sound: String,
    pub decal: u8,
    pub flare: Option<Flare>,
    pub crack: bool,
    pub kind: u8,
    pub combo: bool,
    pub charge: bool,
    pub bleed: f32,
    pub bleed_chance: f32,
    pub motion: SwingMotion,
    pub penetration: f32,
    pub crit: f32,
    pub crit_damage: f32,
    pub prepare: String,
    pub status: Option<Affliction>,
    pub chance: f32,
    pub seconds: u16,
    pub power: f32,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Affliction {
    Burning,
    Blindness,
    Freezing,
    Poison,
    Chemburn,
    Cut,
    PinkCloud,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TossMotion {
    Free,
    Contact,
    Sticky,
    Proximity,
    Remote,
}

impl TossMotion {
    pub fn placed(self) -> bool {
        matches!(self, Self::Proximity | Self::Remote)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TossArea {
    Blast,
    Cloud,
    Spill,
}

#[derive(Serialize, Deserialize)]
pub struct TossSpec {
    pub id: String,
    pub decal: u8,
    pub rapid: f32,
    pub ticks: u16,
    pub speed: f32,
    pub deviation: f32,
    pub kind: u8,
    pub radius: f32,
    pub damage: f32,
    pub force: f32,
    pub knock: f32,
    pub sound: String,
    pub fall: String,
    pub motion: TossMotion,
    pub sensor: f32,
    pub warning: String,
    pub area: TossArea,
    pub pulses: u8,
    pub sparkle: bool,
    pub crit: f32,
    pub status: Option<Affliction>,
    pub chance: f32,
    pub seconds: u16,
    pub power: f32,
}

#[derive(Default, Serialize, Deserialize)]
pub struct RangedSpec {
    pub id: String,
    pub rapid: f32,
    pub damage: f32,
    pub destroy: f32,
    pub knock: f32,
    pub repeat: bool,
    pub speed: f32,
    /// Effective range and close-range penalty in tiles, including weapons
    /// that cannot be queued in S.A.T.S.
    pub precision: f32,
    pub anti_precision: f32,
    pub deviation: f32,
    pub recoil: f32,
    pub sound: String,
    pub noise: f32,
    pub shine: f32,
    pub kind: u8,
    pub decal: u8,
    pub turn: f32,
    pub crit: f32,
    pub crit_damage: f32,
    pub status: Option<Affliction>,
    pub chance: f32,
    pub seconds: u16,
    pub power: f32,
    pub count: u8,
    pub pierce: f32,
    pub stream: u8,
    pub burst: u8,
    pub warmup: u16,
    pub turn_active: f32,
    pub gravity: f32,
    pub acceleration: f32,
    pub radius: f32,
    pub splash: f32,
    pub prepare: String,
    pub penetration: f32,
    pub spectrum: bool,
    pub cast: String,
    pub magic: f32,
    pub mana: f32,
    pub wave: bool,
    pub custom_blast: bool,
}

#[derive(Serialize, Deserialize)]
pub struct SpellSpec {
    pub id: String,
    pub hp: f32,
    pub magic: f32,
    pub mana: f32,
    pub cooldown: f32,
    pub distance: f32,
    pub radius: f32,
    pub dam: f32,
    pub line: bool,
    pub tele: bool,
    pub attack: bool,
    pub sustain: bool,
    pub sound: String,
}

impl PipData {
    pub(crate) fn melee_weapon(&self, actor: &crate::room::ActorSpec) -> Option<&SwingSpec> {
        let item = actor
            .equipped
            .as_ref()
            .filter(|item| item.kind == Kind::Weapon)?;
        let variants = self.swings.get(&item.id)?;
        variants
            .get(usize::from(item.variant))
            .or_else(|| variants.first())
    }

    pub fn entry(&self, def: &Definition) -> &Entry {
        &self.entries[&def.role.kind()][def.name.as_ref()]
    }

    /// Armor upgrades belong to the owned item, independent of weapon variants.
    pub fn armor_for(&self, def: &Definition, level: u8) -> Option<&ArmorSpec> {
        if def.role.kind() != Kind::Armor {
            return None;
        }
        self.armor.get(def.name.as_ref())?.get(usize::from(level))
    }

    /// Spell icons can be ordinary inventory art. Their projectile originates
    /// at the casting animation, whereas guns use a marker on the held model.
    pub fn ranged_emitter<'a>(&'a self, def: &'a Definition) -> Option<(&'a RangedSpec, &'a str)> {
        if def.role.kind() != Kind::Weapon {
            return None;
        }
        let variants = self.ranged.get(def.name.as_ref())?;
        let spec = variants
            .get(usize::from(def.variant))
            .or_else(|| variants.first())?;
        let symbol = if !spec.cast.is_empty() {
            spec.cast.as_str()
        } else if let crate::catalog::Detail::Image { symbol, .. } = &def.detail {
            symbol.as_ref()
        } else {
            return None;
        };
        Some((spec, symbol))
    }

    pub fn sats_for(&self, def: &Definition) -> Option<&SatsSpec> {
        if def.role.kind() != Kind::Weapon {
            return None;
        }
        let variants = self.sats.get(def.name.as_ref())?;
        variants
            .get(usize::from(def.variant))
            .or_else(|| variants.first())
    }
}

#[derive(Serialize, Deserialize)]
pub struct Field {
    pub rect: [f32; 4],
    pub size: f32,
    pub rgb: [u8; 3],
    pub align: Align,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    Center,
    Left,
    Right,
}

#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub kind: Kind,
    pub id: String,
    pub tab: u8,
    pub category: String,
    pub icon: String,
    pub skill: u8,
    pub perk: String,
    pub rank: i32,
    pub required_level: u32,
    pub ammo: String,
    pub base: String,
    pub price: f32,
    /// Weapon instance value for repair. A seller can charge a different price.
    pub variant_price: u32,
    pub repair_eff: f32,
    pub mass: f32,
    /// Weapon.massa for movement is independent of the inventory weight.
    pub weapon_mass: f32,
    pub variant_mass: f32,
    pub paint: Option<u32>,
    pub heal: String,
    pub min_medicine: u8,
    pub hp: f32,
    pub gradual: f32,
    pub cut: f32,
    /// First aid treats one injury. A healing potion can improve all three.
    pub organ: f32,
    pub organs: f32,
    pub blood: f32,
    /// Pers.manaHP is magic health, independent of the levitation meter.
    pub mana: f32,
    pub radiation: f32,
    pub sound: String,
    pub fall: String,
    pub capacity: u32,
    pub cost: u32,
    pub reload_ticks: u16,
    pub charge_ticks: u16,
    pub reload_sound: String,
    pub variant_capacity: u32,
    pub variant_cost: u32,
    pub variant_reload_ticks: u16,
    pub max_hp: u32,
    pub variant_max_hp: u32,
    pub det: i32,
    pub pickup_count: u32,
    pub circuit: bool,
    pub pickup_color: u8,
    pub refresh_quick: bool,
    pub lesson: String,
    pub ammo_damage: f32,
    pub ammo_knock: f32,
    pub ammo_armor: f32,
    /// An explicit base with no modifier is the standard type (0). Entries
    /// without a base have neither a modifier nor a subtitle.
    pub ammo_modifier: Option<u8>,
    pub ammo_pier: Option<f32>,
    pub ammo_prec: Option<f32>,
    pub ammo_through: Option<f32>,
    pub ammo_kind: Option<u8>,
    pub ammo_burn: Option<f32>,
    pub ammo_burn_seconds: u16,
    pub sell: f32,
    pub poison: f32,
    pub perk_limit: u8,
    pub difficulty_card: Option<u8>,
    /// PipPageVault category. Zero excludes this definition from storage.
    pub vault_tab: u8,
    pub keep: bool,
    /// Zero excludes this definition. Slots count left to right within a page.
    pub stand_page: u8,
    pub stand_slot: u8,
    /// Reusable text opened from the inventory. Independent of pickup effects.
    pub reading: String,
}

pub(crate) struct MagazineSpec {
    pub capacity: u32,
    pub cost: u32,
    pub reload_ticks: u16,
}

impl MagazineSpec {
    pub(crate) fn needs_reload(&self, loaded: u32) -> bool {
        self.capacity > 0 && loaded < self.cost
    }
}

impl Entry {
    // PipPageInv and GUI show wear on weapons, including launchers. A
    // thrown explosive uses the same skill but only has a stack count.
    #[cfg(feature = "client")]
    pub(crate) fn shows_weapon_condition(&self, thrown: bool) -> bool {
        !thrown && (1..=5).contains(&self.skill)
    }

    pub(crate) fn weapon_confidence(
        &self,
        progress: &crate::progression::Progress,
        toss: Option<&TossSpec>,
    ) -> f32 {
        let Some(toss) = toss else {
            return progress.weapon_confidence(self.skill, self.rank);
        };
        // WThrow uses stricter skill requirements on mines and sticky charges.
        match self.rank - progress.weapon_rank(self.skill) {
            ..=0 => 1.,
            _ if toss.motion.placed() || toss.motion == TossMotion::Sticky => 0.,
            1 => 0.75,
            2 => 0.5,
            _ => 0.,
        }
    }

    /// Weapon.checkAvail is shared by direct fire and queued casts. Spell.cast
    /// has its own requirements for the auxiliary slot.
    pub fn weapon_restriction(
        &self,
        progress: &crate::progression::Progress,
        toss: Option<&TossSpec>,
    ) -> Option<&'static str> {
        if self.weapon_confidence(progress, toss) == 0. {
            Some("info/weaponSkillLevel")
        } else if progress.level < self.required_level {
            Some("info/persLevel")
        } else {
            None
        }
    }

    /// Shared by the picker, inventory details and treatment before rounding.
    pub fn hp_recovery(&self, heal_mult: f32) -> (f32, f32) {
        (self.hp * heal_mult, self.gradual * heal_mult)
    }

    /// Some weapons have a magazine but never move rounds to or from the bag.
    pub(crate) fn uses_reserves(&self) -> bool {
        self.charge_ticks == 0 && self.ammo != "not" && !self.ammo.is_empty()
    }

    pub(crate) fn magazine(&self, variant: u8) -> MagazineSpec {
        if variant == 0 {
            MagazineSpec {
                capacity: self.capacity,
                cost: self.cost,
                reload_ticks: self.reload_ticks,
            }
        } else {
            MagazineSpec {
                capacity: self.variant_capacity,
                cost: self.variant_cost,
                reload_ticks: self.variant_reload_ticks,
            }
        }
    }

    pub(crate) fn weapon_mass_for(&self, variant: u8) -> f32 {
        if variant == 0 {
            self.weapon_mass
        } else {
            self.variant_mass
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Preview {
    pub symbol: String,
    pub frame: u16,
    pub path: String,
    pub width: f32,
    pub height: f32,
    pub x: f32,
    pub y: f32,
    pub info_y: f32,
}

#[derive(Serialize, Deserialize)]
pub struct Model {
    pub symbol: String,
    pub frame: u16,
    pub path: String,
    pub width: f32,
    pub height: f32,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub pose: HeldPose,
    pub length: f32,
    pub inset: f32,
    #[serde(default)]
    pub has_glow_mask: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HeldPose {
    Follow,
    Swing,
    Point,
    Center,
    Toss,
}
