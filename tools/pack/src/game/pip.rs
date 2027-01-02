use super::{Result, read};
use rust_remains::{
    catalog::{Catalog, Detail, Kind},
    pip_data::*,
    progression::*,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

type Rules = BTreeMap<String, Vec<f32>>;
type Modifier<T> = (&'static str, fn(&mut T) -> &mut f32);

fn trauma<T: Default + Copy, const N: usize>(
    rules: &mut Rules,
    perk: &str,
    fields: &[Modifier<T>],
) -> Result<[T; N]> {
    let mut levels = [T::default(); N];
    for &(id, field) in fields {
        let key = format!("{perk}.{id}");
        let values = rules.remove(&key).ok_or_else(|| format!("missing {key}"))?;
        if values.len() != N || values[0] != *field(&mut levels[0]) {
            return Err(format!("unexpected severity range or base value for {key}").into());
        }
        for (level, value) in levels.iter_mut().zip(values) {
            *field(level) = value;
        }
    }
    Ok(levels)
}

fn physiology(path: &Path) -> Result<Physiology> {
    let mut rules = Rules::new();
    for (key, level, value) in read::<(String, usize, f32)>(path)? {
        let values = rules.entry(key.clone()).or_default();
        if values.len() != level || !value.is_finite() {
            return Err(format!("invalid {key} at level {level}").into());
        }
        values.push(value);
    }
    let Some(&[heal_mult]) = rules.remove("medic.healMult").as_deref() else {
        return Err("expected the starting medicine multiplier".into());
    };
    let data = Physiology {
        heal_mult,
        head: trauma::<HeadTrauma, _>(
            &mut rules,
            "trauma_head",
            &[
                ("allPrecMult", |s| &mut s.precision),
                ("meleeSpdMult", |s| &mut s.melee_speed),
                ("allDManaMult", |s| &mut s.mana_cost),
                ("mazilAdd", |s| &mut s.mazil_add),
            ],
        )?,
        torso: trauma::<TorsoTrauma, _>(
            &mut rules,
            "trauma_tors",
            &[
                ("maxhp", |s| &mut s.max_hp),
                ("stamRun", |s| &mut s.stamina_run),
                ("stamRes", |s| &mut s.stamina_recovery),
            ],
        )?,
        legs: trauma::<LegsTrauma, _>(
            &mut rules,
            "trauma_legs",
            &[
                ("runSpeedMult", |s| &mut s.run_speed),
                ("allSpeedMult", |s| &mut s.speed),
                ("jumpdy", |s| &mut s.jump_add),
            ],
        )?,
        blood: trauma::<BloodTrauma, _>(
            &mut rules,
            "trauma_blood",
            &[
                ("allVulnerMult", |s| &mut s.vulnerability),
                ("allDamMult", |s| &mut s.damage),
            ],
        )?,
        mana: trauma::<ManaTrauma, _>(
            &mut rules,
            "trauma_mana",
            &[
                ("maxTeleMassa", |s| &mut s.lift_limit),
                ("spellsDamMult", |s| &mut s.spell_damage),
            ],
        )?,
    };
    if let Some(key) = rules.keys().next() {
        return Err(format!("unhandled physiology rule {key}").into());
    }
    Ok(data)
}

pub(super) fn read_curves(path: &Path) -> Result<Vec<(String, Curve)>> {
    let mut curves = Vec::new();
    for (id, target, op, raw, rank, value) in
        read::<(String, String, String, u8, usize, f32)>(path)?
    {
        if rank == 0 {
            let op = match op.as_str() {
                "set" => Operation::Set,
                "mult" => Operation::Multiply,
                "add" => Operation::Add,
                "resist" => Operation::Resist,
                _ => return Err(format!("unknown modifier {op}").into()),
            };
            curves.push((
                id.clone(),
                Curve {
                    target: target.clone(),
                    op,
                    raw: raw == 1,
                    values: vec![],
                },
            ));
        }
        let (owner, curve) = curves.last_mut().ok_or("missing start of modifier")?;
        if *owner != id
            || curve.target != target
            || curve.values.len() != rank
            || !value.is_finite()
        {
            return Err(format!("invalid {id}/{target} at {rank}").into());
        }
        curve.values.push(value);
    }
    Ok(curves)
}

fn growth(data: &Path) -> Result<GrowthData> {
    let mut out = GrowthData::default();
    for (id, kind, post, limit) in read::<(String, String, u8, u16)>(&data.join("abilities.csv"))? {
        if !matches!(kind.as_str(), "perk" | "skill" | "reward")
            || out.find(&id).is_some()
            || limit == 0
        {
            return Err(format!("invalid ability {id}").into());
        }
        out.abilities.push(Ability {
            id,
            perk: kind != "skill",
            reward_only: kind == "reward",
            advanced: post == 1,
            limit,
            requirements: vec![],
            curves: vec![],
        });
    }
    for (id, requires, first, step) in
        read::<(String, String, u8, u8)>(&data.join("requirements.csv"))?
    {
        if !matches!(requires.as_str(), "level" | "guns") && out.find(&requires).is_none() {
            return Err(format!("unknown requirement {requires}").into());
        }
        let ability = out
            .abilities
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| format!("unknown perk {id}"))?;
        ability.requirements.push(Requirement {
            id: requires,
            first,
            step,
        });
    }
    for (id, curve) in read_curves(&data.join("bonuses.csv"))? {
        let ability = out
            .abilities
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| format!("unknown ability {id}"))?;
        ability.curves.push(curve);
    }
    for a in &out.abilities {
        for curve in &a.curves {
            let max = if curve.raw || a.perk {
                a.limit
            } else {
                u16::from(tier(a.advanced, a.limit))
            };
            if curve.values.len() != usize::from(max) + 1 {
                return Err(format!("incomplete {}/{}", a.id, curve.target).into());
            }
        }
    }
    for (id, target, style, show, factor, no_base) in
        read::<(String, String, u8, u8, u8, u8)>(&data.join("parameters.csv"))?
    {
        out.parameters.push(Parameter {
            id,
            target: if style == 4 {
                format!("res/{target}")
            } else {
                target
            },
            style,
            show,
            factor: factor == 1,
            no_base: no_base == 1,
        });
    }
    Ok(out)
}

