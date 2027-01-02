//! Inventory selection and its world-time transition. Menus can change the
//! selection while the world is paused. Only the fixed schedule advances it.
use crate::catalog::{Catalog, Definition, Id, Kind, Role};
#[cfg(feature = "physics")]
use crate::pip_data::PipData;
use bevy::prelude::*;
use std::{collections::BTreeMap, time::Duration};

#[cfg(feature = "physics")]
pub(crate) mod quick;
#[cfg(feature = "client")]
mod save;
mod vault;
#[cfg(feature = "client")]
pub(crate) use save::{InventorySave, ItemKey};

// Flash and the save format require a signed count for the entire stack,
// including the portion kept in the vault.
const MAX_STACK: u32 = i32::MAX as u32;

#[derive(Clone, Copy, Debug, Default)]
pub struct SelectionRules {
    pub action_blocked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelectionSource {
    Ordinary,
    /// The equipment row or its linked ammo stack may reveal the weapon.
    #[cfg(feature = "client")]
    EquipmentList,
}

/// Derived from the story state on entry and restore. The forced defense
/// does not teach a spell or overwrite the player's own spell binding.
#[derive(Debug, Default, Clone)]
enum Form {
    #[default]
    Normal,
    Rat,
    Alicorn {
        shield: Option<Id>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    NotOwned,
    WrongCategory,
    Hidden,
    WrongForm,
    ActionBlocked,
}

#[derive(Debug, Clone)]
struct Owned {
    id: Id,
    // The inventory item and equipment row of one spell share a shortcut.
    item: Option<Id>,
    respect: Respect,
    armor_level: u8,
    durability: f32,
}

#[cfg_attr(feature = "client", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Respect {
    Unused,
    Hidden,
    Used,
}

#[cfg_attr(feature = "client", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Clone, Copy)]
pub enum Mark {
    New,
    More,
}

impl Mark {
    fn lifetime(self) -> Duration {
        Duration::from_secs(match self {
            Self::New => 15 * 60,
            Self::More => 5 * 60,
        })
    }
}

#[derive(Debug, Clone)]
struct Switch {
    target: Option<Id>,
    elapsed: Duration,
}

impl Switch {
    const TOTAL: Duration = Duration::from_secs(1);

    fn attached(&self) -> bool {
        self.elapsed * 3 >= Self::TOTAL * 2
    }
}

#[derive(Component, Default, Debug, Clone)]
#[cfg_attr(feature = "physics", require(quick::QuickSlot))]
pub struct Inventory {
    form: Form,
    paint: Option<Id>,
    quantities: BTreeMap<Id, u32>,
    vault: BTreeMap<Id, u32>,
    recent: BTreeMap<Id, (Mark, Duration)>,
    #[cfg(feature = "physics")]
    pub(crate) magazines: crate::magazine::Magazines,
    // One instance per base definition. A variant changes the instance's art
    // and stats, and cannot turn into a second slot for the same weapon.
    gear: BTreeMap<Id, Owned>,
    // All equipment references use base ids. Resolve the current variant at
    // the API boundary so an upgrade preserves selections and bindings.
    shortcuts: BTreeMap<u8, Id>,
    /// UnitPlayer.changeWeaponNow remembers the last equipped item of each
    /// quick-hand type. Only explicit favorites are written to a save.
    #[cfg(feature = "physics")]
    quick_hands: [Option<Id>; 2],
    held: Option<Id>,
    spell: Option<Id>,
    worn: Option<Id>,
    accessory: Option<Id>,
    switching: Option<Switch>,
}

impl Inventory {
    pub fn armor_level(&self, id: Id) -> u8 {
        self.gear.get(&id).map_or(0, |owned| owned.armor_level)
    }

    #[cfg(feature = "physics")]
    pub(crate) fn upgrade_armor(&mut self, id: Id) -> bool {
        let Some(owned) = self.gear.get_mut(&id) else {
            return false;
        };
        let Some(next) = owned.armor_level.checked_add(1) else {
            return false;
        };
        owned.armor_level = next;
        true
    }

    pub fn alicorn(&self) -> bool {
        matches!(self.form, Form::Alicorn { .. })
    }

    pub fn set_alicorn(&mut self, catalog: &Catalog, active: bool) {
        if self.alicorn() == active {
            return;
        }
        if active {
            self.worn = None;
            self.form = Form::Alicorn {
                shield: catalog.find(Kind::Weapon, "sp_mshit", 0),
            };
        } else {
            // UnitPlayer.alicornOff switches to unarmed immediately, even
            // if a regular weapon was in hand. Favorites stay bound.
            self.form = Form::Normal;
            self.disarm();
        }
    }

    fn disarm(&mut self) {
        self.paint = None;
        self.held = None;
        self.switching = None;
        #[cfg(feature = "physics")]
        self.reset_action();
    }

