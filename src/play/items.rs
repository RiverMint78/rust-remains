//! Synchronous inventory operations shared by fixed-step controls and paused menus.
use super::{
    CombatNumber, Cue, Focus, Journey, LootRolls, NumberKind, PlayerId, Vitals,
    summon::pet::Kind as Pet, treatment::Organ,
};
use crate::{
    catalog::{Catalog, Id, Kind, Role},
    inventory::{Inventory, Refused, SelectionRules, SelectionSource},
    motor::Player,
    pip_data::{CraftStation, Entry, PipData},
    room::Room,
    story::StoryState,
};
use bevy::{ecs::system::SystemParam, prelude::*};
use std::collections::BTreeMap;

mod craft;
#[cfg(feature = "client")]
pub(crate) use craft::{Job, Task};
pub use craft::{Maintenance, WorkAt, craft, maintain};
mod shortcut;
pub(super) use shortcut::install;

// Solo scripts can own the paused menu. Live commands also need control
// of the character when they arrive, including commands without a window.
pub(crate) fn can_manage(
    bag: &Inventory,
    stats: &Vitals,
    live: Option<(PlayerId, &StoryState)>,
) -> bool {
    !bag.rat_form()
        && !stats.rat_form()
        && live.is_none_or(|(id, story)| {
            stats.active()
                && !stats.pip_off()
                && !story.for_actor(id).is_some_and(StoryState::input_blocked)
        })
}

pub fn spend_points(world: &mut World, actor: Entity, pending: BTreeMap<String, u16>) -> bool {
    world
        .run_system_cached_with(invest, (actor, pending))
        .unwrap()
}

fn invest(
    In((actor, pending)): In<(Entity, BTreeMap<String, u16>)>,
    mut players: Query<(&PlayerId, &Inventory, &mut Vitals, &mut Focus)>,
    data: Res<PipData>,
    story: Res<StoryState>,
    mut sound: MessageWriter<Cue>,
) -> bool {
    let Ok((&owner, bag, mut stats, mut focus)) = players.get_mut(actor) else {
        return false;
    };
    can_manage(bag, &stats, Some((owner, &story)))
        && stats.invest_points(&data, &pending, &mut focus, &mut sound)
}

impl Vitals {
    pub(crate) fn invest_points(
        &mut self,
        data: &PipData,
        pending: &BTreeMap<String, u16>,
        focus: &mut Focus,
        sound: &mut MessageWriter<Cue>,
    ) -> bool {
        if pending.is_empty() {
            return false;
        }
        let Some(learned) = self.progress.spend(&data.progression, pending) else {
            return false;
        };
        focus.report_growth(learned, sound);
        self.recalculate(data);
        true
    }
}

pub(crate) fn report_items(
    owner: crate::play::PlayerId,
    received: impl IntoIterator<Item = (Id, u32)>,
    (catalog, data): (&Catalog, &PipData),
    mut items: MessageWriter<crate::play::ItemTaken>,
    mut triggers: MessageWriter<crate::play::Trigger>,
) {
    for (id, count) in received {
        let entry = data.entry(catalog.get(id));
        if entry.category == "impl" {
            triggers.write(crate::play::Trigger::Take(entry.id.clone(), owner));
        }
        items.write(crate::play::ItemTaken {
            owner,
            id,
            count,
            feet: None,
        });
    }
}

