//! Permanent character data. Derived values are rebuilt from the content pack on load.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// World scaling reads a capped player level. Placement, floor and campaign
/// modifiers are applied afterwards, independently of character progression.
pub(crate) fn world_level(level: u32) -> u32 {
    level.min(30)
}

pub(crate) fn land_difficulty(level: u32) -> u32 {
    world_level(level).saturating_sub(1).max(1)
}

#[derive(Default, Serialize, Deserialize)]
pub struct GrowthData {
    pub abilities: Vec<Ability>,
    pub parameters: Vec<Parameter>,
}

#[derive(Serialize, Deserialize)]
pub struct Parameter {
    pub id: String,
    pub target: String,
    pub style: u8,
    pub show: u8,
    pub factor: bool,
    pub no_base: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Ability {
    pub id: String,
    pub perk: bool,
    pub reward_only: bool,
    pub advanced: bool,
    pub limit: u16,
    pub requirements: Vec<Requirement>,
    pub curves: Vec<Curve>,
}

#[derive(Serialize, Deserialize)]
pub struct Requirement {
    pub id: String,
    pub first: u8,
    pub step: u8,
}

impl Requirement {
    pub fn minimum(&self, owned: u16) -> u32 {
        u32::from(self.first) + u32::from(self.step) * u32::from(owned)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Curve {
    pub target: String,
    pub op: Operation,
    pub raw: bool,
    pub values: Vec<f32>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum Operation {
    Set,
    Add,
    Multiply,
    Resist,
}

impl GrowthData {
    pub fn find(&self, id: &str) -> Option<&Ability> {
        self.abilities.iter().find(|a| a.id == id)
    }

    /// Most books teach the skill of the same name. A book declaring a
    /// perk instead grants that perk directly, even without a reading page.
    pub fn book(&self, item: &str, perk: &str) -> Option<&Ability> {
        if perk.is_empty() {
            self.find(item).filter(|a| !a.perk)
        } else {
            self.find(perk).filter(|a| a.perk)
        }
    }
}

/// Rules chosen once for this character. The save envelope keeps these
/// together with the character's name and difficulty.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Rules {
    /// A preview fixture can be imported without replacing a player's autosave.
    pub(crate) debug: bool,
    pub hardcore: Option<u8>,
    pub fast_xp: bool,
    pub random_growth: bool,
    pub slow_learning: bool,
    pub limited_weight: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Progress {
    #[serde(skip)]
    pub rules: Rules,
    pub level: u32,
    pub xp: u64,
    pub skill_points: u32,
    pub perk_points: u32,
    pub skills: BTreeMap<String, u16>,
    pub perks: BTreeMap<String, u16>,
}

/// Transient feedback from Pers.addSkill / addPerk. One allocation can
/// cross multiple skill tiers, then unlock a perk in the same pass.
#[derive(Debug, PartialEq, Eq)]
pub enum Advancement {
    Skill(String, u8),
    Perk(String, u16),
    ExtraPerks(u8),
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            rules: Rules::default(),
            level: 1,
            xp: 0,
            skill_points: 0,
            perk_points: 0,
            skills: BTreeMap::new(),
            perks: BTreeMap::new(),
        }
    }
}

pub const ADVANCED_LEVEL: u32 = 20;
pub const SKILL_POINTS: u32 = 5;
// Pers.skillPoint is a signed int. Quests and memory orbs grant points
// independently of levels, and a player may save before spending them.
pub(crate) const MAX_UNSPENT_POINTS: u32 = i32::MAX as u32;
const SKILL_TIERS: &[u16] = &[2, 5, 9, 14, 20];
pub const ADVANCED_TIERS: &[u16] = &[5, 11, 18, 26, 35, 45, 56, 68, 82, 100];

pub fn tier(advanced: bool, points: u16) -> u8 {
    let tiers = if advanced {
        ADVANCED_TIERS
    } else {
        SKILL_TIERS
    };
    tiers.partition_point(|&n| n <= points) as u8
}

impl Progress {
    fn threshold(&self, level: u32) -> u64 {
        // Pers.xpProgress rounds the cumulative threshold to thousands.
        let n = f64::from(level);
        let growth = 1. + (n - 10.).max(0.) / 30.;
        let half_step = if self.rules.fast_xp { 1.5 } else { 2.5 };
        ((half_step * n * (n + 1.) * growth.powi(2)).round() as u64).saturating_mul(1000)
    }