#[derive(serde::Deserialize)]
struct PoolEntry {
    land: String,
    group: String,
    kind: Kind,
    id: String,
    count: u32,
    sound: String,
    weight: f32,
    lvl: f32,
    worth: u8,
    limit: String,
    mlim: f32,
    maxlim: u32,
}

fn loot_pools(
    data: &Path,
    sizes: &super::PickupSizes,
    sounds: &Path,
    catalog: &Catalog,
    pip: &mut PipTable,
) -> Result<()> {
    for (land, difficulty, biome) in read::<(String, f32, u8)>(&data.join("pool_settings.csv"))? {
        pip.loot_pools.insert(
            land,
            LootPools {
                difficulty,
                biome,
                ..LootPools::default()
            },
        );
    }
    for row in read::<PoolEntry>(&data.join("pool_entries.csv"))? {
        let pools = if row.land.is_empty() {
            &mut pip.resident_items
        } else {
            pip.loot_pools
                .get_mut(&row.land)
                .ok_or("unknown loot region")?
        };
        // The floor and translation keys retain the suffix. The catalog and
        // inventory address the same item by its base ID and variant.
        let (kind, id, variant) = match row.group.as_str() {
            "uniq" | "specweap" => (
                Kind::Weapon,
                row.id.strip_suffix("^1").ok_or("invalid unique loot ID")?,
                1,
            ),
            "weapon" => (Kind::Weapon, row.id.as_str(), 0),
            _ => (Kind::Item, row.id.as_str(), 0),
        };
        if kind != row.kind
            || catalog.find(kind, id, variant).is_none()
            || !row.weight.is_finite()
            || row.weight < 0.
            || row.count == 0
        {
            return Err(format!("invalid candidate {} for {}", row.id, row.group).into());
        }
        // Books and schematics may be picked up without being discardable.
        // Their floor metadata is also needed by saved, already rolled stacks.
        let entry = pip
            .entries
            .get_mut(&kind)
            .and_then(|t| t.get_mut(id))
            .ok_or("missing loot metadata")?;
        fs::metadata(sounds.join(format!("{}.wav", row.sound)))?;
        entry.fall = row.sound;
        sizes.get(&row.id)?;
        let limit = (!row.limit.is_empty()).then_some(DropLimit {
            name: row.limit,
            multiplier: row.mlim,
            maximum: row.maxlim,
        });
        if row.group.is_empty() {
            pools.fixed.insert(row.id, (row.count, limit));
            continue;
        }
        pools.groups.entry(row.group).or_default().push(Candidate {
            id: id.to_owned(),
            variant,
            count: row.count,
            weight: row.weight,
            level: row.lvl,
            worth: row.worth,
            limit,
        });
    }
    type DropRow = (String, String, f32, RollCondition, u8, bool);
    for (unit, item, chance, condition, max_stack, group) in
        read::<DropRow>(&data.join("resident_loot.csv"))?
    {
        let rolls = pip.resident_loot.entry(unit.clone()).or_default();
        if !(0. ..=1.).contains(&chance)
            || max_stack == 0
            || rolls.is_empty() && matches!(condition, RollCondition::Miss)
        {
            return Err(format!("invalid loot roll for {unit}: {item}").into());
        }
        let source = if group {
            if !pip
                .loot_pools
                .values()
                .any(|p| p.groups.contains_key(&item))
            {
                return Err(format!("missing loot group {item} for {unit}").into());
            }
            DropSource::Group(item)
        } else {
            if !pip.resident_items.fixed.contains_key(&item) {
                return Err(format!("missing loot item {item} for {unit}").into());
            }
            DropSource::Item {
                id: item,
                max_stack,
            }
        };
        rolls.push(DropRoll {
            chance,
            condition,
            source,
        });
    }
    Ok(())
}