// UnitPlayer.changeWeapon checks attackForever even while autoAttack
// is off. The ammo selector uses initReload and has no such check.
pub(crate) fn weapon_rules(stats: &Vitals) -> SelectionRules {
    SelectionRules {
        action_blocked: !stats.can_attack() || stats.forced_attack(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ItemUse {
    Weapon(SelectionSource),
    SpellBook,
    Armor,
    Paint,
    Ammo,
    Companion(Pet),
    Station(CraftStation),
    ReturnRune,
    Rollup,
    Read,
    SkillBook,
    Consume,
    Inspect,
}

impl PipData {
    // A throwable stack selects its weapon. A spell book goes through
    // changeSpell even when its cast is also visible on the weapons page.
    pub(crate) fn item_use(
        &self,
        catalog: &Catalog,
        id: Id,
        source: SelectionSource,
    ) -> (Id, ItemUse) {
        use ItemUse::*;
        let def = catalog.get(id);
        let action = match def.role {
            Role::Equipment | Role::Spell | Role::Internal => Weapon(source),
            Role::Throwable => {
                let weapon = catalog
                    .find(Kind::Weapon, &def.name, 0)
                    .expect("validated throwable link");
                return (weapon, Weapon(source));
            }
            Role::SpellItem => SpellBook,
            Role::Outfit | Role::Accessory => Armor,
            Role::Stack => {
                let item = self.entry(def);
                match item.id.as_str() {
                    "retr" => ReturnRune,
                    "rollup" => Rollup,
                    "mworkbench" => Station(CraftStation::PortableRepair),
                    "mworklab" => Station(CraftStation::Lab),
                    "mworkexpl" => Station(CraftStation::Explosives),
                    _ if !item.reading.is_empty() => Read,
                    _ if item.paint.is_some() => Paint,
                    // Tab 5 excludes invisible ammunition like "recharg".
                    _ if item.tab == 5 => Ammo,
                    _ if item.category == "book" => SkillBook,
                    // Tab 3 encodes the source item's positive @us flag.
                    _ if item.tab == 3 => item.pet_info().map_or(Consume, Companion),
                    _ => Inspect,
                }
            }
        };
        (id, action)
    }
}

impl Entry {
    // PipPage.infoStr shows the companion for both equipment and the
    // Moonblade spell. Only equipment toggles its companion on use.
    pub(crate) fn pet_info(&self) -> Option<Pet> {
        match self.id.as_str() {
            "whistle" => Some(Pet::Phoenix),
            "owl" => Some(Pet::Owl),
            "sp_moon" => Some(Pet::Moon),
            _ => None,
        }
    }
}

#[derive(SystemParam)]
pub(crate) struct ItemData<'w> {
    pub(crate) data: Res<'w, PipData>,
    pub(crate) catalog: Res<'w, Catalog>,
    pub(crate) journey: Res<'w, Journey>,
    pub(crate) room: Res<'w, Room>,
}

impl ItemData<'_> {
    pub(crate) fn entry(&self, id: Id) -> &Entry {
        self.data.entry(self.catalog.get(id))
    }

    // Distance matters only when starting an interaction. An open page keeps
    // its target even if the player gets knocked away.
    pub(crate) fn service(
        &self,
        props: &Query<crate::play::TargetBody>,
        entity: Entity,
        approaching: Option<(PlayerId, &Player, &Vitals)>,
    ) -> Option<&crate::room::Object> {
        let body = props.get(entity).ok()?;
        let object = &self.room.objects[body.prop.0];
        let target = body.pose(object)?;
        if !object.offers_action(&self.journey) {
            return None;
        }
        if let Some((owner, player, stats)) = approaching {
            // A direct request must not skip an intervening interaction.
            if player.feet.distance_squared(target.feet) > super::REACH * super::REACH
                || !self.room.action_visible(
                    stats,
                    player.interaction_eye(&self.room),
                    target.center,
                    Some(body.prop.0),
                    false,
                )
                || super::electrical::live_contact(&self.room, body.prop.0)
                || !matches!(object.work_layer(stats), super::interaction::WorkLayer::Use)
                || owner == PlayerId::HOST
                    && object.script_on_touch
                    && !self
                        .journey
                        .campaign
                        .read()
                        .triggers
                        .contains(&format!("touch/{}", object.script))
            {
                return None;
            }
        }
        Some(object)
    }

    pub(crate) fn key(&self, id: Id) -> String {
        let it = self.entry(id);
        let prefix = match it.kind {
            Kind::Item if it.category != "e" => "item",
            Kind::Weapon if self.catalog.get(id).role == Role::Spell => "item",
            Kind::Armor => "armor",
            _ => "weapon",
        };
        format!("{prefix}/{}", it.id)
    }
    pub(crate) fn count(&self, bag: &Inventory, key: &str) -> u32 {
        self.catalog
            .find(Kind::Item, key, 0)
            .map_or(0, |id| bag.quantity(id))
    }

    fn standard_armor(&self, id: Id) -> bool {
        let def = self.catalog.get(id);
        def.role == Role::Outfit
            && self
                .data
                .armor_for(def, 0)
                .is_some_and(|armor| armor.clo == 0)
    }

    pub(crate) fn armor_locked(&self, id: Id, stats: &Vitals) -> bool {
        stats.progress.rules.limited_weight
            && !self.room.base
            && self.standard_armor(id)
            && stats.previous_armor.as_deref() != Some(self.catalog.get(id).name.as_ref())
    }
}

pub(crate) enum Remedy {
    Health,
    Mana,
    Item(Id, Option<Organ>),
}

pub(crate) enum Activation {
    // Accepted and refused uses both refresh an ordinary inventory row.
    Handled,
    Painted,
    Story,
    OpenStation(CraftStation),
    ConfirmReturn,
    Unavailable,
}

#[derive(SystemParam)]
pub(crate) struct ItemEffects<'w, 's> {
    pub(crate) commands: Commands<'w, 's>,
    pub(crate) sound: MessageWriter<'w, Cue>,
    numbers: MessageWriter<'w, CombatNumber>,
    fixed: Res<'w, Time<Fixed>>,
    pub(crate) rolls: ResMut<'w, LootRolls>,
    pub(crate) real: Res<'w, Time<Real>>,
}

impl ItemEffects<'_, '_> {
    pub(crate) fn activate(
        &mut self,
        c: &ItemData,
        (id, action): (Id, ItemUse),
        (owner, player): (PlayerId, &Player),
        bag: &mut Inventory,
        stats: &mut Vitals,
        focus: &mut Focus,
    ) -> Activation {
        use Activation::*;
        use ItemUse::*;
        let reject = |focus: &mut Focus, reason: &'static str| {
            focus.notify(reason).item = Some(id);
            Handled
        };
        match action {
            // Only the host can start a campaign dialogue or script.
            Read | Rollup if owner != PlayerId::HOST => return reject(focus, "info/coopItem"),
            ReturnRune => return ConfirmReturn,
            Companion(_) | Paint | Read | Station(_) if bag.quantity(id) == 0 => {
                return Unavailable;
            }
            Companion(_) | Paint | Armor if bag.alicorn() => {
                return reject(focus, "info/alicornNot");
            }
            Companion(pet) => stats.call_pet(pet, &c.room, focus),
            Read | Station(_) if c.journey.in_combat(owner) => {
                return reject(focus, "info/noUseCombat");
            }
            Read => {
                let it = c.entry(id);
                bag.read_mark(id);
                self.commands
                    .write_message(crate::story::StoryRequest::Dialog(it.reading.clone()));
                if let Some(perk) = c.data.progression.find(&it.perk)
                    && focus.grant_perk(&mut stats.progress, perk, &mut self.sound)
                {
                    stats.recalculate(&c.data);
                }
                return Story;
            }
            Station(station) => return OpenStation(station),
            Paint => {
                if !stats.can_attack() || bag.rat_form() {
                    return reject(focus, "info/disWeapon");
                }
                bag.equip_paint(id);
                focus.notify("info/inUse").item = Some(id);
                return Painted;
            }
            Rollup => {
                if !c.room.base {
                    return reject(focus, "info/noBase");
                }
                if !bag.consume_one(id) {
                    return Unavailable;
                }
                self.commands
                    .write_message(crate::story::StoryRequest::Script {
                        id: "smokeRollup".into(),
                        owner: String::new(),
                    });
                return Story;
            }
            Weapon(_) | SpellBook => {
                let (source, rules) = if let Weapon(source) = action {
                    (source, weapon_rules(stats))
                } else {
                    // changeSpell ignores forced attacks, unlike changeWeapon.
                    (
                        SelectionSource::Ordinary,
                        SelectionRules {
                            action_blocked: !stats.can_attack(),
                        },
                    )
                };
                let it = c.entry(id);
                let spell = matches!(c.catalog.get(id).role, Role::Spell | Role::SpellItem);
                match bag.select_weapon(&c.catalog, id, rules, source) {
                    Err(Refused::WrongForm) if bag.alicorn() => {
                        return reject(focus, "info/alicornNot");
                    }
                    Err(Refused::Hidden | Refused::WrongForm) => {
                        let reason = if spell || matches!(it.skill, 6 | 7) {
                            "info/disSpell"
                        } else {
                            "info/disWeapon"
                        };
                        return reject(focus, reason);
                    }
                    Ok(()) if spell => {
                        if let Some(book) = bag.spell_item() {
                            focus.notify("info/usedSpell").item = Some(book);
                        }
                    }
                    Ok(())
                        if bag.selected().is_some()
                            && it.weapon_confidence(&stats.progress, c.data.toss.get(&it.id))
                                == 0. =>
                    {
                        focus.notify("info/weaponSkillLevel");
                    }
                    _ => {}
                }
            }
            Armor => {
                // UnitPlayer.changeArmor checks combat before either slot.
                if c.journey.in_combat(owner) {
                    return reject(focus, "info/noChArmor");
                }
                if c.armor_locked(id, stats) {
                    return reject(focus, "info/noChArmor2");
                }
                if !bag.toggle_armor(&c.catalog, id) {
                    return reject(focus, "info/brokenArmor");
                }
                if stats.sync_equipment(bag, &c.catalog) {
                    stats.recalculate(&c.data);
                }
                if stats.progress.rules.limited_weight
                    && bag.worn() == Some(id)
                    && c.standard_armor(id)
                {
                    stats.previous_armor = Some(c.entry(id).id.clone());
                }
            }
            SkillBook | Consume
                if stats.progress.rules.limited_weight
                    && !c.room.base
                    && (action == SkillBook || c.entry(id).category == "sphera") =>
            {
                return reject(focus, "info/noBase");
            }
            SkillBook if c.journey.in_combat(owner) => return reject(focus, "info/noUseCombat"),
            SkillBook => self.read_book(c, id, bag, stats, focus),
            Consume if owner != PlayerId::HOST && c.entry(id).difficulty_card.is_some() => {
                return reject(focus, "info/coopItem");
            }
            Consume => {
                let result =
                    stats.consume(bag, &c.catalog, &c.data, id, c.journey.in_combat(owner));
                self.treatment_feedback(c, id, player, result, focus);
            }
            Ammo => bag.choose_ammo(&c.catalog, &c.data, id),
            Inspect => {}
        }
        Handled
    }

    fn read_book(
        &mut self,
        c: &ItemData,
        id: Id,
        bag: &mut Inventory,
        stats: &mut Vitals,
        focus: &mut Focus,
    ) {
        let entry = c.entry(id);
        let p = &mut stats.progress;
        let abilities = &c.data.progression;
        let Some(spent) = c.catalog.find(Kind::Item, "lbook", 0) else {
            return;
        };
        let Some(mut ability) = abilities.book(&entry.id, &entry.perk) else {
            return;
        };
        if !ability.perk && p.points(&ability.id) >= ability.limit {
            // At the cap there is one roll, even if the chosen post skill
            // is also at its limit. This bypasses the manual spending gate.
            let post = self
                .rolls
                .rng()
                .choice(["attack", "defense", "knowl"])
                .unwrap();
            let Some(fallback) = abilities.find(post) else {
                return;
            };
            ability = fallback;
        }
        if !bag.consume_one(id) {
            return;
        }
        bag.add_stack(spent, 1);
        if ability.perk {
            focus.grant_perk(p, ability, &mut self.sound);
        } else if p.points(&ability.id) < ability.limit {
            focus.reward("info/skillUp", format!("eff/{}", ability.id), 1);
            self.sound.write(Cue("skill".into(), 1.));
            let mut learned = Vec::new();
            p.add_skill(ability, 1, &mut learned);
            focus.report_growth(learned, &mut self.sound);
        } else {
            focus.notify("info/noSkill");
        }
        stats.recalculate(&c.data);
    }

    pub(crate) fn treat(
        &mut self,
        c: &ItemData,
        remedy: Remedy,
        (owner, player, bag, stats): (PlayerId, &Player, &mut Inventory, &mut Vitals),
        focus: &mut Focus,
    ) {
        let (group, need, pending) = match remedy {
            Remedy::Health => (
                "hp",
                stats.max_health - stats.health - stats.radiation,
                stats.healing,
            ),
            Remedy::Mana => ("mana", stats.max_magic_health - stats.magic_health, 0.),
            Remedy::Item(id, target) => {
                // PipPageStat calls usePotion directly. The inventory's
                // combat restriction on eating does not apply to this page.
                let result = stats.consume_at(bag, &c.catalog, &c.data, id, false, target);
                return self.treatment_feedback(c, id, player, result, focus);
            }
        };
        if need < 1. {
            if matches!(remedy, Remedy::Health) {
                focus.notify("info/noHeal");
                if stats.radiation > 1. {
                    focus.notify("info/useAntirad");
                }
            }
            return;
        }
        if let Some(id) =
            bag.healing_item(&c.catalog, &c.data, group, need, pending, stats.heal_mult)
        {
            let request = c.data.item_use(&c.catalog, id, SelectionSource::Ordinary);
            self.activate(c, request, (owner, player), bag, stats, focus);
        } else {
            focus.notify("info/noSuitablePot");
        }
    }

    fn treatment_feedback(
        &mut self,
        c: &ItemData,
        id: Id,
        player: &Player,
        result: Result<crate::play::treatment::Recovery, crate::play::treatment::Refusal>,
        focus: &mut Focus,
    ) {
        use crate::play::treatment::{Kind, Refusal};
        let recovery = match result {
            Ok(applied) => applied,
            Err(reason) => {
                let message = match reason {
                    Refusal::Unavailable => return,
                    Refusal::Message(key) => key,
                    Refusal::Alicorn => "info/alicornNot",
                    Refusal::Combat => "info/noUseCombat",
                    Refusal::NotNeeded => "info/noMedic",
                    Refusal::NoInjury => "info/noHeal",
                    Refusal::Medicine(required) => {
                        focus.reward("info/needSkill", "eff/medic".into(), required.into());
                        return;
                    }
                };
                focus.notify(message).item = Some(id);
                return;
            }
        };
        let it = c.entry(id);
        let center = player.center(&c.room);
        if let Some((key, value)) = recovery.notice {
            let n = focus.notify(key);
            n.item = Some(id);
            n.value = value;
        }
        let message = match recovery.kind {
            Kind::Permanent(change) => {
                focus.report_growth([change], &mut self.sound);
                "info/heal"
            }
            Kind::Cleanse(ended) => {
                for effect in ended {
                    if let Some(fx) =
                        focus.effect_ended(&effect, c.data.timed_effects[&effect].meal, center)
                    {
                        self.commands.write_message(fx);
                    }
                }
                "info/heal"
            }
            Kind::Repair(weapon, condition) => {
                let notice = focus.notify("info/repairWeapon");
                notice.item = Some(weapon);
                notice.value = Some(condition);
                return;
            }
            Kind::Difficulty(level) => {
                #[cfg(feature = "client")]
                self.commands.run_system_cached(super::rescale_difficulty);
                focus.notify("info/changeDif").name = Some(format!("gui/dif{level}"));
                return;
            }
            Kind::Medicine => "info/heal",
            Kind::Transform => {
                self.commands
                    .write_message(crate::play::PlayerEmission::Transform(center));
                "info/heal"
            }
            Kind::Organ => "info/usedheal",
            Kind::Food => "info/usedfood",
            Kind::Drink => "info/usedfood2",
            Kind::Memory(learned) => {
                focus.notify("info/skillPoint");
                self.sound.write(Cue("skill".into(), 1.));
                focus.report_growth(learned, &mut self.sound);
                return;
            }
            Kind::Device { started } => {
                if started && let Some(effect) = &c.data.consumables[&it.id].effect {
                    focus.notify(format!("eff_start/{effect}"));
                }
                return;
            }
        };
        focus.notify(message).item = Some(id);
        for (kind, amount) in [
            (NumberKind::Potion, recovery.hp),
            (NumberKind::Radiation, -recovery.radiation),
            (NumberKind::MagicHealth, recovery.magic),
        ] {
            self.recovery_number(center, kind, amount);
        }
        if !it.sound.is_empty() {
            self.sound.write(Cue(it.sound.clone(), 1.));
        }
    }

    pub(crate) fn recovery_number(&mut self, center: Vec2, kind: NumberKind, amount: f32) {
        if amount.abs() >= 0.5 {
            self.numbers.write(CombatNumber {
                kind,
                center,
                amount,
                time: self.fixed.elapsed_secs_f64(),
            });
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/play/items.rs"]
mod tests;