    #[cfg(feature = "client")]
    pub(crate) fn set_level(&mut self, level: u32) -> bool {
        if level == 0 || self.threshold(level - 1) == u64::MAX {
            return false;
        }
        if level != self.level {
            self.level = level;
            self.xp = self.threshold(level - 1);
        }
        true
    }

    pub(crate) fn grant_skill_points(&mut self, amount: u32) -> u32 {
        let granted = amount.min(MAX_UNSPENT_POINTS.saturating_sub(self.skill_points));
        self.skill_points += granted;
        granted
    }

    pub fn remaining(&self) -> u64 {
        self.threshold(self.level) - self.xp
    }
    pub fn fraction(&self) -> f32 {
        let prev = self.threshold(self.level - 1);
        (self.xp - prev) as f32 / (self.threshold(self.level) - prev) as f32
    }
    pub fn gain(&mut self, amount: u32) {
        self.gain_with(amount, None);
    }

    /// Each level rolls against the skills and prerequisites of that level,
    /// even if a quest crosses several thresholds in one reward.
    pub(crate) fn gain_with(
        &mut self,
        amount: u32,
        growth: Option<&GrowthData>,
    ) -> (u32, Vec<Advancement>) {
        self.xp = self.xp.saturating_add(u64::from(amount)).min(u64::MAX - 1);
        let mut granted = 0;
        let mut learned = Vec::new();
        while self.xp >= self.threshold(self.level) && self.level < u32::MAX {
            self.level += 1;
            granted += self.grant_skill_points(if self.rules.slow_learning {
                3
            } else {
                SKILL_POINTS
            });
            self.perk_points = (self.perk_points + 1).min(MAX_UNSPENT_POINTS);
            if let Some(data) = growth {
                self.auto_allocate(data, &mut learned);
            }
        }
        (granted, learned)
    }

    /// Spending, books and automatic allocation share the same tier edges.
    /// The caller owns payment, including any free points from a book.
    pub(crate) fn add_skill(
        &mut self,
        skill: &Ability,
        amount: u16,
        learned: &mut Vec<Advancement>,
    ) {
        let id = &skill.id;
        let before = self.rank(id);
        *self.skills.entry(id.clone()).or_default() += amount;
        let after = self.rank(id);
        if id == "knowl" && after > before {
            let extra = after - before;
            self.perk_points = (self.perk_points + u32::from(extra)).min(MAX_UNSPENT_POINTS);
            learned.push(Advancement::ExtraPerks(extra));
        } else if !skill.advanced {
            for rank in before + 1..=after {
                learned.push(Advancement::Skill(id.clone(), rank));
            }
        }
    }

    pub(crate) fn add_perk(&mut self, perk: &Ability) -> Option<Advancement> {
        let owned = self.perk(&perk.id);
        if owned >= perk.limit {
            return None;
        }
        let rank = owned + 1;
        self.perks.insert(perk.id.clone(), rank);
        Some(Advancement::Perk(perk.id.clone(), rank))
    }

    fn invest(&mut self, ability: &Ability, count: u16, learned: &mut Vec<Advancement>) {
        if ability.perk {
            learned.push(self.add_perk(ability).expect("eligible perk"));
            self.perk_points -= 1;
        } else {
            self.add_skill(ability, count, learned);
            self.skill_points -= u32::from(count);
        }
    }

    pub(crate) fn skill_capacity(&self, ability: &Ability) -> u16 {
        if self.skill_visible(ability) {
            ability.limit.saturating_sub(self.points(&ability.id))
        } else {
            0
        }
    }

    /// Check a whole PipBuck page before spending. The console can change the
    /// level or point balance while the player is still editing a selection.
    pub(crate) fn allocation<'a>(
        &self,
        data: &'a GrowthData,
        pending: &BTreeMap<String, u16>,
    ) -> Option<Vec<(&'a Ability, u16)>> {
        let mut plan = Vec::with_capacity(pending.len());
        let mut skills = self.skill_points;
        let mut perks = self.perk_points;
        for (id, &n) in pending {
            let a = data.find(id)?;
            if a.perk && n == 1 && self.eligible(a) {
                perks = perks.checked_sub(1)?;
            } else if (1..=self.skill_capacity(a)).contains(&n) {
                skills = skills.checked_sub(u32::from(n))?;
            } else {
                return None;
            }
            plan.push((a, n));
        }
        Some(plan)
    }

