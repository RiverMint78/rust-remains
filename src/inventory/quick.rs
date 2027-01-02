//! A new or restored player starts at the first available item. Room changes
//! keep the player's component. Inventory alone owns all of the stack counts.
use super::{Catalog, Id, Inventory, Kind, PipData};
use crate::room::REFERENCE_HZ;
use bevy::prelude::*;

/// Resolve the source's ordered list once. Catalog IDs are sorted by name.
#[derive(Resource, Clone)]
pub(crate) struct QuickItems(std::sync::Arc<[Id]>);

impl QuickItems {
    pub fn resolve(catalog: &Catalog, data: &PipData) -> Result<Self, String> {
        data.quick_items
            .iter()
            .map(|item| {
                catalog
                    .find(Kind::Item, &item.id, 0)
                    .ok_or_else(|| format!("unknown quick item {}", item.id))
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }
}

#[derive(Component, Default, Clone)]
pub(crate) struct QuickSlot {
    index: Option<usize>,
    until: f64,
}

impl QuickSlot {
    // GUI.setItems sets t_item to 200. GUI.step hides the row at 1, even
    // while the world clock is paused. A hidden selection remains equipped.
    fn show(&mut self, now: f64) {
        self.until = now + 199. / f64::from(REFERENCE_HZ);
    }

    pub fn visible(&self, now: f64) -> Option<usize> {
        self.index.filter(|_| now < self.until)
    }

    pub fn selected(&self, items: &QuickItems) -> Option<Id> {
        self.index.map(|i| items.0[i])
    }

    pub fn cycle(&mut self, items: &QuickItems, bag: &Inventory, backwards: bool, now: f64) {
        let len = items.0.len();
        let start = self.index.map_or(0, |i| if backwards { i } else { i + 1 });
        self.index = (0..len)
            .map(|offset| {
                if backwards {
                    (start + len - 1 - offset) % len
                } else {
                    (start + offset) % len
                }
            })
            .find(|&i| bag.quantity(items.0[i]) != 0);
        self.show(now);
    }

    pub fn pickup(&mut self, items: &QuickItems, id: Id, now: f64) {
        if self.index.is_none() {
            self.index = items.0.iter().position(|&entry| entry == id);
        }
        if self.index.is_some() {
            self.show(now);
        }
    }

    pub fn spent(&self, items: &QuickItems, bag: &Inventory) -> bool {
        self.selected(items).is_some_and(|id| bag.quantity(id) == 0)
    }

    pub fn request(&mut self, items: &QuickItems, bag: &Inventory, now: f64) -> Option<Id> {
        let Some(id) = self.selected(items).filter(|&id| bag.quantity(id) > 0) else {
            // Vault transfers are not pickups. Reveal the first usable item,
            // without spending a replacement the player hasn't seen yet.
            self.cycle(items, bag, false, now);
            return None;
        };
        if self.visible(now).is_none() {
            self.show(now);
            return None;
        }
        Some(id)
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled inventory"]
fn quick_use_reveals_an_item_withdrawn_into_an_empty_bag() {
    let (catalog, data) = crate::content::inventory_tables();
    let items = QuickItems::resolve(catalog, data).unwrap();
    let id = items.0[0];
    let mut bag = Inventory::default();
    let mut quick = QuickSlot::default();
    bag.add_stack(id, 1);
    bag.set_stored(id, 1);
    quick.cycle(&items, &bag, false, 0.);
    bag.set_stored(id, 0);
    assert_eq!(quick.request(&items, &bag, 1.), None);
    assert_eq!(quick.request(&items, &bag, 2.), Some(id));
}
