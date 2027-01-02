//! UnitPlayer.armorAbil and the two safeguards checked by UnitPlayer.die.
use super::*;

#[derive(Clone)]
pub(super) struct ArmorPower {
    id: crate::catalog::Id,
    effect: String,
    charge: f32,
    capacity: f32,
}

// HP changes immediately. The matching effect and notice are committed
// once at the end of the step, even when several hits landed together.
#[derive(Default, Clone)]
pub(super) struct Rescue {
    pub(super) last_chance: bool,
    reanimated: f32,
}

impl ArmorSpec {
    // Armor.setArmor scales flat protection and coverage together below
    // half durability. Elemental resistances and passive bonuses are fixed.
    pub(crate) fn outfit_condition(bag: &Inventory, id: crate::catalog::Id) -> f32 {
        (0.5 + bag.durability(id).unwrap_or_default()).min(1.)
    }

    pub(super) fn is_socks(&self) -> bool {
        self.id == "socks"
    }

    pub(crate) fn outfit_resistance(&self, kind: u8) -> Option<f32> {
        // Reward socks are cosmetic for Pink Cloud exposure.
        if kind == 19 && !self.is_socks() {
            Some(-0.5)
        } else {
            self.resistance(kind)
        }
    }

    // Pers.armorParameters. Defense and detection depend on the individual
    // hit or observer and are evaluated separately by Protection.
    pub(crate) fn passives(&self) -> impl Iterator<Item = Contribution<'_>> {
        use Operation::{Add, Multiply, Set};
        [
            ("h2oPlav", Step(Multiply, self.h2o)),
            ("meleeDamMult", Step(Multiply, self.melee)),
            ("gunsDamMult", Step(Multiply, self.guns)),
            ("spellsDamMult", Step(Multiply, self.magic)),
            ("throwForce", Step(Multiply, self.magic)),
            ("critCh", Step(Add, self.crit)),
            ("dropTre", Step(Add, self.tre)),
        ]
        .into_iter()
        .filter(|(_, step)| step.changes_value())
        .chain(self.fly.then_some(("ableFly", Step(Set, 1.))))
        .map(|(target, step)| Contribution {
            #[cfg(feature = "client")]
            source: &self.id,
            target,
            step,
        })
    }
}

impl Vitals {
    // A player can remove and re-equip the same suit while the world is
    // paused. Drop its battery and only its own effect on the first change.
    fn disconnect_armor(&mut self, worn: Option<crate::catalog::Id>) -> bool {
        let Some(old) = self.powered.take_if(|power| Some(power.id) != worn) else {
            return false;
        };
        self.effects.retain(|effect| effect.id != old.effect);
        true
    }

