//! Stable equipment choices and quantities. A save never resumes player input.
mod flash;
use super::*;
use crate::magazine::save::LoadSave;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ItemKey {
    kind: Kind,
    name: Box<str>,
    variant: u8,
}

impl ItemKey {
    pub(crate) fn new(catalog: &Catalog, id: Id) -> Self {
        let def = catalog.get(id);
        Self {
            kind: def.role.kind(),
            name: def.name.clone(),
            variant: def.variant,
        }
    }

    pub(crate) fn resolve(&self, catalog: &Catalog, data: &PipData) -> Result<Id, String> {
        catalog
            .find(self.kind, &self.name, self.variant)
            .filter(|_| {
                data.entries
                    .get(&self.kind)
                    .is_some_and(|entries| entries.contains_key(self.name.as_ref()))
            })
            .ok_or_else(|| format!("unknown inventory entry {self:?}"))
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Stack {
    key: ItemKey,
    count: u32,
}

#[derive(Debug, Serialize, Deserialize)]
struct Gear {
    key: ItemKey,
    item: Option<ItemKey>,
    respect: Respect,
    durability: f32,
    equipped: bool,
    load: Option<LoadSave>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct InventorySave {
    stacks: Vec<Stack>,
    gear: Vec<Gear>,
    shortcuts: Vec<(u8, ItemKey)>,
}

impl Inventory {
    pub(crate) fn snapshot(&self, catalog: &Catalog) -> InventorySave {
        let key = |id| ItemKey::new(catalog, id);
        // Resolve a switch to its selected slot even between detach and attach.
        let weapon = self.switching.as_ref().map_or(self.held, |s| s.target);
        let equipped = [weapon, self.spell, self.worn, self.accessory];
        let stacks = self
            .stacks()
            .map(|(id, count)| Stack {
                key: key(id),
                count,
            })
            .collect();
        let gear = self
            .gear
            .iter()
            .map(|(&base, owned)| Gear {
                key: key(owned.id),
                item: owned.item.map(key),
                respect: if weapon == Some(base) && owned.respect == Respect::Unused {
                    Respect::Used
                } else {
                    owned.respect
                },
                durability: owned.durability,
                equipped: equipped.contains(&Some(base)),
                load: self.magazines.save_load(catalog, owned.id),
            })
            .collect();
        let shortcuts = self
            .shortcuts
            .iter()
            .map(|(&slot, &id)| (slot, key(self.gear.get(&id).map_or(id, |o| o.id))))
            .collect();
        InventorySave {
            stacks,
            gear,
            shortcuts,
        }
    }
}

impl InventorySave {
    pub(crate) fn outfit(&self, catalog: &Catalog) -> Option<&str> {
        self.gear
            .iter()
            .find(|g| {
                g.equipped
                    && g.key.kind == Kind::Armor
                    && catalog
                        .find(Kind::Armor, &g.key.name, g.key.variant)
                        .is_some_and(|id| catalog.get(id).role == Role::Outfit)
            })
            .map(|g| g.key.name.as_ref())
    }

    pub(crate) fn restore(self, catalog: &Catalog, data: &PipData) -> Result<Inventory, String> {
        // Build a new inventory without pickup events or automatic equip.
        let mut bag = Inventory::default();
        let resolve = |key: ItemKey| key.resolve(catalog, data);
        for stack in self.stacks {
            let id = resolve(stack.key)?;
            let def = catalog.get(id);
            if def.role.kind() != Kind::Item
                || !(1..=MAX_STACK).contains(&stack.count)
                || def.role == Role::SpellItem && stack.count != 1
                || bag.quantities.insert(id, stack.count).is_some()
            {
                return Err(format!("invalid or duplicate stack {}", def.name));
            }
        }
        for gear in self.gear {
            let id = resolve(gear.key)?;
            let base = id.base();
            let def = catalog.get(id);
            let slot = match def.role {
                Role::Equipment => &mut bag.held,
                Role::Spell => &mut bag.spell,
                Role::Outfit => &mut bag.worn,
                Role::Accessory => &mut bag.accessory,
                _ => return Err(format!("not equipment: {}", def.name)),
            };
            if !(0.0..=1.0).contains(&gear.durability)
                || def.role.kind() == Kind::Armor && gear.respect != Respect::Used
                || gear.equipped && slot.is_some()
                || bag.gear.contains_key(&base)
            {
                return Err(format!("invalid or duplicate equipment {}", def.name));
            }
            if gear.equipped {
                *slot = Some(base);
            }
            let item = gear.item.map(resolve).transpose()?;
            if let Some(link) = item {
                let linked = catalog.get(link);
                if def.name != linked.name
                    || !matches!(
                        (def.role, linked.role),
                        (Role::Spell, Role::SpellItem) | (Role::Equipment, Role::Throwable)
                    )
                {
                    return Err(format!("bad inventory link for {}", def.name));
                }
            } else if def.role == Role::Spell {
                return Err(format!("missing spell item for {}", def.name));
            }
            bag.gear.insert(
                base,
                Owned {
                    id,
                    item,
                    armor_level: 0,
                    durability: gear.durability,
                    respect: gear.respect,
                },
            );
            bag.magazines.restore_load(catalog, data, id, gear.load)?;
        }
        for (id, _) in bag.stacks() {
            let def = catalog.get(id);
            if matches!(def.role, Role::SpellItem | Role::Throwable)
                && !bag.gear.values().any(|o| o.item == Some(id))
            {
                return Err(format!("missing equipment for {}", def.name));
            }
        }
        for (slot, key) in self.shortcuts {
            let id = resolve(key)?;
            // A spent stack retains its favorite until the item is found again.
            let base = if catalog.get(id).role == Role::Stack {
                id
            } else if bag.owned_variant(id) == Some(id) {
                id.base()
            } else {
                return Err(format!("missing equipment in shortcut {slot}"));
            };
            if !Inventory::accepts_slot(catalog, data, id, slot)
                || bag.shortcuts.values().any(|&key| key == base)
                || bag.shortcuts.insert(slot, base).is_some()
            {
                return Err(format!("invalid or duplicate shortcut {slot}"));
            }
        }
        if [bag.selected(), bag.spell()]
            .into_iter()
            .flatten()
            .any(|id| bag.gear[&id.base()].respect == Respect::Hidden)
        {
            return Err("hidden equipment selected".into());
        }
        Ok(bag)
    }
}

impl Inventory {
    pub(crate) fn armor_upgrades(&self, catalog: &Catalog) -> Vec<(ItemKey, u8)> {
        self.gear
            .values()
            .filter(|g| g.armor_level != 0)
            .map(|g| (ItemKey::new(catalog, g.id), g.armor_level))
            .collect()
    }

    pub(crate) fn restore_upgrades(
        &mut self,
        upgrades: Vec<(ItemKey, u8)>,
        catalog: &Catalog,
        data: &PipData,
    ) -> Result<(), String> {
        for (key, level) in upgrades {
            let id = key.resolve(catalog, data)?;
            if level == 0
                || catalog.get(id).role.kind() != Kind::Armor
                || data.armor_for(catalog.get(id), level).is_none()
            {
                return Err("invalid armor level".into());
            }
            let owned = self
                .gear
                .get_mut(&id)
                .filter(|g| g.armor_level == 0)
                .ok_or("missing or duplicate upgraded armor")?;
            owned.armor_level = level;
        }
        Ok(())
    }
}