    #[cfg(feature = "physics")]
    pub(crate) fn set_rat(&mut self, enabled: bool) {
        if self.alicorn() || enabled == self.rat_form() {
            return;
        }
        self.form = if enabled { Form::Rat } else { Form::Normal };
        if enabled {
            self.disarm();
        }
    }

    pub(crate) fn rat_form(&self) -> bool {
        matches!(self.form, Form::Rat)
    }

    pub(crate) fn available_in_form(&self, def: &Definition) -> bool {
        if self.rat_form() {
            false
        } else if self.alicorn() {
            def.role != Role::Spell
        } else {
            !def.alicorn_only
        }
    }

    /// Invent.addBegin / addMin and UnitPlayer.attach for a new character.
    /// A skipped tutorial starts the same timed switch used for later picks.
    pub fn new_game(catalog: &Catalog, skip: bool) -> Self {
        let lookup = |kind, name: &str| {
            catalog
                .find(kind, name, 0)
                .unwrap_or_else(|| panic!("missing starting {kind:?} {name}"))
        };
        let mut bag = Self::default();
        let uniform = lookup(Kind::Armor, "pip");
        bag.add_gear(catalog, uniform, None);
        bag.worn = Some(uniform);
        if skip {
            let first = lookup(Kind::Weapon, "r32");
            let melee = lookup(Kind::Weapon, "mont");
            for id in [
                first,
                lookup(Kind::Weapon, "rech"),
                melee,
                lookup(Kind::Weapon, "bat"),
            ] {
                bag.add_gear(catalog, id, None);
            }
            for (name, count) in [
                ("p32", 16),
                ("money", 50),
                ("pot0", 1),
                ("pot1", 1),
                ("screwdriver", 1),
            ] {
                bag.quantities.insert(lookup(Kind::Item, name), count);
            }
            bag.bind_shortcut(melee, 1);
            bag.bind_shortcut(first, 2);
            bag.begin_switch(Some(first));
        }
        bag
    }

    pub fn gear(&self) -> impl Iterator<Item = (Id, bool)> + '_ {
        self.gear_rows(|item| self.quantity(item) > 0)
    }