    pub(crate) fn sync_equipment(&mut self, bag: &Inventory, catalog: &Catalog) -> bool {
        let worn = bag.worn();
        let mut changed = self.disconnect_armor(worn);
        for (slot, id) in self.equipped.iter_mut().zip([worn, bag.accessory()]) {
            let active = id.map(|id| (catalog.get(id).name.as_ref(), bag.armor_level(id)));
            if slot.as_ref().map(|(name, level)| (name.as_ref(), *level)) != active {
                *slot = active.map(|(key, level)| (key.into(), level));
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn equipment_changes<'a>(
        &'a self,
        pip: &'a PipData,
    ) -> impl Iterator<Item = Contribution<'a>> {
        self.equipped
            .iter()
            .flatten()
            .filter(|_| !self.alicorn && !self.rat_form())
            .filter_map(|(key, level)| pip.armor.get(key.as_ref())?.get(usize::from(*level)))
            .flat_map(ArmorSpec::passives)
    }

    #[cfg(feature = "client")]
    pub(crate) fn armor_charge_percent(&self) -> Option<u8> {
        let power = self.powered.as_ref()?;
        (power.charge < power.capacity)
            .then(|| (100. * power.charge / power.capacity).round() as u8)
    }

    pub(in crate::play) fn replenish_for_travel(
        &mut self,
        bag: &Inventory,
        catalog: &Catalog,
        pip: &PipData,
    ) {
        self.advance_armor(bag, catalog, pip, false, 0.);
        if let Some(power) = &mut self.powered {
            power.charge = power.capacity;
        }
        self.mana = Self::MAX_MANA;
    }

    /// UnitPlayer.armorAbil announces a successful activation only.
    pub(super) fn advance_armor<'a>(
        &mut self,
        bag: &Inventory,
        catalog: &Catalog,
        pip: &'a PipData,
        toggle: bool,
        frames: f32,
    ) -> Option<&'a str> {
        let worn = bag.worn();
        if self.disconnect_armor(worn) {
            self.recalculate(pip);
        }
        let id = worn?;
        let armor = pip.armor_for(catalog.get(id), bag.armor_level(id))?;
        let effect = armor.ability.as_deref().filter(|_| armor.mana > 0.)?;
        let power = self.powered.get_or_insert_with(|| ArmorPower {
            id,
            effect: effect.into(),
            charge: 0.,
            capacity: armor.mana,
        });
        // The suit keeps its ID when upgraded. Use today's capacity, not the
        // capacity of the level at which the battery was first created.
        if power.capacity != armor.mana {
            power.capacity = armor.mana;
            power.charge = power.charge.min(power.capacity);
        }
        // Unit.step handles input before charging or draining. Rat form
        // prevents the button press but leaves the worn suit running.
        let active = self.effects.iter().any(|a| a.id == effect);
        let mut running = active;
        if toggle && !bag.rat_form() {
            if active {
                running = false;
            } else if power.charge > armor.activation {
                power.charge -= armor.activation;
                running = true;
            }
        }
        if running {
            if power.charge > 0. {
                power.charge = (power.charge - armor.drain * frames).max(0.);
            } else {
                running = false;
            }
        } else {
            power.charge = (power.charge + armor.regen * frames).min(power.capacity);
        }
        if running && !active {
            self.add_effect(pip, effect, 0.);
            return Some(effect);
        } else if !running && active {
            self.remove_effect(pip, effect);
        }
        None
    }

    // A single hit can exhaust HP, an organ and blood together. Intervene
    // once, immediately, before the normal organ penalty and defeat sequence.
    pub(super) fn intercept_death(&mut self) -> bool {
        let capacity = self.max_health - self.radiation;
        if capacity <= 0. {
            return false;
        }
        // A single hit may also collapse an organ after the HP rescue.
        if self.health > 0. && (self.rescue.last_chance || self.rescue.reanimated > 0.) {
            return true;
        }
        let chance = self.bonuses.value("lastCh", 0.);
        let implant = self.bonuses.value("reanimHp", 0.);
        if chance > 0. && !self.rescue.last_chance {
            self.set_health(1. + chance * 0.1);
            self.plan_healing(chance * 0.9);
            self.rescue.last_chance = true;
        } else if implant > 0.
            && self.rescue.reanimated == 0.
            && !self.effects.iter().any(|a| a.id == "reanim")
        {
            self.set_health(implant);
            self.rescue.reanimated = self.health;
        } else {
            return false;
        }
        true
    }

    // All damage sources converge here before World.ggDieStep. This keeps
    // the content tables out of individual hit and blood-loss calculations.
    pub(in crate::play) fn finish_rescue(
        &mut self,
        pip: &PipData,
        ended: impl FnOnce(&str),
    ) -> f32 {
        let rescue = std::mem::take(&mut self.rescue);
        if rescue.last_chance {
            if self.remove_effect(pip, "potion_chance") {
                ended("potion_chance");
            }
            self.add_effect(pip, "post_chance", pip.timed_effects["post_chance"].seconds);
        }
        if rescue.reanimated > 0. {
            self.add_effect(pip, "reanim", pip.timed_effects["reanim"].seconds);
        }
        rescue.reanimated
    }
}

#[test]
#[ignore = "requires compiled 1.04 equipment and consumable data"]
fn stealth_armor_preserves_charge_and_refreshes_capacity_on_travel() {
    use crate::catalog::Kind;
    let (catalog, mut data) = crate::content::test_game().test_inventory();
    let mut stats = Vitals::new(data.physiology);
    let mut bag = Inventory::default();
    let armor = catalog.find(Kind::Armor, "astealth", 0).unwrap();
    bag.take(&catalog, armor, default()).unwrap();
    assert!(bag.toggle_armor(&catalog, armor));
    assert!(stats.sync_equipment(&bag, &catalog));
    stats.recalculate(&data);
    stats.advance_armor(&bag, &catalog, &data, false, 100.);
    assert_eq!(stats.advance_armor(&bag, &catalog, &data, true, 1.), None);
    assert_eq!(
        stats.advance_armor(&bag, &catalog, &data, true, 1.),
        Some("stealth_armor")
    );
    assert_eq!(stats.bonuses.value("stealthMult", 1.), 0.2);
    assert_eq!(stats.powered.as_ref().unwrap().charge, 0.);
    assert_eq!(stats.advance_armor(&bag, &catalog, &data, false, 1.), None);
    assert!(stats.effects.is_empty());

    stats.advance_armor(&bag, &catalog, &data, false, 1000.);
    stats.advance_armor(&bag, &catalog, &data, true, 1.);
    bag.set_rat(true);
    stats.advance_armor(&bag, &catalog, &data, true, 1.);
    assert_eq!(stats.powered.as_ref().unwrap().charge, 898.);
    bag.set_rat(false);
    stats.advance_armor(&bag, &catalog, &data, true, 1.);

    // No simulation ticks between inventory changes.
    stats.advance_armor(&bag, &catalog, &data, true, 1.);
    let amulet = catalog.find(Kind::Armor, "amul_spark", 0).unwrap();
    bag.take(&catalog, amulet, default()).unwrap();
    assert!(bag.toggle_armor(&catalog, amulet));
    assert!(stats.sync_equipment(&bag, &catalog));
    stats.recalculate(&data);
    assert_eq!(stats.bonuses.value("stealthMult", 1.), 0.2);
    data.armor.get_mut("astealth").unwrap()[0].mana = 1250.;
    stats.magic_health = 35.;
    stats.mana = 1.;
    stats.replenish_for_travel(&bag, &catalog, &data);
    let power = stats.powered.as_ref().unwrap();
    assert_eq!((power.charge, power.capacity), (1250., 1250.));
    assert_eq!((stats.mana, stats.magic_health), (Vitals::MAX_MANA, 35.));
    assert!(bag.toggle_armor(&catalog, armor));
    assert!(stats.sync_equipment(&bag, &catalog));
    assert!(stats.powered.is_none() && stats.effects.is_empty());
}