fn recipes(data: &Path, catalog: &Catalog, pip: &PipTable) -> Result<Vec<Recipe>> {
    let growth = &pip.progression;
    let mut plans = pip
        .entries
        .get(&Kind::Item)
        .ok_or("missing inventory items")?
        .values()
        .filter(|item| item.category == "scheme")
        .map(|item| item.id.as_str())
        .collect::<BTreeSet<_>>();
    let is_item = |id: &str| catalog.find(Kind::Item, id, 0).is_some();
    let mut ingredients = BTreeMap::<String, Vec<(String, u32)>>::new();
    for (plan, item, count) in read::<(String, String, u32)>(&data.join("ingredients.csv"))? {
        let materials = ingredients.entry(plan.clone()).or_default();
        if !is_item(&item) || count == 0 || materials.iter().any(|(id, _)| id == &item) {
            return Err(format!("invalid ingredient {item} for {plan}").into());
        }
        materials.push((item, count));
    }
    let mut recipes = Vec::new();
    type Row = (
        String,
        CraftStation,
        Kind,
        String,
        Kind,
        bool,
        u32,
        String,
        u8,
        Option<String>,
    );
    for (plan, station, kind, product, output, single, count, skill, rank, double_yield) in
        read::<Row>(&data.join("recipes.csv"))?
    {
        if !plans.remove(plan.as_str())
            || !is_item(&plan)
            || catalog.find(kind, &product, 0).is_none()
            || catalog.find(output, &product, 0).is_none()
            || single && (count != 1 || double_yield.is_some())
            || output != Kind::Item && !single
            || count == 0
            || station == CraftStation::Stove && kind != Kind::Item
        {
            return Err(format!("invalid product {product} or plan {plan}").into());
        }
        if !growth
            .find(&skill)
            .is_some_and(|a| !a.perk && rank <= tier(a.advanced, a.limit))
        {
            return Err(format!("invalid skill {skill} rank {rank} for {plan}").into());
        }
        if let Some(perk) = &double_yield
            && (!growth.find(perk).is_some_and(|a| a.perk) || count.checked_mul(2).is_none())
        {
            return Err(format!("invalid yield bonus {perk} for {plan}").into());
        }
        let materials = ingredients
            .remove(&plan)
            .ok_or_else(|| format!("duplicate recipe or missing ingredients for {plan}"))?;
        recipes.push(Recipe {
            plan,
            station,
            kind,
            product,
            output,
            single,
            double_yield,
            count,
            skill,
            rank,
            ingredients: materials,
        });
    }
    if let Some(plan) = plans.first() {
        return Err(format!("missing recipe for plan {plan}").into());
    }
    if let Some((plan, _)) = ingredients.first_key_value() {
        return Err(format!("ingredients refer to unknown recipe {plan}").into());
    }
    Ok(recipes)
}