    pub(crate) fn spend(
        &mut self,
        data: &GrowthData,
        pending: &BTreeMap<String, u16>,
    ) -> Option<Vec<Advancement>> {
        let mut learned = Vec::new();
        for (ability, count) in self.allocation(data, pending)? {
            self.invest(ability, count, &mut learned);
        }
        Some(learned)
    }

    /// Pers.autoPump rolls a batch of one to three points. Once the level
    /// gate opens, some rolls also admit advanced skills into the same pool.
    pub(crate) fn auto_allocate(
        &mut self,
        data: &GrowthData,
        learned: &mut Vec<Advancement>,
    ) -> bool {
        if !self.rules.random_growth {
            return false;
        }
        let mut choices = Vec::new();
        let mut changed = false;
        while self.skill_points > 0 {
            choices.clear();
            let available = |a: &&Ability| !a.perk && self.points(&a.id) < a.limit;
            choices.extend(
                data.abilities
                    .iter()
                    .filter(available)
                    .filter(|a| !a.advanced),
            );
            if choices.is_empty() || (self.level >= ADVANCED_LEVEL && fastrand::f32() < 0.2) {
                choices.extend(
                    data.abilities
                        .iter()
                        .filter(available)
                        .filter(|a| a.advanced),
                );
            }
            let Some(&skill) = fastrand::choice(&choices) else {
                break;
            };
            let batch = if fastrand::f32() < 0.15 {
                3
            } else if fastrand::bool() {
                2
            } else {
                1
            };
            let spent = self
                .skill_points
                .min(batch)
                .min(u32::from(skill.limit - self.points(&skill.id)));
            self.invest(skill, spent as u16, learned);
            changed = true;
        }
        while self.perk_points > 0 {
            choices.clear();
            choices.extend(data.abilities.iter().filter(|a| self.eligible(a)));
            let Some(&perk) = fastrand::choice(&choices) else {
                break;
            };
            self.invest(perk, 1, learned);
            changed = true;
        }
        changed
    }
    pub fn points(&self, id: &str) -> u16 {
        self.skills.get(id).copied().unwrap_or(0)
    }
    pub fn rank(&self, id: &str) -> u8 {
        tier(
            matches!(id, "attack" | "defense" | "knowl"),
            self.points(id),
        )
    }
    pub fn perk(&self, id: &str) -> u16 {
        self.perks.get(id).copied().unwrap_or(0)
    }
    pub fn satisfies(&self, req: &Requirement, owned: u16) -> bool {
        let current = match req.id.as_str() {
            "level" => self.level,
            "guns" => u32::from(self.rank("smallguns").max(self.rank("energy"))),
            id => u32::from(self.rank(id)),
        };
        current >= req.minimum(owned)
    }
    pub fn skill_visible(&self, ability: &Ability) -> bool {
        !ability.perk && (!ability.advanced || self.level >= ADVANCED_LEVEL)
    }
    pub fn eligible(&self, ability: &Ability) -> bool {
        let owned = self.perk(&ability.id);
        ability.perk
            && !ability.reward_only
            && owned < ability.limit
            && ability
                .requirements
                .iter()
                .all(|r| self.satisfies(r, owned))
    }
    pub fn valid(&self, data: &GrowthData) -> bool {
        self.level > 0
            && self.threshold(self.level - 1) <= self.xp
            && self.xp < self.threshold(self.level)
            && self.skills.iter().all(|(id, &n)| {
                // The level gate applies to spending points. Reading a book
                // at a skill's cap can advance a post skill earlier.
                data.find(id)
                    .is_some_and(|a| !a.perk && n > 0 && n <= a.limit)
            })
            && self.perks.iter().all(|(id, &n)| {
                data.find(id)
                    .is_some_and(|a| a.perk && n > 0 && n <= a.limit)
            })
            && self.skill_points <= MAX_UNSPENT_POINTS
            && self.perk_points <= MAX_UNSPENT_POINTS
    }
    pub(crate) fn changes<'a>(
        &'a self,
        data: &'a GrowthData,
    ) -> impl Iterator<Item = Contribution<'a>> {
        data.abilities
            .iter()
            .flat_map(|ability| {
                let id = ability.id.as_str();
                let points = if ability.perk {
                    self.perk(id)
                } else {
                    self.points(id)
                };
                let rank = if ability.perk {
                    points
                } else {
                    u16::from(tier(ability.advanced, points))
                };
                let curves = if ability.perk && points == 0 {
                    &[][..]
                } else {
                    &ability.curves
                };
                curves
                    .iter()
                    .map(move |curve| curve.sample(id, points, rank))
            })
            .filter(|change| change.step.changes_value())
    }
    pub fn bonuses(&self, data: &GrowthData) -> Bonuses {
        let mut result = Bonuses::default();
        for change in self.changes(data) {
            result.entry(change.target).permanent.append(change.step);
        }
        result
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Step(pub Operation, pub f32);

impl Step {
    pub(crate) fn apply(self, value: f32) -> f32 {
        match self.0 {
            Operation::Set => self.1,
            Operation::Add => value + self.1,
            Operation::Multiply => value * self.1,
            Operation::Resist => value - self.1,
        }
    }

    pub(crate) fn changes_value(self) -> bool {
        match self.0 {
            Operation::Set => true,
            Operation::Add | Operation::Resist => self.1 != 0.,
            Operation::Multiply => self.1 != 1.,
        }
    }
}

pub(crate) struct Contribution<'a> {
    #[cfg(feature = "client")]
    pub source: &'a str,
    pub target: &'a str,
    pub step: Step,
}

