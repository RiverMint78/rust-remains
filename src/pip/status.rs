//! PipPageStat. Keep pending clicks out of the character and of save snapshots.
mod medical;

use super::*;
use crate::pip_data::ArmorSpec;
use crate::play::health::Protection;
use crate::progression::{GrowthData, Operation, Progress, Step};

pub(super) struct Factors {
    pub style: u8,
    pub base: f32,
    pub show_base: bool,
    pub steps: Vec<(String, Step)>,
}

// Keep source labels in the paused menu. Gameplay uses the collapsed
// modifiers, independent of menu order and language.
fn stat_sources<'a>(
    data: &'a PipData,
    v: &'a Vitals,
    gear: &Protection<'_>,
    targets: impl Iterator<Item = &'a str>,
) -> BTreeMap<&'a str, Vec<(String, Step)>> {
    let mut sources = targets
        .map(|key| (key, Vec::new()))
        .collect::<BTreeMap<_, _>>();
    let injuries = sources
        .keys()
        .filter_map(|&key| v.injury(key))
        .collect::<Vec<_>>();
    let effects = v
        .progress
        .changes(&data.progression)
        .chain(injuries)
        .chain(v.effect_changes(data))
        .chain(
            v.alicorn
                .then(|| Vitals::alicorn_changes(&v.bonuses))
                .into_iter()
                .flatten()
                .filter(|change| change.step.changes_value()),
        );
    for (category, change) in effects
        .map(|change| ("eff", change))
        .chain(v.equipment_changes(data).map(|change| ("armor", change)))
    {
        if let Some(steps) = sources.get_mut(change.target) {
            steps.push((format!("{category}/{}", change.source), change.step));
        }
    }
    for (&key, steps) in &mut sources {
        if let Some(kind) = resistance_kind(key) {
            for (armor, factor) in gear.resistance_sources(kind) {
                steps.push((format!("armor/{armor}"), Step(Operation::Multiply, factor)));
            }
        }
    }
    for change in v.carried_changes(data) {
        if let Some(steps) = sources.get_mut(change.target) {
            steps.push((format!("item/{}", change.source), change.step));
        }
    }
    sources.retain(|_, steps| !steps.is_empty());
    sources
}

fn resistance_kind(key: &str) -> Option<u8> {
    key.strip_prefix("res/")?.parse().ok()
}

pub(super) struct Row {
    pub id: String,
    pub name: String,
    pub value: String,
    pub enabled: bool,
    pub bar: Option<f32>,
    pub factors: Option<Factors>,
}

pub(super) struct Status {
    pub page: u8,
    pub rows: Vec<Row>,
    pub pending: BTreeMap<String, u16>,
    pub(super) can_choose_perk: bool,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            page: 1,
            rows: vec![],
            pending: default(),
            can_choose_perk: false,
        }
    }
}

