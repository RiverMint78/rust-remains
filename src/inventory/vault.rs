//! The vault travels with the character. Only carried quantities participate
//! in everyday item use, ammunition checks, trading and quick slots.
use super::*;

impl Inventory {
    pub fn stored(&self, id: Id) -> u32 {
        self.vault.get(&id).copied().unwrap_or(0)
    }

    #[cfg(feature = "client")]
    pub(crate) fn vault_stacks(&self) -> impl Iterator<Item = (Id, u32)> + '_ {
        self.vault.iter().map(|(&id, &n)| (id, n))
    }

    #[cfg(feature = "client")]
    pub(crate) fn restore_vault(
        &mut self,
        id: Id,
        count: u32,
        catalog: &Catalog,
        data: &PipData,
    ) -> Result<(), String> {
        let def = catalog.get(id);
        if count == 0
            || count > MAX_STACK - self.quantity(id)
            || !matches!(def.role, Role::Stack | Role::Throwable)
            || data.entry(def).vault_tab == 0
            || self.vault.contains_key(&id)
            || def.role == Role::Throwable && !self.gear.values().any(|g| g.item == Some(id))
        {
            return Err(format!("invalid or duplicate vault stack {}", def.name));
        }
        self.vault.insert(id, count);
        Ok(())
    }

    /// The numeric field is the desired stored total. Transfers leave gear,
    /// favorites and pickup rewards alone, even if the carried stack empties.
    #[cfg(any(feature = "client", test))]
    pub(crate) fn set_stored(&mut self, id: Id, desired: u32) {
        let previous = self.stored(id);
        if desired > previous {
            let moved = self.remove_up_to(id, desired - previous);
            self.update_vault(id, previous + moved);
        } else {
            // Release the stored capacity before moving the stack into the bag.
            self.update_vault(id, desired);
            self.add_stack(id, previous - desired);
        }
    }

    #[cfg(any(feature = "physics", test))]
    fn update_vault(&mut self, id: Id, count: u32) {
        if count == 0 {
            self.vault.remove(&id);
        } else {
            self.vault.insert(id, count);
        }
    }

    pub(crate) fn materials(&self, id: Id) -> u32 {
        self.quantity(id) + self.stored(id)
    }

    /// Called only after all recipe requirements have passed.
    #[cfg(feature = "physics")]
    pub(crate) fn spend_material(&mut self, id: Id, count: u32) {
        let shortfall = count - self.remove_up_to(id, count);
        if shortfall > 0 {
            self.update_vault(id, self.stored(id) - shortfall);
        }
    }
}

#[cfg(feature = "physics")]
#[test]
fn vault_and_carried_items_share_one_limit_even_on_withdrawal() {
    let c = Catalog::fixture(&[("caps", Role::Stack)]);
    let id = c.grant_id("caps").unwrap();
    let mut bag = Inventory::default();
    bag.add_stack(id, u32::MAX);
    bag.set_stored(id, 20);
    bag.add_stack(id, 1);
    assert_eq!(bag.quantity(id), MAX_STACK - 20);
    bag.set_stored(id, 0);
    assert_eq!(bag.quantity(id), MAX_STACK);
    assert_eq!(bag.stored(id), 0);
}