impl Curve {
    pub(crate) fn sample<'a>(
        &'a self,
        _source: &'a str,
        points: u16,
        rank: u16,
    ) -> Contribution<'a> {
        Contribution {
            #[cfg(feature = "client")]
            source: _source,
            target: &self.target,
            step: Step(
                self.op,
                self.values[usize::from(if self.raw { points } else { rank })],
            ),
        }
    }
}

// Preserve the order of assignment, addition and multiplication when
// collapsing a series of changes into one scale and offset.
#[derive(Clone)]
struct Modifier {
    scale: f32,
    offset: f32,
}
impl Default for Modifier {
    fn default() -> Self {
        Self {
            scale: 1.,
            offset: 0.,
        }
    }
}
impl Modifier {
    fn append(&mut self, step: Step) {
        match step.0 {
            Operation::Set => self.scale = 0.,
            Operation::Multiply => self.scale *= step.1,
            _ => {}
        }
        self.offset = step.apply(self.offset);
    }
    fn apply(&self, base: f32) -> f32 {
        base * self.scale + self.offset
    }
}

// Injuries change between permanent and temporary modifiers. Armor can
// break during a hit, so its resistance is supplied just before carried items.
#[derive(Default, Clone)]
struct Layers {
    permanent: Modifier,
    temporary: Modifier,
    carried: Modifier,
}

#[derive(Default, Clone)]
pub struct Bonuses(BTreeMap<String, Layers>);

impl Bonuses {
    fn entry(&mut self, target: &str) -> &mut Layers {
        self.0.entry(target.to_owned()).or_default()
    }

    #[cfg(feature = "physics")]
    pub(crate) fn add_effect(&mut self, change: Contribution<'_>) {
        self.entry(change.target).temporary.append(change.step);
    }

    #[cfg(feature = "physics")]
    pub(crate) fn add_carried(&mut self, change: Contribution<'_>) {
        self.entry(change.target).carried.append(change.step);
    }

    fn adjusted(&self, id: &str, base: f32, injury: Step, transmission: f32) -> f32 {
        let Some(layers) = self.0.get(id) else {
            return injury.apply(base) * transmission;
        };
        let injured = injury.apply(layers.permanent.apply(base));
        let active = layers.temporary.apply(injured);
        layers.carried.apply(active * transmission)
    }

    pub(crate) fn with_injury(&self, id: &str, base: f32, injury: Step) -> f32 {
        self.adjusted(id, base, injury, 1.)
    }

    pub fn value(&self, id: &str, fallback: f32) -> f32 {
        self.with_injury(id, fallback, Step(Operation::Multiply, 1.))
    }
}

impl Progress {
    /// Pers.getWeapLevel uses skill tiers, independently of the per-point bonus.
    pub fn weapon_rank(&self, skill: u8) -> i32 {
        let name = match skill {
            1 => "melee",
            2 => "smallguns",
            3 => "repair",
            4 => "energy",
            5 => "explosives",
            6 => "magic",
            7 => "tele",
            _ => return 100,
        };
        i32::from(self.rank(name))
    }

    pub(crate) const MIN_CONFIDENCE: f32 = 0.6;