impl Status {
    pub fn cancel(&mut self) {
        self.pending.clear();
        if self.page == 6 {
            self.page = 3;
        }
    }
    fn push(&mut self, id: &str, name: &str, value: String) {
        self.rows.push(Row {
            id: id.into(),
            name: name.into(),
            value,
            enabled: true,
            bar: None,
            factors: None,
        });
    }
    pub fn refresh(&mut self, c: &Content, bag: &Inventory, v: &Vitals) {
        let progress = &v.progress;
        let abilities = &c.data.progression.abilities;
        self.rows.clear();
        match self.page {
            1 => self.overview(c, bag, v),
            2 => {
                for a in abilities.iter().filter(|a| progress.skill_visible(a)) {
                    self.push(&a.id, c.text(&format!("eff/{}", a.id)), String::new());
                }
            }
            3 | 6 => {
                self.can_choose_perk = progress.perk_points > 0;
                let choose = self.page == 6;
                // The choice page puts unmet prerequisites last. On the
                // learned page, permanent item rewards form the second group.
                let mut secondary = Vec::new();
                for a in abilities.iter().filter(|a| a.perk) {
                    let owned = progress.perk(&a.id);
                    if (!choose && owned == 0) || (choose && (a.reward_only || owned >= a.limit)) {
                        continue;
                    }
                    let n = owned + u16::from(choose);
                    // PipPageStat omits the denominator for cumulative counters.
                    let value = if (2..1000).contains(&a.limit) {
                        format!("{n}/{}", a.limit)
                    } else {
                        n.to_string()
                    };
                    let row = Row {
                        id: a.id.clone(),
                        name: c.text(&format!("eff/{}", a.id)).into(),
                        value,
                        enabled: !choose || progress.eligible(a),
                        bar: None,
                        factors: None,
                    };
                    if !row.enabled || a.reward_only {
                        secondary.push(row);
                    } else {
                        self.rows.push(row);
                    }
                }
                self.rows.sort_by(|a, b| a.name.cmp(&b.name));
                secondary.sort_by(|a, b| a.name.cmp(&b.name));
                self.rows.append(&mut secondary);
            }
            4 => {
                for active in &v.effects {
                    let effect = &c.data.timed_effects[&active.id];
                    let addiction = active.seconds == 0. && active.id.starts_with("post_");
                    let id = if addiction {
                        format!("{}_ad", active.id)
                    } else {
                        active.id.clone()
                    };
                    let name = if effect.meal {
                        c.text("eff/food")
                    } else if active.id == "drunk" {
                        c.pip(&format!("drunk{}", active.rank))
                    } else {
                        c.text(&format!("eff/{id}"))
                    };
                    let duration = if effect.persistent() || active.seconds == 0. {
                        "∞".to_owned()
                    } else {
                        active.seconds.round().to_string()
                    };
                    if addiction {
                        let stage = c.pip(&format!("ad{}", active.rank));
                        self.push(&id, &format!("{name} ({stage})"), duration);
                    } else {
                        self.push(&id, name, duration);
                    }
                }
            }
            5 if v.medical => self.medical(c, bag, v),
            _ => {}
        }
    }

    fn overview(&mut self, c: &Content, bag: &Inventory, v: &Vitals) {
        let p = &v.progress;
        self.push("", c.pip("name"), c.character(&v.name).into());
        self.push("", c.pip("level"), p.level.to_string());
        self.push("", c.pip("expa"), format!("{} ({})", p.xp, p.remaining()));
        self.push(
            "diff",
            c.pip("diff"),
            c.text(&format!("gui/dif{}", v.difficulty)).into(),
        );
        let (reputation, canterlot_unlocked) = {
            let campaign = c.journey.campaign.read();
            (
                campaign.objectives.reputation,
                campaign.triggers.contains("story_canter"),
            )
        };
        let label = match reputation {
            70.. => "reputmax",
            50.. => "reput4",
            35.. => "reput3",
            20.. => "reput2",
            10.. => "reput1",
            _ => "reput0",
        };
        self.push(
            "reput",
            c.pip("reput"),
            format!("{reputation} ({})", c.pip(label)),
        );
        let equipment = |id| c.data.armor_for(c.catalog.get(id), bag.armor_level(id));
        let transformed = v.alicorn || v.rat_form();
        let (outfit, accessory) = if transformed {
            (None, None)
        } else {
            (
                bag.worn().and_then(equipment),
                bag.accessory().and_then(equipment),
            )
        };
        let armored = outfit.is_some_and(|a| a.armor > 0. || a.marmor > 0.);
        let condition = bag.worn().map(|id| ArmorSpec::outfit_condition(bag, id));
        let targets = c
            .data
            .progression
            .parameters
            .iter()
            .map(|param| param.target.as_str());
        let gear = Protection::equipped(bag, &c.catalog, &c.data);
        let mut sources = stat_sources(&c.data, v, &gear, targets);
        for item in &c.data.progression.parameters {
            if (item.show == 3 && !canterlot_unlocked) || (item.show == 2 && !armored) {
                continue;
            }
            let label = c.pip(&item.id);
            if item.target.is_empty() {
                self.push(&item.id, label, String::new());
                continue;
            }
            let key = item.target.as_str();
            let mut steps = sources.remove(key).unwrap_or_default();
            let mut value = resistance_kind(key)
                .map_or_else(|| v.parameter(key), |kind| gear.vulnerability(v, kind));
            if key == "radX" {
                for (armor, factor) in gear.radiation_sources() {
                    if factor != 1. {
                        value *= factor;
                        steps.push((format!("armor/{armor}"), Step(Operation::Multiply, factor)));
                    }
                }
            }
            if key == "dexter" && !transformed && outfit.is_none() {
                let step = Step(Operation::Add, crate::play::health::NO_ARMOR_DODGE);
                value = step.apply(value);
                steps.push(("eff/noArmor".to_owned(), step));
            }
            for (piece, condition) in [(outfit, condition), (accessory, None)] {
                let Some(a) = piece else { continue };
                if let Some(step) =
                    armor_step(a, condition, key).filter(|step| step.changes_value())
                {
                    value = step.apply(value);
                    steps.push((format!("armor/{}", a.id), step));
                }
            }
            let signed = |delta: f32| {
                let n = round_tenth(delta * 100.);
                format!("{n:+}%")
            };
            let text = match item.style {
                0 if value != 0. || !steps.is_empty() => round_tenth(value).to_string(),
                1 if value != 1. || !steps.is_empty() => signed(value - 1.),
                2 => format!("{}%", round_tenth(value * 100.)),
                3 | 4 if value != 1. || !steps.is_empty() || key == "himBadMult" => {
                    signed(1. - value)
                }
                _ => continue,
            };
            let factors = (item.factor && !steps.is_empty()).then(|| Factors {
                style: item.style,
                base: v.base(key),
                show_base: !item.no_base,
                steps,
            });
            self.rows.push(Row {
                id: item.id.clone(),
                name: format!("-  {label}"),
                value: text,
                enabled: true,
                bar: None,
                factors,
            });
        }
    }

