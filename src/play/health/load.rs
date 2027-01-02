//! Invent.calcMass and Pers.invMassParam use five independent allowances.
//! Only limited-inventory campaigns pay for traversing the item tables.
use super::*;
use crate::{
    catalog::{Id, Role},
    pip_data::Entry,
};

#[derive(Default, Clone)]
pub(super) struct Load {
    mass: [f32; 5],
    pub(super) burden: u8,
    recovery: f32,
    fragile: Vec<Id>,
}

fn group(entry: &Entry) -> usize {
    if entry.kind == GoodKind::Weapon {
        usize::from(entry.category == "w6")
    } else {
        match entry.vault_tab {
            1 => 2,
            2 => 3,
            _ => 4,
        }
    }
}

impl Inventory {
    pub(crate) fn mass(&self, catalog: &Catalog, pip: &PipData) -> [f32; 5] {
        let mut mass = [0.; 5];
        for id in self.weighed_gear() {
            let def = catalog.get(id);
            if matches!(def.role, Role::Equipment | Role::Spell) {
                let entry = pip.entry(def);
                mass[group(entry)] += entry.mass;
            }
        }
        for (id, count) in self.stacks() {
            let def = catalog.get(id);
            if def.role.kind() == GoodKind::Item {
                let entry = pip.entry(def);
                mass[group(entry)] += entry.mass * count as f32;
            }
        }
        mass
    }
}

impl Vitals {
    #[cfg(feature = "client")]
    pub(crate) fn carried_mass(
        &self,
        bag: &Inventory,
        catalog: &Catalog,
        data: &PipData,
    ) -> [(f32, f32); 5] {
        // Inventory can change with fixed time paused in the PipBuck.
        let weight = bag.mass(catalog, data);
        let limits = self.limits();
        std::array::from_fn(|i| (weight[i], limits[i]))
    }

    pub(crate) fn limits(&self) -> [f32; 5] {
        [
            ("maxmW", 7.),
            ("maxmM", 3.),
            ("maxm1", 40.),
            ("maxm2", 1000.),
            ("maxm3", 500.),
        ]
        .map(|(key, n)| self.bonuses.value(key, n))
    }

    pub(super) fn update_load(&mut self, bag: &Inventory, catalog: &Catalog, data: &PipData) {
        self.load.mass = bag.mass(catalog, data);
        if self.load.fragile.is_empty() {
            self.load.fragile.extend(
                data.entries[&GoodKind::Item]
                    .values()
                    .filter(|it| {
                        it.vault_tab == 1
                            && it.mass > 0.
                            && it.perk.is_empty()
                            && data.floor.contains_key(&it.id)
                    })
                    .filter_map(|it| catalog.find(GoodKind::Item, &it.id, 0)),
            );
        }
        self.update_burden();
    }

    fn burden(&self, [w, _, _, ammo, junk]: [f32; 5]) -> u8 {
        let [max_w, _, _, max_ammo, max_junk] = self.limits();
        [
            w > max_w,
            w > max_w + 2.,
            w > max_w + 4.,
            ammo > max_ammo,
            ammo > 1.2 * max_ammo,
            junk > max_junk,
            junk > 1.2 * max_junk,
        ]
        .into_iter()
        .map(u8::from)
        .sum()
    }

    /// The world map and travel checks must use the current bag: the player
    /// can put items away while the simulation (including Load) is paused.
    pub(crate) fn travel_burden(&self, mass: impl FnOnce() -> [f32; 5]) -> u8 {
        if self.alicorn || !self.progress.rules.limited_weight {
            0
        } else {
            self.burden(mass())
        }
    }