pub(super) fn compile(
    data: &Path,
    art: &Path,
    sounds: &Path,
    catalog: &Catalog,
    quick: &[String],
) -> Result<(PipTable, super::PickupSizes)> {
    let mut pip = PipTable {
        bestiary: super::bestiary::compile(data, art)?,
        progression: growth(data)?,
        carried: read_curves(&data.join("carried.csv"))?,
        quests: super::quests::compile(data, sounds, catalog)?,
        physiology: physiology(&data.join("physiology.csv"))?,
        ..PipTable::default()
    };
    for (id, chance) in read::<(String, f32)>(&data.join("bullet_shields.csv"))? {
        if id.is_empty()
            || !(0.0..=1.0).contains(&chance)
            || pip.bullet_shields.insert(id.clone(), chance).is_some()
        {
            return Err(format!("invalid bullet shield for {id}").into());
        }
    }
    let shapes = data.with_file_name("loot_shapes.csv");
    let mut sizes = super::PickupSizes::default();
    for (name, x, y, width, height) in read::<(String, f32, f32, f32, f32)>(&shapes)? {
        let size = [width, height].map(|n| n / super::TILE);
        if !size.iter().all(|n| n.is_finite() && *n > 0.)
            || sizes.0.get(&name).is_some_and(|old| *old != size)
        {
            return Err(format!("invalid floor dimensions for {name}").into());
        }
        if !sizes.0.contains_key(&name) {
            sizes.0.insert(name.clone(), size);
        }
        if !(-0.5..=0.5).contains(&x) || !(-0.5..=0.5).contains(&y) {
            return Err(format!("invalid floor outline for {name}").into());
        }
        pip.loot_shapes.entry(name).or_default().push([x, y]);
    }
    for (name, points) in &pip.loot_shapes {
        let n = points.len();
        if !(3..=12).contains(&n)
            || (0..n).any(|i| {
                let [a, b, c] = [i, (i + 1) % n, (i + 2) % n].map(|j| points[j]);
                (b[0] - a[0]) * (c[1] - b[1]) <= (b[1] - a[1]) * (c[0] - b[0])
            })
        {
            return Err(format!("non-convex floor outline for {name}").into());
        }
    }
    for (name, curve) in &pip.carried {
        if catalog.find(Kind::Item, name, 0).is_none() || curve.values.len() != 2 {
            return Err(format!("invalid carried modifier {name}/{}", curve.target).into());
        }
    }
    for row in read::<ArmorSpec>(&data.join("armor.csv"))? {
        let levels = pip.armor.entry(row.id.clone()).or_default();
        if levels.len() != usize::from(row.level) || !(0.0..=1.0).contains(&row.qual) {
            return Err(format!("invalid armor {} level {}", row.id, row.level).into());
        }
        levels.push(row);
    }
    let invalid_status = |status: Option<Affliction>, chance: f32, seconds: u16, power: f32| {
        !(0.0..=1.0).contains(&chance)
            || status.is_some()
                && ((seconds == 0) != matches!(status, Some(Affliction::Poison))
                    || seconds > u16::MAX / rust_remains::room::REFERENCE_HZ as u16
                    || !power.is_finite()
                    || power <= 0.)
    };
    for (sample, t1, t2) in read::<(String, u32, u32)>(&data.join("weapon_loops.csv"))? {
        if t2.saturating_sub(t1) < 500
            || !sounds.join(format!("{sample}.wav")).is_file()
            || pip
                .weapon_loops
                .insert(sample.clone(), WeaponLoop { t1, t2 })
                .is_some()
        {
            return Err(format!("invalid weapon sound loop for {sample}").into());
        }
    }
    for mut row in read::<SwingSpec>(&data.join("swings.csv"))? {
        let id = &row.id;
        let sound = &mut row.sound;
        if !sound.is_empty() && !sounds.join(format!("{sound}.wav")).is_file() {
            // Prefer the named sample, retaining the existing heavy swing fallback.
            if sound == "m_large" && sounds.join("m_big.wav").is_file() {
                *sound = "m_big".into();
            } else {
                return Err(format!("missing swing sound for {id}: {sound}").into());
            }
        }
        if !row.rapid.is_finite()
            || row.rapid <= 0.
            || row.inset > row.length
            || !row.hit_sound.is_empty() && !sounds.join(format!("{}.wav", row.hit_sound)).is_file()
            || !row.crit.is_finite()
            || row.crit < 0.
            || !row.crit_damage.is_finite()
            || row.crit_damage < 0.
            || !row.prepare.is_empty() && !sounds.join(format!("{}.wav", row.prepare)).is_file()
            || invalid_status(row.status, row.chance, row.seconds, row.power)
            || !(0.0..=1.0).contains(&row.bleed_chance)
            || !row.bleed.is_finite()
            || row.bleed < 0.
            || (row.bleed > 0.) != (row.bleed_chance > 0.)
        {
            return Err(format!("invalid swing data for {id}").into());
        }
        pip.swings.entry(id.clone()).or_default().push(row);
    }
    for row in read::<TossSpec>(&data.join("toss.csv"))? {
        let stack = catalog
            .find(Kind::Item, &row.id, 0)
            .map(|id| catalog.get(id).role);
        if !matches!(stack, Some(rust_remains::catalog::Role::Throwable))
            || row.ticks <= 3
            || row.pulses == 0
            || row.rapid <= 0.
            || row.speed <= 0.
            || row.radius <= 0.
            || !row.crit.is_finite()
            || row.crit < 0.
            || invalid_status(row.status, row.chance, row.seconds, row.power)
            || !row.sensor.is_finite()
            || row.sensor < 0.
            || pip.toss.contains_key(&row.id)
        {
            return Err(format!("invalid throwable {}", row.id).into());
        }
        for sound in [&row.sound, &row.fall, &row.warning]
            .into_iter()
            .filter(|s| !s.is_empty())
        {
            fs::metadata(sounds.join(format!("{sound}.wav")))?;
        }
        // Mines are independent units in combat, outside the creature table.
        if row.motion.placed() {
            pip.targets.insert(
                row.id.clone(),
                CombatTarget {
                    dexterity: 5.,
                    traits: Vec::new(),
                    mechanism: None,
                },
            );
        }
        pip.toss.insert(row.id.clone(), row);
    }
    for spell in read::<SpellSpec>(&data.join("spells.csv"))? {
        if !sounds.join(format!("{}.wav", spell.sound)).is_file()
            || [
                spell.cooldown,
                spell.magic,
                spell.mana,
                spell.radius,
                spell.distance,
            ]
            .into_iter()
            .any(|x| !x.is_finite() || x < 0.)
        {
            return Err(format!("invalid auxiliary spell {}", spell.id).into());
        }
        pip.spells.insert(spell.id.clone(), spell);
    }
    for row in read::<RangedSpec>(&data.join("ranged.csv"))? {
        if row.rapid <= 0.
            || row.speed <= 0.
            || !row.turn.is_finite()
            || row.turn < 0.
            || invalid_status(row.status, row.chance, row.seconds, row.power)
            || row.stream > 2
            || (row.radius > 0.) != (row.splash > 0.)
            || [
                row.precision,
                row.anti_precision,
                row.radius,
                row.splash,
                row.penetration,
                row.crit,
                row.crit_damage,
                row.turn_active,
                row.gravity,
                row.acceleration,
            ]
            .into_iter()
            .any(|n| !n.is_finite() || n < 0.)
            || !row.prepare.is_empty() && !sounds.join(format!("{}.wav", row.prepare)).is_file()
            || !sounds.join(format!("{}.wav", row.sound)).is_file()
        {
            return Err(format!("invalid direct attack for {}", row.id).into());
        }
        pip.ranged.entry(row.id.clone()).or_default().push(row);
    }
    for (id, cost, shots, precision, anti_precision, deviation, vision, melee, hide_chance) in
        read::<(String, f32, u8, f32, f32, f32, f32, bool, bool)>(&data.join("sats.csv"))?
    {
        if shots == 0
            || cost <= 0.
            || [precision, anti_precision, deviation, vision]
                .into_iter()
                .any(|value| !value.is_finite() || value < 0.)
        {
            return Err(format!("invalid S.A.T.S. action for {id}").into());
        }
        pip.sats.entry(id).or_default().push(SatsSpec {
            cost,
            shots,
            precision,
            anti_precision,
            deviation,
            vision,
            melee,
            hide_chance,
        });
    }
    type TargetRow = (
        String,
        f32,
        String,
        Option<f32>,
        Option<f32>,
        Option<f32>,
        Option<f32>,
    );
    for (id, dexterity, traits, fire, cryo, spark, emp) in
        read::<TargetRow>(&data.join("sats_targets.csv"))?
    {
        let mechanism = match [fire, cryo, spark, emp] {
            [None, None, None, None] => None,
            [Some(fire), Some(cryo), Some(spark), Some(emp)]
                if [fire, cryo, spark, emp]
                    .iter()
                    .all(|v| v.is_finite() && *v >= 0.) =>
            {
                Some(MechanismDefense {
                    fire,
                    cryo,
                    spark,
                    emp,
                })
            }
            _ => return Err(format!("invalid mechanism protection {id}").into()),
        };
        let profile = CombatTarget {
            dexterity,
            traits: traits.split_terminator(',').map(str::to_owned).collect(),
            mechanism,
        };
        if !dexterity.is_finite()
            || dexterity < 0.
            || pip.targets.insert(id.clone(), profile).is_some()
        {
            return Err(format!("invalid combat target {id}").into());
        }
    }
    let ui = art.join("pip");
    for (id, x, y, w, h) in read::<(String, f32, f32, f32, f32)>(&ui.join("layout.csv"))? {
        fs::metadata(ui.join(format!("{id}.png")))?;
        pip.layout.insert(id, [x, y, w, h]);
    }
    for (id, x, y, w, h) in read::<(String, f32, f32, f32, f32)>(&ui.join("maps.csv"))? {
        pip.layout.insert(id, [x, y, w, h]);
    }
    for key in [
        "numb4_icon",
        "numb6_icon",
        "numb7_icon",
        "map_world",
        "map_local",
        "shadow",
        "screen",
        "frame",
        "page_border",
        "right_panel",
        "work_main",
        "work_main_active",
        "journal",
        "journal_active",
        "journal_row",
        "journal_icon0",
        "journal_icon1",
        "journal_icon2",
        "journal_icon3",
        "journal_list",
        "journal_text",
        "save_main",
        "save_main_active",
        "save_row",
        "save_file",
    ] {
        if !pip.layout.contains_key(key) {
            return Err(format!("missing {key}, repeat the full import").into());
        }
    }
    for table in [
        ui.join("fields.csv"),
        art.join("story/fields.csv"),
        data.with_file_name("sats").join("text.csv"),
    ] {
        for (id, x, y, w, h, size, color, align) in
            read::<(String, f32, f32, f32, f32, f32, String, Align)>(&table)?
        {
            let [_, r, g, b] = u32::from_str_radix(&color, 16)?.to_be_bytes();
            // PipPageInfo.setSubPages widens the left pane for the map.
            if matches!(id.as_str(), "journal_title" | "journal_info") {
                pip.fields.insert(
                    id.replacen("journal_", "world_", 1),
                    Field {
                        rect: [x + 126., y, w - 126., h],
                        size,
                        rgb: [r, g, b],
                        align,
                    },
                );
            }
            pip.fields.insert(
                id,
                Field {
                    rect: [x, y, w, h],
                    size,
                    rgb: [r, g, b],
                    align,
                },
            );
        }
    }
    for key in [
        "work_main",
        "vault_name",
        "vault_carried",
        "vault_mass",
        "vault_total",
        "pip_error_title",
        "pip_error_info",
        "journal",
        "journal_empty",
        "journal_name",
        "journal_title",
        "journal_info",
        "bestiary_name",
        "bestiary_count",
        "save_main",
        "save_file",
        "save_slot",
        "save_player",
        "save_land",
        "save_date",
        "save_label",
        "save_stamp",
        "save_info",
        "numb1",
        "numb2",
        "numb3",
        "numb4",
        "numb5",
        "numb6",
        "numb7",
        "numb8",
        "pickup",
        "hud_info",
        "imp_title",
        "imp_text",
        "satsTopText",
        "satsUnit",
        "satsOdText",
    ] {
        if !pip.fields.contains_key(key) {
            return Err(format!("missing text style {key}, run the art export").into());
        }
    }
    for item in read::<Entry>(&data.join("pip.csv"))? {
        if item.pickup_color > 9 {
            return Err(format!("unknown pickup text color for {}", item.id).into());
        }
        if item.kind == Kind::Armor && (item.max_hp == 0 || !pip.armor.contains_key(&item.id)) {
            return Err(format!("missing armor data or durability for {}", item.id).into());
        }
        if item.kind == Kind::Item {
            let growth = &pip.progression;
            if item.category == "book" && growth.book(&item.id, &item.perk).is_none() {
                return Err(format!("missing ability for book {}", item.id).into());
            }
            if !item.perk.is_empty()
                && (item.category == "pot" || !item.reading.is_empty())
                && !growth.find(&item.perk).is_some_and(|a| {
                    a.perk && (item.perk_limit == 0 || u16::from(item.perk_limit) == a.limit)
                })
            {
                return Err(format!("invalid perk {} for {}", item.perk, item.id).into());
            }
        }
        for sound in [&item.sound, &item.fall, &item.reload_sound] {
            if !sound.is_empty() && !sounds.join(format!("{sound}.wav")).is_file() {
                return Err(format!("missing sound {sound} for {}", item.id).into());
            }
        }
        if !item.fall.is_empty() {
            pip.floor.insert(item.id.clone(), sizes.get(&item.id)?);
        }
        if pip
            .entries
            .entry(item.kind)
            .or_default()
            .insert(item.id.clone(), item)
            .is_some()
        {
            return Err("duplicate inventory metadata".into());
        }
    }
    for mut image in read::<Preview>(&art.join("details/index.csv"))? {
        fs::metadata(art.join("details").join(&image.path))?;
        image.path = image
            .path
            .strip_suffix(".png")
            .ok_or("invalid detail artwork")?
            .to_owned();
        pip.previews
            .insert((image.symbol.clone(), image.frame), image);
    }
    let mut masks = read::<String>(&art.join("held/masks.csv"))?
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>();
    for mut model in read::<Model>(&art.join("held/index.csv"))? {
        fs::metadata(art.join("held").join(&model.path))?;
        model.has_glow_mask = masks.remove(&model.path);
        if model.has_glow_mask {
            fs::metadata(art.join("held/mask").join(&model.path))?;
        }
        model.path = model
            .path
            .strip_suffix(".png")
            .ok_or("invalid world artwork")?
            .to_owned();
        pip.held.insert((model.symbol.clone(), model.frame), model);
    }
    if !masks.is_empty() {
        return Err("unmatched levitation masks".into());
    }
    if let Some(items) = pip.entries.get(&Kind::Item) {
        for item in items.values().filter(|item| item.ammo_modifier.is_some()) {
            if items
                .get(&item.base)
                .is_none_or(|base| base.category != "a")
            {
                return Err(format!("missing base ammo {} for {}", item.base, item.id).into());
            }
        }
    }
    let mut icons = read::<(String, String)>(&art.join("hud/quick_item.csv"))?
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    for id in quick {
        if catalog.find(Kind::Item, id, 0).is_none() {
            return Err(format!("unknown quick item {id}").into());
        }
        let path = icons
            .remove(id)
            .ok_or_else(|| format!("missing quick item art for {id}"))?;
        fs::metadata(art.join(&path).with_extension("png"))?;
        pip.quick_items.push(QuickItem {
            id: id.clone(),
            art: path,
        });
    }
    loot_pools(data, &sizes, sounds, catalog, &mut pip)?;
    pip.vendors = read(&data.join("vendors.csv"))?;
    for (actor, id, count) in read::<(String, String, u32)>(&data.join("clinic_parts.csv"))? {
        if count == 0 || catalog.find(Kind::Item, &id, 0).is_none() {
            return Err(format!("invalid clinic material {id}").into());
        }
        pip.clinic_parts.entry(actor).or_default().push((id, count));
    }
    pip.destinations = read(&data.join("destinations.csv"))?;
    for offer in &pip.vendors {
        if catalog.find(offer.kind, &offer.id, offer.variant).is_none()
            || !(1.0..=f64::from(u32::MAX)).contains(&offer.count)
            || !offer.price.is_finite()
            || offer.price <= 0.
            || !offer.weight.is_finite()
            // A one-entry random group is selected directly, even at zero weight.
            || offer.weight < 0.
            || (offer.weight == 0. && offer.group.is_empty())
            || !offer.min_difficulty.is_finite()
            || offer.min_difficulty < 0.
        {
            return Err(format!("invalid offer {} at {}", offer.id, offer.vendor).into());
        }
    }
    pip.recipes = recipes(data, catalog, &pip)?;
    super::consumables::compile(data, &mut pip)?;
    for (_, entry) in catalog.entries() {
        if !pip
            .entries
            .get(&entry.role.kind())
            .is_some_and(|items| items.contains_key(entry.name.as_ref()))
        {
            return Err(format!("no inventory data for {}", entry.name).into());
        }
        if let Detail::Image { symbol, frame, .. } = &entry.detail {
            let key = (symbol.to_string(), *frame);
            if !pip.previews.contains_key(&key) {
                return Err(format!("missing preview {symbol} frame {frame}").into());
            }
            if symbol.as_ref() != "itemIco" && !pip.held.contains_key(&key) {
                return Err(format!("missing equipped model {symbol} frame {frame}").into());
            }
        }
    }
    println!(
        "Pip-Buck: {} UI elements, {} previews, {} held models, {} recipes",
        pip.layout.len(),
        pip.previews.len(),
        pip.held.len(),
        pip.recipes.len()
    );
    Ok((pip, sizes))
}