    pub(super) fn adjust_skill(
        &mut self,
        data: &GrowthData,
        progress: &Progress,
        index: usize,
        undo: bool,
        focus: &mut Focus,
    ) {
        let id = &self.rows[index].id;
        let pending = self.pending.get(id).copied().unwrap_or(0);
        if undo {
            if pending == 1 {
                self.pending.remove(id);
            } else if pending > 1 {
                self.pending.insert(id.clone(), pending - 1);
            }
        } else if pending < progress.skill_capacity(data.find(id).expect("visible skill")) {
            if self.available(progress) == 0 {
                focus.notify("info/noSkillPoint");
            } else {
                self.pending.insert(id.clone(), pending + 1);
            }
        }
    }

    pub(super) fn toggle_perk(&mut self, index: usize, progress: &Progress) {
        let row = &self.rows[index];
        if row.enabled && self.pending.remove(&row.id).is_none() && self.available(progress) > 0 {
            self.pending.insert(row.id.clone(), 1);
        }
    }

    pub(super) fn available(&self, progress: &Progress) -> u32 {
        let points = if self.page == 2 {
            progress.skill_points
        } else {
            progress.perk_points
        };
        let reserved = self.pending.values().copied().map(u32::from).sum();
        points.saturating_sub(reserved)
    }
}

pub(super) fn round_tenth(value: f32) -> f32 {
    // Res.numb rounds halfway toward +infinity. Suppress negative zero.
    let rounded = (value * 10. + 0.5).floor() / 10.;
    if rounded == 0. { 0. } else { rounded }
}

// Only body armor has a condition and sets coverage. An amulet must
// never replace the outfit's coverage with its own zero default.
fn armor_step(a: &ArmorSpec, condition: Option<f32>, key: &str) -> Option<Step> {
    use Operation::{Add, Multiply, Set};
    Some(match key {
        "armor" => Step(Add, a.armor * condition?),
        "marmor" => Step(Add, a.marmor * condition?),
        "armor_qual" => Step(Set, a.qual * condition?),
        "dexter" => Step(Add, a.dexter),
        "visiMult" => Step(Multiply, 1. - a.sneak),
        _ => return None,
    })
}