    /// Game.gotoLand applies the same checks to the map, checkpoints and
    /// scripts. Evacuation to the home base is always possible.
    pub(crate) fn departure_error(
        &self,
        destination: &str,
        base: Option<&str>,
        mass: impl FnOnce() -> [f32; 5],
    ) -> Option<&'static str> {
        if Some(destination) == base {
            None
        } else if self.blood <= 1. || self.organs.iter().any(|&hp| hp <= 1.) {
            Some("nocont")
        } else if self.travel_burden(mass) >= 3 {
            Some("nocont2")
        } else {
            None
        }
    }

    pub(super) fn update_burden(&mut self) {
        if self.alicorn || !self.progress.rules.limited_weight {
            self.load.burden = 0;
            self.load.recovery = 1.;
            return;
        }
        self.load.burden = self.burden(self.load.mass);
        let excess = self.load.mass[1] - self.limits()[1];
        self.load.recovery = (1. - 0.25 * excess).clamp(0., 1.);
    }

    pub(crate) fn mana_recovery_factor(&self) -> f32 {
        if self.progress.rules.limited_weight {
            self.load.recovery
        } else {
            1.
        }
    }

    /// Item.checkAuto never rejects explicit pickups, spells, or armor.
    pub(crate) fn can_collect(
        &self,
        entry: &Entry,
        count: u32,
        known: bool,
        updated: Option<&[f32; 5]>,
    ) -> bool {
        if self.alicorn
            || !self.progress.rules.limited_weight
            || entry.mass == 0.
            || entry.kind == GoodKind::Armor
            || (entry.kind == GoodKind::Weapon && known)
            || entry.category == "spell"
        {
            return true;
        }
        let index = group(entry);
        updated.unwrap_or(&self.load.mass)[index] + entry.mass * count as f32
            <= self.limits()[index]
    }

    // Invent.damageItems rolls from the full eligible list up to 19 times.
    pub(crate) fn lose_supplies(&self, damage: f32, bag: &mut Inventory) -> Option<(Id, u32)> {
        if self.alicorn || !self.progress.rules.limited_weight || self.load.fragile.is_empty() {
            return None;
        }
        let chance = damage * (self.load.mass[2] - self.limits()[2]) / 800.;
        if chance <= 0. || fastrand::f32() >= chance {
            return None;
        }
        let count = (chance * fastrand::f32()).ceil() as u32;
        for _ in 1..20 {
            let id = *fastrand::choice(&self.load.fragile)?;
            if bag.quantity(id) > 0 {
                let lost = bag.remove_up_to(id, count);
                return (lost > 0).then_some((id, lost));
            }
        }
        None
    }
}

#[test]
fn travel_denies_overload_after_injury_but_always_allows_evacuation() {
    let mut stats = Vitals::new(Physiology::default());
    let home = Some("base");
    let heavy = || [12., 0., 0., 0., 0.];
    assert_eq!(stats.departure_error("far", home, || unreachable!()), None);
    stats.progress.rules.limited_weight = true;
    for (weapons, penalty) in [(8., 1), (10., 2), (12., 3), (7., 0)] {
        assert_eq!(stats.travel_burden(|| [weapons, 0., 0., 0., 0.]), penalty);
    }
    assert_eq!(stats.departure_error("far", home, heavy), Some("nocont2"));
    assert_eq!(stats.departure_error("far", home, || [0.; 5]), None);
    stats.blood = 1.;
    assert_eq!(stats.departure_error("far", home, heavy), Some("nocont"));
    assert_eq!(stats.departure_error("base", home, || unreachable!()), None);
}

#[test]
fn limited_inventory_uses_separate_physical_and_magic_limits() {
    let mut stats = Vitals::new(Physiology::default());
    stats.load.mass = [8., 5., 99., 1000., 500.];
    stats.update_burden();
    assert_eq!(stats.exertion(false).burden, 0);
    assert_eq!(stats.mana_recovery_factor(), 1.);
    stats.progress.rules.limited_weight = true;
    stats.update_burden();
    assert_eq!(stats.exertion(false).burden, 1);
    assert_eq!(stats.mana_recovery_factor(), 0.5);
    stats.load.mass = [7., 7., 99., 1200., 501.];
    stats.update_burden();
    assert_eq!(stats.exertion(false).burden, 2);
    assert_eq!(stats.mana_recovery_factor(), 0.);
    stats.load.mass[3] += 1.;
    stats.update_burden();
    assert_eq!(stats.exertion(false).burden, 3);
}