    pub fn weapon_confidence(&self, skill: u8, required: i32) -> f32 {
        match required - self.weapon_rank(skill) {
            ..=0 => 1.,
            1 => 0.8,
            2 => Self::MIN_CONFIDENCE,
            _ => 0.,
        }
    }
}

impl Bonuses {
    pub(crate) fn vulnerability(&self, kind: u8) -> f32 {
        self.vulnerability_with_armor(kind, 1.)
    }

    pub(crate) fn vulnerability_with_armor(&self, kind: u8, transmission: f32) -> f32 {
        // Pers.setParameters starts at zero for EMP, even without armor.
        let base = if kind == 8 { 0. } else { 1. };
        const KEYS: [&str; 20] = [
            "res/0", "res/1", "res/2", "res/3", "res/4", "res/5", "res/6", "res/7", "res/8",
            "res/9", "res/10", "res/11", "res/12", "res/13", "res/14", "res/15", "res/16",
            "res/17", "res/18", "res/19",
        ];
        KEYS.get(usize::from(kind)).map_or(1., |key| {
            self.adjusted(key, base, Step(Operation::Multiply, 1.), transmission)
        })
    }

    pub fn weapon_skill(&self, skill: u8) -> f32 {
        const KEYS: [&str; 8] = [
            "weapon/0", "weapon/1", "weapon/2", "weapon/3", "weapon/4", "weapon/5", "weapon/6",
            "weapon/7",
        ];
        KEYS.get(usize::from(skill))
            .map_or(1., |key| self.value(key, 1.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gun_training() -> GrowthData {
        GrowthData {
            abilities: vec![
                Ability {
                    id: "smallguns".into(),
                    perk: false,
                    reward_only: false,
                    advanced: false,
                    limit: 20,
                    requirements: vec![],
                    curves: vec![],
                },
                Ability {
                    id: "test_perk".into(),
                    perk: true,
                    reward_only: false,
                    advanced: false,
                    limit: 2,
                    requirements: vec![Requirement {
                        id: "guns".into(),
                        first: 2,
                        step: 1,
                    }],
                    curves: vec![],
                },
            ],
            parameters: vec![],
        }
    }

    #[test]
    fn allocation_rechecks_the_whole_page_before_charging_points() {
        let mut data = gun_training();
        let second = &mut data.abilities[1];
        second.perk = false;
        second.advanced = true;
        second.id = "knowl".into();
        let mut p = Progress {
            skill_points: 3,
            ..Progress::default()
        };
        let page = BTreeMap::from([("smallguns".into(), 2), ("knowl".into(), 1)]);
        assert_eq!(p.spend(&data, &page), None);
        assert_eq!(p.skill_points, 3);
        p.level = ADVANCED_LEVEL;
        p.skill_points = 2;
        assert_eq!(p.spend(&data, &page), None);
        assert!(p.skills.is_empty());
        p.skill_points = 3;
        assert_eq!(
            p.spend(&data, &page),
            Some(vec![Advancement::Skill("smallguns".into(), 1)])
        );
        assert_eq!((p.points("knowl"), p.skill_points), (1, 0));
    }

    #[test]
    fn automatic_growth_reports_every_crossed_tier_and_newly_unlocked_perk() {
        let data = gun_training();
        let mut p = Progress::default();
        p.rules.random_growth = true;
        // Random batches of one to three all cross 2, 5 and 9 in this order.
        let (points, changes) = p.gain_with(15_000, Some(&data));
        assert_eq!((points, p.skill_points, p.perk_points), (10, 0, 0));
        assert_eq!(
            changes,
            [
                Advancement::Skill("smallguns".into(), 1),
                Advancement::Skill("smallguns".into(), 2),
                Advancement::Perk("test_perk".into(), 1),
                Advancement::Skill("smallguns".into(), 3),
                Advancement::Perk("test_perk".into(), 2),
            ]
        );
        assert!(p.valid(&data));
    }

    #[test]
    fn rewards_keep_overflow_and_do_not_confuse_points_with_tiers() {
        let mut progress = Progress::default();
        progress.gain(4999);
        assert_eq!(progress.remaining(), 1);
        progress.gain(10002);
        assert_eq!(
            (
                progress.level,
                progress.skill_points,
                progress.perk_points,
                progress.remaining()
            ),
            (3, 10, 2, 14999)
        );
        assert_eq!(
            [0, 1, 2, 4, 5, 19, 20].map(|n| tier(false, n)),
            [0, 0, 1, 1, 2, 4, 5]
        );
    }
}