#[test]
#[ignore = "requires compiled rescue effects"]
fn rescue_uses_the_potion_before_the_implant_and_respects_both_cooldowns() {
    let data = &crate::content::PIP;
    let mut stats = Vitals::new(data.physiology);
    stats.recalculate(data);
    stats.carried.push(
        data.carried
            .iter()
            .position(|(id, _)| id == "mod_reanim")
            .unwrap(),
    );
    stats.add_effect(data, "potion_chance", 180.);
    stats.lose_hp(stats.max_health);
    stats.collapse();
    let mut ended = String::new();
    assert_eq!(stats.finish_rescue(data, |id| ended.push_str(id)), 0.);
    assert_eq!(ended, "potion_chance");
    assert_eq!(stats.healing, stats.max_health - stats.health);
    assert_eq!(stats.wound(100., 0, 0.), 0.);
    assert_eq!(stats.effects.len(), 1);
    stats.tick_effects(5., data, None, |id, _| assert_eq!(id, "post_chance"));
    stats.radiation = 5.;
    stats.lose_hp(stats.health);
    let restored = stats.max_health - stats.radiation;
    assert_eq!(stats.health, restored);
    assert_eq!(stats.healing, 0.);
    assert_eq!(stats.finish_rescue(data, |_| unreachable!()), restored);
    assert_eq!(stats.effects[0].id, "reanim");
    stats.lose_hp(stats.health);
    assert_eq!(stats.health, 0.);

    // A second lethal hit within one step cannot reuse the implant either.
    stats.tick_effects(360., data, None, |_, _| {});
    stats.health = 1.;
    stats.lose_hp(1.);
    assert_eq!(stats.health, restored);
    stats.lose_hp(restored);
    assert_eq!(stats.health, 0.);
}

#[test]
#[ignore = "requires compiled equipment, inventory and effect curves"]
fn carried_resistance_follows_armor_for_hits_pulses_and_shields() {
    let (catalog, data) = crate::content::inventory_tables();
    let mut bag = Inventory::default();
    let mut stats = Vitals::new(data.physiology);
    stats.carried.extend(
        data.carried
            .iter()
            .enumerate()
            .filter_map(|(i, (name, _))| (name == "blackbook").then_some(i)),
    );
    for name in ["pip", "amul_dark"] {
        let id = catalog.find(GoodKind::Armor, name, 0).unwrap();
        bag.take(catalog, id, default()).unwrap();
        assert!(bag.toggle_armor(catalog, id));
    }
    stats.sync_equipment(&bag, catalog);
    stats.recalculate(data);
    let gear = Protection::equipped(&bag, catalog, data);
    let player = Player::new(Vec2::ZERO);
    let shot = Delivery::Direct {
        multiplier: 1.,
        penetration: 0.,
        critical: None,
    };
    let mut hit = |v: &mut Vitals, kind, delivery| {
        gear.apply(
            (&player, v),
            10.,
            kind,
            delivery,
            &mut bag,
            |_| unreachable!(),
        )
        .wound
        .amount()
    };
    assert_eq!(hit(&mut stats, 19, Delivery::Periodic), 13.);
    assert_eq!(hit(&mut stats, 16, shot), 5.);
    stats.spells.shield = 20.;
    assert_eq!(hit(&mut stats, 16, shot), 0.);
    assert_eq!(stats.spells.shield, 15.);
    stats.add_effect(data, "potion_pink", 300.);
    // Potion, outfit, then book: (1 - 0.5) * 1.5 - 0.2.
    assert_eq!(hit(&mut stats, 19, Delivery::Periodic), 5.5);
}

#[test]
#[ignore = "requires compiled equipment"]
fn reward_socks_use_the_outfit_slot_without_cloud_penalty_or_wear() {
    let (catalog, data) = crate::content::inventory_tables();
    let mut bag = Inventory::default();
    let id = catalog
        .find(crate::catalog::Kind::Armor, "socks", 0)
        .unwrap();
    bag.take(catalog, id, default()).unwrap();
    assert!(bag.toggle_armor(catalog, id));
    let gear = Protection::equipped(&bag, catalog, data);
    assert!(gear.wears_socks());
    assert!(gear.outfit.unwrap().0.und);
    assert_eq!(gear.transmission(19), (1., 1.));
}