    // The weapons page remembers discovered throwables even when the last
    // charge is spent. Stock, weight and trading still use actual quantities.
    #[cfg(feature = "client")]
    pub(crate) fn pip_gear<'a>(
        &'a self,
        catalog: &'a Catalog,
    ) -> impl Iterator<Item = (Id, bool)> + 'a {
        self.gear_rows(move |item| {
            catalog.get(item).role == Role::Throwable || self.quantity(item) > 0
        })
    }

    fn gear_rows<'a>(
        &'a self,
        include: impl Fn(Id) -> bool + 'a,
    ) -> impl Iterator<Item = (Id, bool)> + 'a {
        self.gear
            .values()
            .filter(move |owned| owned.item.is_none_or(&include))
            .map(|owned| (owned.id, owned.respect == Respect::Hidden))
    }

    #[cfg(feature = "physics")]
    pub(crate) fn weighed_gear(&self) -> impl Iterator<Item = Id> + '_ {
        self.gear()
            .filter_map(|(id, hidden)| (!hidden).then_some(id))
    }

    /// All carried gear and stacks. Each throwable or scroll appears once
    /// with its stack count, even when bound to a weapon slot.
    pub fn contents(&self) -> impl Iterator<Item = (Id, u32)> + '_ {
        self.gear
            .values()
            .filter(|owned| owned.item.is_none())
            .map(|owned| (owned.id, 1))
            .chain(self.stacks())
    }

    /// Carried stacks only. Removing the last unit also removes the entry.
    pub fn stacks(&self) -> impl Iterator<Item = (Id, u32)> + '_ {
        self.quantities.iter().map(|(&id, &count)| (id, count))
    }

    #[cfg(feature = "physics")]
    pub(crate) fn owned_variant(&self, id: Id) -> Option<Id> {
        self.gear.get(&id.base()).map(|item| item.id)
    }

    /// Current fraction of maximum durability, in the range 0..=1.
    pub fn durability(&self, id: Id) -> Option<f32> {
        self.equipment(id).map(|o| o.durability)
    }

    fn equipment(&self, id: Id) -> Option<&Owned> {
        self.gear.get(&id.base()).filter(|o| o.id == id)
    }

    #[cfg(feature = "physics")]
    pub(crate) fn max_hp(catalog: &Catalog, data: &PipData, id: Id) -> u32 {
        let def = catalog.get(id);
        let entry = data.entry(def);
        if def.variant == 0 {
            entry.max_hp
        } else {
            entry.variant_max_hp
        }
    }

    /// PipPageVend lists owned outfits and visible equipment. Consumable
    /// throwables share a gear slot but have no individual condition to fix.
    #[cfg(feature = "physics")]
    pub(crate) fn repair_condition(
        &self,
        catalog: &Catalog,
        data: &PipData,
        id: Id,
    ) -> Option<(u32, u32)> {
        let item = self.equipment(id)?;
        if item.item.is_some()
            || item.respect == Respect::Hidden
            || !matches!(catalog.get(id).role, Role::Equipment | Role::Outfit)
        {
            return None;
        }
        let max = Self::max_hp(catalog, data, id);
        (max > 0).then(|| ((item.durability * max as f32).round() as u32, max))
    }

    #[cfg(feature = "physics")]
    pub(crate) fn repair_gear(
        &mut self,
        catalog: &Catalog,
        data: &PipData,
        id: Id,
        points: u32,
    ) -> bool {
        let Some((hp, max)) = self.repair_condition(catalog, data, id) else {
            return false;
        };
        if points == 0 || hp >= max {
            return false;
        }
        let slot = self.gear.get_mut(&id.base()).unwrap();
        slot.durability = hp.saturating_add(points).min(max) as f32 / max as f32;
        true
    }

    /// Round a pickup to whole condition points. A duplicate weapon adds
    /// the repairable share of the weaker copy to the stronger one. Return
    /// its incoming condition relative to the retained model for salvage.
    #[cfg(feature = "physics")]
    pub(crate) fn merge_condition(
        &mut self,
        catalog: &Catalog,
        data: &PipData,
        id: Id,
        condition: f32,
        repair: Option<f32>,
    ) -> f32 {
        let owned = self.gear.get_mut(&id.base()).expect("owned drop");
        let max = Self::max_hp(catalog, data, owned.id) as f32;
        let incoming = (Self::max_hp(catalog, data, id) as f32 * condition).round();
        let hp = if let Some(rate) = repair {
            let old = (owned.durability * max).round();
            old.max(incoming) + (old.min(incoming) * rate).round()
        } else {
            incoming
        };
        owned.durability = (hp / max).clamp(0., 1.);
        incoming / max
    }

    /// Armor.hp is an int. Exactly zero remains equipped until the next
    /// hit takes the truncated value below zero.
    #[cfg(feature = "physics")]
    pub(crate) fn wear_armor(&mut self, id: Id, max: u32, loss: f32) -> bool {
        let Some(base) = self.worn else {
            return false;
        };
        let armor = self.gear.get_mut(&base).expect("worn armor");
        if armor.id != id || max == 0 {
            return false;
        }
        let max = max as f32;
        let hp = ((armor.durability * max).round() - loss).trunc();
        armor.durability = (hp / max).clamp(0., 1.);
        if hp < 0. {
            self.worn = None;
            return true;
        }
        false
    }

    /// WClub.crash wears a melee item on contact. The caller supplies the
    /// event's point cost. A depleted item stays equipped until changed.
    #[cfg(feature = "physics")]
    pub(crate) fn wear(
        &mut self,
        catalog: &Catalog,
        data: &PipData,
        gear: Id,
        points: u32,
        training: bool,
    ) {
        if training || self.alicorn() {
            return;
        }
        let det = self
            .ammo_id(gear)
            .map_or(0, |ammo| data.entry(catalog.get(ammo)).det);
        if let Ok(item) = self.owned(catalog, gear) {
            let max = Self::max_hp(catalog, data, gear) as f32;
            let hp = (item.durability * max).round();
            item.durability = ((hp - points as f32 - det as f32) / max).clamp(0., 1.);
        }
    }

    pub fn quantity(&self, id: Id) -> u32 {
        self.quantities.get(&id).copied().unwrap_or(0)
    }

    pub fn consume_one(&mut self, id: Id) -> bool {
        self.remove_up_to(id, 1) != 0
    }

    /// Match total recovery to the uncovered deficit. Once healing in progress
    /// covers it, match only the immediate dose to the current wound.
    #[cfg(feature = "physics")]
    pub(crate) fn healing_item(
        &self,
        catalog: &Catalog,
        data: &PipData,
        heal: &str,
        need: f32,
        pending: f32,
        heal_mult: f32,
    ) -> Option<Id> {
        let urgent = heal == "hp" && need - pending < 1.;
        let target = if urgent { need } else { need - pending };
        self.stacks()
            .filter_map(|(id, _)| {
                let entry = data.entry(catalog.get(id));
                if entry.heal != heal {
                    return None;
                }
                let recovery = if heal == "mana" {
                    entry.mana
                } else {
                    let (hp, gradual) = entry.hp_recovery(heal_mult);
                    if urgent {
                        if hp <= 0. {
                            return None;
                        }
                        hp
                    } else {
                        hp + gradual
                    }
                };
                Some((id, (recovery - target).abs()))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(id, _)| id)
    }

    /// GUI.showSelector and Weapon.avail. Keep the current selection even
    /// when it can no longer be used. The list is sorted by skill then level.
    #[cfg(feature = "client")]
    pub(crate) fn selectable_gear(
        &self,
        catalog: &Catalog,
        data: &PipData,
        restricted: impl Fn(&crate::pip_data::Entry) -> bool,
    ) -> Vec<Id> {
        let mut choices = Vec::new();
        let selected = self.selected();
        for owned in self.gear.values() {
            let id = owned.id;
            let def = catalog.get(id);
            if def.role != Role::Equipment
                || !self.available_in_form(def)
                || owned.respect == Respect::Hidden
            {
                continue;
            }
            if Some(id) != selected {
                let entry = data.entry(def);
                if owned.durability <= 0. || restricted(entry) {
                    continue;
                }
                let mag = entry.magazine(def.variant);
                if data.toss.contains_key(&entry.id) {
                    // WThrow uses the throwable's own stack as a one-shot magazine.
                    let stack = owned
                        .item
                        .or_else(|| catalog.find(Kind::Item, &def.name, 0));
                    if stack.is_none_or(|item| self.quantity(item) == 0) {
                        continue;
                    }
                } else if mag.capacity > 0 && entry.uses_reserves() {
                    let ammo = self
                        .ammo_id(id)
                        .or_else(|| catalog.find(Kind::Item, &entry.ammo, 0));
                    if ammo.is_none_or(|ammo| self.quantity(ammo) < mag.cost) {
                        continue;
                    }
                }
            }
            choices.push(id);
        }
        choices.sort_by_key(|&id| {
            let entry = data.entry(catalog.get(id));
            (entry.skill, entry.rank)
        });
        choices
    }

    pub(crate) fn remove_up_to(&mut self, id: Id, limit: u32) -> u32 {
        let Some(count) = self.quantities.get_mut(&id) else {
            return 0;
        };
        let amount = limit.min(*count);
        *count -= amount;
        if *count == 0 {
            // Invent.minusItem leaves the favorite in place. An empty stack
            // cannot be activated until the same item is collected again.
            self.quantities.remove(&id);
            if self.paint == Some(id) {
                self.paint = None;
            }
            self.recent.remove(&id);
        }
        amount
    }

    pub(crate) fn stack_space(&self, id: Id) -> u32 {
        MAX_STACK - self.materials(id)
    }

    pub(crate) fn add_stack(&mut self, id: Id, amount: u32) {
        let amount = amount.min(self.stack_space(id));
        if amount > 0 {
            *self.quantities.entry(id).or_default() += amount;
        }
    }

    /// Quest.close uses Invent.remWeapon for a consumable equipment goal.
    /// The inventory owns every selection and binding to the base definition.
    #[cfg(feature = "physics")]
    pub(crate) fn hand_over(&mut self, catalog: &Catalog, data: &PipData, id: Id) -> bool {
        let base = id.base();
        let Some(owned) = self.gear.remove(&base) else {
            return false;
        };
        self.retire_load(catalog, data, owned.id);
        if self.held == Some(base) {
            self.held = None;
        }
        if self
            .switching
            .as_ref()
            .is_some_and(|s| s.target == Some(base))
        {
            // The outgoing weapon may already be hidden. Stow it instead
            // of restoring it as the selected weapon on quest hand-in.
            self.retarget_switch(None);
        }
        self.shortcuts.retain(|_, bound| *bound != base);
        for hand in &mut self.quick_hands {
            if *hand == Some(base) {
                *hand = None;
            }
        }
        self.recent.remove(&owned.id);
        true
    }

    fn current(&self, base: Option<Id>) -> Option<Id> {
        base.map(|id| self.gear[&id].id)
    }

    pub fn held(&self) -> Option<Id> {
        self.current(self.held)
    }

    pub fn selected(&self) -> Option<Id> {
        self.current(self.switching.as_ref().map_or(self.held, |s| s.target))
    }

    pub fn spell(&self) -> Option<Id> {
        match self.form {
            Form::Normal => self.current(self.spell),
            Form::Rat => None,
            Form::Alicorn { shield } => shield,
        }
    }

    /// The same equipped spell appears as a book in Items and a cast in Weapons.
    #[cfg(feature = "physics")]
    pub(crate) fn spell_item(&self) -> Option<Id> {
        self.gear.get(&self.spell()?)?.item
    }

    pub fn worn(&self) -> Option<Id> {
        self.current(self.worn)
    }

    pub fn accessory(&self) -> Option<Id> {
        self.current(self.accessory)
    }

    pub fn toggle_armor(&mut self, catalog: &Catalog, id: Id) -> bool {
        if self.alicorn() {
            return false;
        }
        let slot = match catalog.get(id).role {
            Role::Outfit => &mut self.worn,
            Role::Accessory => &mut self.accessory,
            _ => return false,
        };
        let base = id.base();
        let Some(owned) = self.gear.get(&base).filter(|o| o.id == id) else {
            return false;
        };
        if *slot == Some(base) {
            *slot = None;
        } else if catalog.get(id).role == Role::Accessory || owned.durability > 0. {
            *slot = Some(base);
        } else {
            return false;
        }
        true
    }

    fn binding_key(&self, id: Id) -> Option<Id> {
        self.gear
            .iter()
            .find(|(_, o)| o.id == id || o.item == Some(id))
            .map(|(&base, _)| base)
            .or_else(|| self.quantities.contains_key(&id).then_some(id))
    }

    pub fn shortcut(&self, id: Id) -> Option<u8> {
        self.shortcuts.iter().find_map(|(&slot, &key)| {
            self.bound_items(Some(key))
                .any(|item| item == id)
                .then_some(slot)
        })
    }

    pub fn slot(&self, slot: u8) -> Option<Id> {
        #[cfg(feature = "physics")]
        if slot == 31 {
            return self.spell();
        }
        #[cfg(feature = "physics")]
        if matches!(slot, 29 | 30)
            && let Some(base) = self.quick_hands[usize::from(slot - 29)]
            && !self.shortcuts.contains_key(&slot)
        {
            return self.gear.get(&base).map(|o| o.id);
        }
        self.shortcut_items(slot).next()
    }

    /// The first item is activated. Its linked stack, if any, shows the
    /// same binding in the inventory. Automatic quick hands have no label.
    pub(crate) fn shortcut_items(&self, slot: u8) -> impl Iterator<Item = Id> + use<> {
        self.bound_items(self.shortcuts.get(&slot).copied())
    }

    fn bound_items(&self, key: Option<Id>) -> impl Iterator<Item = Id> + use<> {
        let gear = key.and_then(|id| self.gear.get(&id));
        let active = match gear {
            Some(owned) => Some(owned.id),
            None => key.filter(|id| self.quantities.contains_key(id)),
        };
        active.into_iter().chain(gear.and_then(|owned| owned.item))
    }

    #[cfg(feature = "physics")]
    pub(crate) fn remember_hand(&mut self, catalog: &Catalog, data: &PipData, id: Id) {
        if Self::accepts_slot(catalog, data, id, 29) {
            let auxiliary = !data.toss.contains_key(catalog.get(id).name.as_ref());
            let index = usize::from(auxiliary);
            if !self.shortcuts.contains_key(&(29 + index as u8)) {
                self.quick_hands[index] = Some(id.base());
            }
        }
    }

    #[cfg(feature = "physics")]
    pub(crate) fn accepts_slot(catalog: &Catalog, data: &PipData, id: Id, slot: u8) -> bool {
        let def = catalog.get(id);
        let name = def.name.as_ref();
        match slot {
            1..=24 => true,
            25..=28 => {
                matches!(def.role, Role::Spell | Role::SpellItem) && data.spells.contains_key(name)
            }
            // Invent.favItem allows either active type in either quick hand.
            29 | 30 => {
                !def.alicorn_only
                    && matches!(def.role, Role::Equipment | Role::Throwable)
                    && (data.toss.contains_key(name)
                        || data
                            .ranged
                            .get(name)
                            .is_some_and(|r| r.first().is_some_and(|s| !s.cast.is_empty())))
            }
            _ => false,
        }
    }

    /// General favorites, direct spells and quick hands. Repeating
    /// a binding clears it, moving it replaces the destination in one step.
    pub fn bind_shortcut(&mut self, id: Id, slot: u8) -> bool {
        if !matches!(slot, 1..=30) {
            return false;
        }
        let Some(key) = self.binding_key(id) else {
            return false;
        };
        let clear = self.shortcuts.get(&slot) == Some(&key);
        #[cfg(feature = "physics")]
        if matches!(slot, 29 | 30) {
            self.quick_hands[usize::from(slot - 29)] = None;
        }
        self.shortcuts.retain(|_, value| *value != key);
        if !clear {
            self.shortcuts.insert(slot, key);
        }
        true
    }

    pub fn is_switching(&self) -> bool {
        self.switching.is_some()
    }

    #[cfg(feature = "physics")]
    pub(crate) fn upgrade_weapon(&mut self, catalog: &Catalog, id: Id, variant: Id) -> bool {
        if catalog.get(id).role != Role::Equipment
            || catalog.get(id).variant != 0
            || variant.base() != id
            || variant == id
            || self.owned_variant(id) != Some(id)
        {
            return false;
        }
        self.add_gear(catalog, variant, None);
        true
    }

    fn add_gear(&mut self, catalog: &Catalog, id: Id, item: Option<Id>) -> bool {
        let base = id.base();
        if let Some(owned) = self.gear.get_mut(&base) {
            if catalog.get(id).role.kind() == Kind::Armor {
                return false;
            }
            if catalog.get(id).variant > catalog.get(owned.id).variant {
                #[cfg(feature = "physics")]
                self.magazines.register(id, Some(owned.id));
                owned.id = id;
                // Weapon.updVariant reads the new stats, including full HP.
                owned.durability = 1.;
            }
            owned.item = item.or(owned.item);
            return false;
        }
        #[cfg(feature = "physics")]
        if catalog.get(id).role == Role::Equipment {
            self.magazines.register(id, None);
        }
        self.gear.insert(
            base,
            Owned {
                id,
                item,
                armor_level: 0,
                respect: if catalog.get(id).role.kind() == Kind::Weapon {
                    Respect::Unused
                } else {
                    Respect::Used
                },
                durability: 1.0,
            },
        );
        true
    }

    /// Receive one entry. Learning a spell and collecting a throwable also
    /// expose a selection in the equipment list. Ordinary names never do.
    pub fn take(
        &mut self,
        catalog: &Catalog,
        id: Id,
        rules: SelectionRules,
    ) -> Result<(), Refused> {
        self.take_drop(catalog, id, 1, 1., Duration::ZERO, rules)
    }

    /// A single world pickup, including its actual condition and stack size.
    /// Pickup flags expire on the real clock even when the simulation is paused.
    pub fn take_drop(
        &mut self,
        catalog: &Catalog,
        id: Id,
        count: u32,
        condition: f32,
        now: Duration,
        rules: SelectionRules,
    ) -> Result<(), Refused> {
        let definition = catalog.get(id);
        if count == 0 {
            return Ok(());
        }
        if definition.role.kind() == Kind::Item && definition.name.as_ref() != "money" {
            let mark = if self.quantity(id) == 0 {
                Mark::New
            } else {
                self.recent.get(&id).map_or(Mark::More, |(mark, _)| *mark)
            };
            self.recent.insert(id, (mark, now + mark.lifetime()));
        }
        let fresh = self.store_item(catalog, id, count, condition)?;
        if fresh
            && definition.role == Role::Equipment
            && self.held.is_none()
            && !self.is_switching()
        {
            // Flash keeps the spray can in currentWeapon too.
            if self.paint.is_some() {
                return Ok(());
            }
            let _ = self.select(catalog, id, rules);
        }
        Ok(())
    }

    fn link_item(&mut self, catalog: &Catalog, id: Id) {
        let gear = catalog
            .find(Kind::Weapon, &catalog.get(id).name, 0)
            .expect("validated gear link");
        self.add_gear(catalog, gear, Some(id));
    }

    /// Add inventory contents without pickup notifications or changing the active weapon.
    /// Returns true for a newly acquired piece of equipment.
    fn store_item(
        &mut self,
        catalog: &Catalog,
        id: Id,
        count: u32,
        condition: f32,
    ) -> Result<bool, Refused> {
        if count == 0 {
            return Ok(false);
        }
        let definition = catalog.get(id);
        match definition.role {
            Role::Internal | Role::Spell => return Err(Refused::WrongCategory),
            Role::Equipment | Role::Outfit | Role::Accessory => {
                let fresh = self.add_gear(catalog, id, None);
                if fresh {
                    self.gear
                        .get_mut(&id.base())
                        .expect("just inserted")
                        .durability = condition.clamp(0., 1.);
                }
                return Ok(fresh);
            }
            Role::Stack => self.add_stack(id, count),
            Role::SpellItem | Role::Throwable => {
                if definition.role == Role::SpellItem {
                    self.quantities.insert(id, 1);
                } else {
                    self.add_stack(id, count);
                }
                self.link_item(catalog, id);
            }
        }
        Ok(false)
    }

    pub fn mark(&self, id: Id) -> Option<Mark> {
        if self
            .equipment(id)
            .is_some_and(|gear| gear.respect == Respect::Unused)
        {
            return Some(Mark::New);
        }
        self.recent.get(&id).map(|&(mark, _)| mark)
    }

    pub fn expire_marks(&mut self, now: Duration) {
        self.recent.retain(|_, (_, until)| now <= *until);
    }

    pub fn read_mark(&mut self, id: Id) -> bool {
        let mut changed = self.recent.remove(&id).is_some();
        if let Some(gear) = self.gear.get_mut(&id.base())
            && gear.id == id
            && gear.respect == Respect::Unused
        {
            gear.respect = Respect::Used;
            changed = true;
        }
        changed
    }

    fn owned(&mut self, catalog: &Catalog, id: Id) -> Result<&mut Owned, Refused> {
        if catalog.get(id).role.kind() != Kind::Weapon {
            return Err(Refused::WrongCategory);
        }
        self.gear
            .get_mut(&id.base())
            .filter(|slot| slot.id == id)
            .ok_or(Refused::NotOwned)
    }

    #[cfg(feature = "physics")]
    pub(crate) fn hidden(&self, id: Id) -> bool {
        self.gear
            .get(&id.base())
            .is_some_and(|owned| owned.respect == Respect::Hidden)
    }

    pub fn set_hidden(&mut self, catalog: &Catalog, id: Id, hidden: bool) -> Result<(), Refused> {
        self.owned(catalog, id)?.respect = if hidden {
            Respect::Hidden
        } else {
            Respect::Used
        };
        if hidden && self.current(self.spell) == Some(id) {
            self.spell = None;
        }
        if hidden && self.selected() == Some(id) {
            self.retarget_switch(None);
        }
        Ok(())
    }

    pub fn select(
        &mut self,
        catalog: &Catalog,
        id: Id,
        rules: SelectionRules,
    ) -> Result<(), Refused> {
        self.select_weapon(catalog, id, rules, SelectionSource::Ordinary)
    }

    /// A visible equipment-list row can reveal itself. Shortcuts and the
    /// weapon picker cannot, and a failed selection must leave it hidden.
    pub(crate) fn select_weapon(
        &mut self,
        catalog: &Catalog,
        id: Id,
        rules: SelectionRules,
        source: SelectionSource,
    ) -> Result<(), Refused> {
        if rules.action_blocked {
            return Err(Refused::ActionBlocked);
        }
        // Invent.useItem and the spell shortcut both call changeSpell. Resolve
        // the item to the owned cast before checking visibility and form.
        let def = catalog.get(id);
        let id = if def.role == Role::SpellItem {
            if self.quantity(id) == 0 {
                return Err(Refused::NotOwned);
            }
            catalog
                .find(Kind::Weapon, &def.name, 0)
                .expect("validated spell link")
        } else {
            id
        };
        let entry = catalog.get(id);
        let available = self.available_in_form(entry);
        let owned = self.owned(catalog, id)?;
        let hidden = owned.respect == Respect::Hidden;
        if hidden && source == SelectionSource::Ordinary {
            return Err(Refused::Hidden);
        }
        if !available {
            return Err(Refused::WrongForm);
        }
        if hidden || entry.role == Role::Spell {
            owned.respect = Respect::Used;
        }
        let base = id.base();
        if entry.role == Role::Spell {
            self.spell = (self.spell != Some(base)).then_some(base);
        } else if self.selected() == Some(id) {
            // Repeating the selected row toggles it off even before it is held.
            self.retarget_switch(None);
        } else {
            self.retarget_switch(Some(base));
        }
        Ok(())
    }

    #[cfg(feature = "physics")]
    pub(crate) fn stow(&mut self) {
        self.paint = None;
        if self.selected().is_some() {
            self.retarget_switch(None);
        }
    }

    #[cfg(feature = "physics")]
    pub(crate) fn equip_paint(&mut self, id: Id) {
        if self.quantity(id) > 0 && matches!(self.form, Form::Normal) {
            self.begin_switch(None);
            self.paint = Some(id);
        }
    }

    #[cfg(feature = "client")]
    pub(crate) fn selected_paint(&self) -> Option<Id> {
        self.paint
    }

    #[cfg(feature = "physics")]
    pub(crate) fn active_paint(&self) -> Option<Id> {
        self.paint.filter(|_| !self.is_switching())
    }

    fn retarget_switch(&mut self, target: Option<Id>) {
        // Before attachment this is still the same change animation. A new
        // target (including no weapon) need not start stowing from scratch.
        let elapsed = self
            .switching
            .as_ref()
            .filter(|s| !s.attached())
            .map(|s| s.elapsed);
        self.begin_switch(target);
        // Reselecting the outgoing weapon before detach keeps it in hand.
        // Clear the superseded paint or ammo choice just like any other switch.
        if self.held == target {
            self.switching = None;
        } else if let Some(elapsed) = elapsed {
            self.switching.as_mut().unwrap().elapsed = elapsed;
        }
    }

    fn begin_switch(&mut self, target: Option<Id>) {
        #[cfg(feature = "physics")]
        if self.switching.as_ref().map_or(self.held, |s| s.target) != target {
            self.cancel_ammo_choice();
        }
        self.paint = None;
        self.switching = Some(Switch {
            target,
            elapsed: Duration::ZERO,
        });
    }

    #[cfg(feature = "physics")]
    pub(crate) fn finish_switch(&mut self) {
        self.advance(Switch::TOTAL);
    }

    fn advance(&mut self, delta: Duration) {
        let Some(switch) = &mut self.switching else {
            return;
        };
        // UnitPlayer.actions, neutral speed. At 30 Hz the reference detaches
        // at 10, attaches at 20, and unlocks at 30. Round only the cumulative
        // boundaries, so three phases do not cost an extra simulation tick.
        switch.elapsed += delta;
        if switch.attached() {
            self.held = switch.target;
            if let Some(gear) = self.held.and_then(|id| self.gear.get_mut(&id))
                && gear.respect == Respect::Unused
            {
                gear.respect = Respect::Used;
            }
        } else if switch.elapsed * 3 >= Switch::TOTAL {
            self.held = None;
        }
        if switch.elapsed >= Switch::TOTAL {
            self.switching = None;
        }
    }
}

