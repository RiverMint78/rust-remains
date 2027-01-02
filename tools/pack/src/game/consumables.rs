//! Compile consumables, validate timers and cross-check stove recipe products.
use super::{Result, pip::read_curves, read};
use rust_remains::{
    catalog::Kind,
    pip_data::{Consumable, CraftStation, EffectPulse, PipTable, TimedEffect, UseKind},
};
use std::path::Path;

#[derive(serde::Deserialize)]
struct Timer {
    effect: String,
    meal: u8,
    stacks: u8,
    purifiable: u8,
    level2: Option<f32>,
    level3: Option<f32>,
    level4: Option<f32>,
    seconds: f32,
    value: Option<f32>,
    after: Option<String>,
    cancels: String,
    ranks: u8,
    detoxifiable: u8,
}

pub(super) fn compile(data: &Path, pip: &mut PipTable) -> Result<()> {
    for timer in read::<Timer>(&data.join("timed_effects.csv"))? {
        let id = timer.effect;
        let mut thresholds = Vec::new();
        for (index, limit) in [timer.level2, timer.level3, timer.level4]
            .into_iter()
            .enumerate()
        {
            if let Some(limit) = limit {
                if !limit.is_finite()
                    || index != thresholds.len()
                    || limit <= thresholds.last().copied().unwrap_or(0.)
                {
                    return Err(format!("invalid timer threshold for {id}").into());
                }
                thresholds.push(limit);
            }
        }
        if !timer.seconds.is_finite()
            || timer.seconds < 0.
            || usize::from(timer.ranks) <= thresholds.len()
            || timer.seconds == 0.
                && (timer.stacks != 0 || timer.after.is_some() || !thresholds.is_empty())
            || timer.value.is_some_and(|n| !n.is_finite() || n < 0.)
            || pip.timed_effects.contains_key(&id)
        {
            return Err(format!("invalid or duplicate timed effect {id}").into());
        }
        // Effect.secEffect interprets the authored value according to the
        // effect. Other values (e.g. cloak opacity) are not periodic damage.
        let dose = || {
            timer
                .value
                .ok_or_else(|| format!("missing pulse value for {id}"))
        };
        let pulse = match id.as_str() {
            "drunk" => Some(EffectPulse::Intoxication(dose()?)),
            "hydra" => Some(EffectPulse::Regeneration(dose()?)),
            "pinkcloud" => Some(EffectPulse::PinkCloud(dose()?)),
            "chemburn" => Some(EffectPulse::ChemicalBurn(dose()?)),
            "burning" => Some(EffectPulse::Burning(dose()?)),
            _ => None,
        };
        pip.timed_effects.insert(
            id,
            TimedEffect {
                meal: timer.meal != 0,
                stacks: timer.stacks != 0,
                purifiable: timer.purifiable != 0,
                detoxifiable: timer.detoxifiable != 0,
                ranks: timer.ranks,
                thresholds,
                seconds: timer.seconds,
                pulse,
                after: timer.after,
                cancels: timer
                    .cancels
                    .split_terminator('|')
                    .map(str::to_owned)
                    .collect(),
                curves: Vec::new(),
            },
        );
    }
    for (id, effect) in &pip.timed_effects {
        for next in effect.after.iter().chain(&effect.cancels) {
            if next == id || !pip.timed_effects.contains_key(next) {
                return Err(format!("invalid effect reference {next} for {id}").into());
            }
        }
    }
    for (id, curve) in read_curves(&data.join("effect_curves.csv"))? {
        let effect = pip
            .timed_effects
            .get_mut(&id)
            .ok_or_else(|| format!("unknown effect {id}"))?;
        if curve.values.len() != usize::from(effect.ranks) + 1 {
            return Err(format!("incomplete effect curve {id}/{}", curve.target).into());
        }
        effect.curves.push(curve);
    }
    type Item = (
        String,
        UseKind,
        Option<String>,
        f32,
        Option<String>,
        f32,
        bool,
        f32,
        u16,
        u16,
        u16,
    );
    let items = &pip.entries[&Kind::Item];
    for (
        id,
        kind,
        effect,
        seconds,
        pet,
        pet_heal,
        reusable,
        contamination,
        ad_min,
        ad_max,
        detox,
    ) in read::<Item>(&data.join("consumables.csv"))?
    {
        let categories: &[&str] = match kind {
            UseKind::Device => &["equip"],
            UseKind::Food | UseKind::Drink => &["food"],
            UseKind::Memory => &["sphera"],
            UseKind::Medicine => &["med", "pot", "him"],
        };
        if !items
            .get(&id)
            .is_some_and(|entry| categories.contains(&entry.category.as_str()) && entry.tab == 3)
            || pip.consumables.contains_key(&id)
            || !seconds.is_finite()
            || seconds < 0.
            || effect.is_some() != (seconds > 0.)
            || effect
                .as_ref()
                .is_some_and(|key| !pip.timed_effects.contains_key(key))
            || !pet_heal.is_finite()
            || pet_heal < 0.
            || !contamination.is_finite()
            || contamination < 0.
            || ad_min > ad_max
            || ad_max > 0
                && effect
                    .as_ref()
                    .and_then(|key| pip.timed_effects[key].after.as_ref())
                    .is_none()
            || detox > 0 && (kind != UseKind::Medicine || effect.is_some())
            || matches!(kind, UseKind::Device | UseKind::Medicine) && effect.is_none() && detox == 0
            || kind == UseKind::Memory && effect.is_some()
            || kind != UseKind::Food && pet.is_some()
            || pet.is_some() != (pet_heal > 0.)
        {
            return Err(format!("inconsistent consumable definition for {id}").into());
        }
        pip.consumables.insert(
            id,
            Consumable {
                kind,
                effect,
                seconds,
                pet,
                pet_heal,
                reusable,
                contamination,
                addiction: (ad_max > 0).then_some((ad_min, ad_max)),
                detox,
            },
        );
    }
    for recipe in pip
        .recipes
        .iter()
        .filter(|r| r.station == CraftStation::Stove)
    {
        if pip
            .consumables
            .get(&recipe.product)
            .is_none_or(|item| !matches!(item.kind, UseKind::Food | UseKind::Drink))
        {
            return Err(format!("inedible stove product {}", recipe.product).into());
        }
    }
    Ok(())
}