#[test]
#[ignore = "requires the compiled armor table"]
fn status_uses_current_armor_protection_with_an_amulet() {
    let (catalog, data) = crate::content::inventory_tables();
    let armor = &data.armor["astealth"][0];
    let amulet = &data.armor["amul_spark"][0];
    let value = |key, base| {
        [
            armor_step(armor, Some(0.75), key),
            armor_step(amulet, None, key),
        ]
        .into_iter()
        .flatten()
        .fold(base, |v, step| step.apply(v))
    };
    assert_eq!(value("armor", 0.), 9.);
    assert_eq!(value("marmor", 0.), 9.);
    assert_eq!(value("armor_qual", 1.), 0.75);

    let mut bag = Inventory::default();
    for spec in [armor, amulet] {
        let id = catalog.find(Kind::Armor, &spec.id, 0).unwrap();
        bag.take(catalog, id, default()).unwrap();
        assert!(bag.toggle_armor(catalog, id));
    }
    let v = Vitals::new(data.physiology);
    let gear = Protection::equipped(&bag, catalog, data);
    let sources = stat_sources(data, &v, &gear, ["res/19", "res/9"].into_iter());
    for (key, kind, expected) in [("res/19", 19, 1.5), ("res/9", 9, 0.7)] {
        let shown = sources[key].iter().fold(1., |n, (_, step)| step.apply(n));
        assert_eq!(shown, expected);
        assert_eq!(shown, gear.vulnerability(&v, kind));
    }
}

#[test]
fn repeated_skill_clicks_reserve_points_until_the_last_undo() {
    let mut data = GrowthData::default();
    data.abilities.push(crate::progression::Ability {
        id: "smallguns".into(),
        perk: false,
        reward_only: false,
        advanced: false,
        limit: 20,
        requirements: vec![],
        curves: vec![],
    });
    let mut menu = Menu::default();
    let mut focus = Focus::default();
    let progress = Progress {
        skill_points: 2,
        ..default()
    };
    menu.status.page = 2;
    menu.status.push("smallguns", "guns", String::new());
    for (undo, remaining) in [(false, 1), (false, 0), (false, 0), (true, 1), (true, 2)] {
        menu.status
            .adjust_skill(&data, &progress, 0, undo, &mut focus);
        assert_eq!(menu.status.available(&progress), remaining);
        assert_eq!(
            menu.confirmation().is_some(),
            remaining < progress.skill_points
        );
    }
    assert_eq!(focus.notices.len(), 1);
    assert_eq!(focus.notices[0].key, "info/noSkillPoint");
}

#[test]
fn perk_selection_reserves_one_point_each_and_is_reversible() {
    let mut menu = Menu {
        offset: 1,
        inspected: Target::Row(Line::Stat(1)),
        ..default()
    };
    let mut progress = Progress {
        perk_points: 2,
        ..default()
    };
    let page = &mut menu.status;
    page.page = 6;
    for id in ["a", "b", "c"] {
        page.push(id, id, "1".into());
    }
    page.toggle_perk(0, &progress);
    page.toggle_perk(1, &progress);
    page.toggle_perk(2, &progress);
    assert_eq!(page.available(&progress), 0);
    assert!(!page.pending.contains_key("c"));
    page.toggle_perk(1, &progress);
    assert_eq!(page.available(&progress), 1);
    progress.perk_points = 1;
    page.toggle_perk(2, &progress);
    assert!(!page.pending.contains_key("c"));
    progress.perk_points = 2;
    page.toggle_perk(2, &progress);
    assert!(page.pending.contains_key("c"));
    assert!(menu.confirmation() == Some((Target::SpendPoints, "accept")));
    menu.reset_list();
    assert_eq!((menu.status.page, menu.offset), (3, 0));
    assert!(menu.status.pending.is_empty() && menu.inspected == Target::Outside);
    assert_eq!(menu.status.available(&progress), 2);
}