pub(crate) fn advance_switches(
    time: Res<Time<Fixed>>,
    mut inventories: Query<(Entity, &mut Inventory)>,
    #[cfg(feature = "physics")] sats: Query<&crate::play::sats::Sats>,
) {
    for (_player, mut inventory) in &mut inventories {
        if inventory.is_switching() {
            let delta = time.delta();
            #[cfg(feature = "physics")]
            let delta = match (sats.get(_player), inventory.selected()) {
                (Ok(sats), Some(id)) => sats.switch_time(id, delta),
                _ => delta,
            };
            inventory.advance(delta);
        }
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled inventory"]
fn handing_in_a_pending_weapon_cannot_reselect_a_hidden_one() {
    let (catalog, data) = crate::content::inventory_tables();
    let mut bag = Inventory::new_game(catalog, true);
    bag.finish_switch();
    let old = bag.held().unwrap();
    let pistol = catalog.find(Kind::Weapon, "wquest1", 0).unwrap();
    bag.take(catalog, pistol, default()).unwrap();
    bag.select(catalog, pistol, default()).unwrap();
    bag.set_hidden(catalog, old, true).unwrap();
    assert_eq!(bag.selected(), Some(pistol));
    assert!(
        bag.selectable_gear(catalog, data, |_| false)
            .contains(&pistol)
    );
    assert!(bag.hand_over(catalog, data, pistol));
    let loaded = bag.snapshot(catalog).restore(catalog, data).unwrap();
    assert_eq!(loaded.held(), None);
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled inventory"]
fn paint_and_weapon_shortcuts_share_the_main_hand() {
    let (catalog, data) = crate::content::inventory_tables();
    let paint = catalog
        .entries()
        .find(|(_, def)| def.role == Role::Stack && data.entry(def).paint.is_some())
        .unwrap()
        .0;
    let mut bag = Inventory::new_game(catalog, true);
    bag.finish_switch();
    bag.take(catalog, paint, default()).unwrap();
    bag.equip_paint(paint);
    let gun = bag.slot(2).unwrap();
    bag.select(catalog, gun, default()).unwrap();
    assert_eq!((bag.held(), bag.active_paint()), (Some(gun), None));

    bag.equip_paint(paint);
    bag.finish_switch();
    let next = catalog.find(Kind::Weapon, "zebr", 0).unwrap();
    bag.take(catalog, next, default()).unwrap();
    assert_eq!((bag.selected(), bag.active_paint()), (None, Some(paint)));
}

#[cfg(all(test, feature = "client"))]
#[test]
fn rejected_selection_keeps_the_hidden_weapon_and_current_loadout() {
    let catalog = Catalog::fixture(&[("weapon", Role::Equipment), ("other", Role::Equipment)]);
    let id = catalog.grant_id("weapon").unwrap();
    let mut bag = Inventory::default();
    let other = catalog.grant_id("other").unwrap();
    assert_eq!(bag.select(&catalog, id, default()), Err(Refused::NotOwned));
    bag.take(&catalog, id, default()).unwrap();
    bag.set_hidden(&catalog, id, true).unwrap();
    bag.take(&catalog, other, default()).unwrap();
    assert_eq!(bag.select(&catalog, id, default()), Err(Refused::Hidden));
    bag.form = Form::Rat;
    assert_eq!(
        bag.select_weapon(&catalog, id, default(), SelectionSource::EquipmentList),
        Err(Refused::WrongForm)
    );
    assert!(bag.hidden(id));
    assert_eq!(bag.selected(), Some(other));
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled inventory"]
fn spell_items_share_selection_with_shortcuts() {
    let (catalog, _) = crate::content::inventory_tables();
    let mut bag = Inventory::default();
    for (book, def) in catalog
        .entries()
        .filter(|(_, def)| def.role == Role::SpellItem)
    {
        let cast = catalog.find(Kind::Weapon, &def.name, 0).unwrap();
        bag.take(catalog, book, default()).unwrap();
        bag.select(catalog, book, default()).unwrap();
        assert_eq!(bag.spell_item(), Some(book));
        assert_eq!(bag.slot(31), Some(cast));
        assert!(bag.bind_shortcut(book, 1));
        let bound = bag.slot(1).unwrap();
        assert_eq!(bound, cast);
        assert!(bag.shortcut_items(1).eq([cast, book]));
        bag.select(catalog, bound, default()).unwrap();
        assert_eq!(bag.spell(), None);
        assert_eq!(bag.quantity(book), 1);
    }
    assert!(bag.slot(1).is_some());
}
