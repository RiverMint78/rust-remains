//! PipPageVend repairs the selected row immediately, including partial
//! payment. A quote carries the same ratio for pricing and restoring HP.
use super::*;
use crate::play::summon::pet::Kind as Pet;

// PipPageVend.repOwl is a price per HP, independent of the item's
// purchase price. The owl can recover fractional HP with a partial payment.
const OWL_RATE: u32 = 2;

pub(crate) enum RepairQuote {
    Gear(Repair),
    Owl { hp: f32, max: f32, rate: u64 },
}

impl RepairQuote {
    #[cfg(feature = "client")]
    pub(crate) fn listed_value(&self) -> Option<u32> {
        match self {
            Self::Gear(gear) => (gear.hp < gear.max).then_some(gear.value),
            // Vendors show the owl even at full HP, with a zero bill.
            Self::Owl { max, .. } => Some(max.round() as u32 * OWL_RATE),
        }
    }

    #[cfg(feature = "client")]
    pub fn condition(&self) -> f32 {
        match *self {
            Self::Gear(ref gear) => gear.hp as f32 / gear.max as f32,
            Self::Owl { hp, max, .. } => hp / max,
        }
    }

    pub fn bill(&self) -> u32 {
        match *self {
            Self::Gear(ref gear) => gear.bill(),
            Self::Owl { hp, max, rate } => {
                (f64::from(max - hp) * f64::from(OWL_RATE) * rate as f64 / CAP as f64).ceil() as u32
            }
        }
    }
}

pub(crate) struct Repair {
    hp: u32,
    max: u32,
    value: u32,
    rate: u64,
    denominator: u64,
}

impl Repair {
    fn new(hp: u32, max: u32, value: u32, rate: u64, armor: bool) -> Self {
        // Pers.priceRepArmor is 0.5. Use whole condition points to avoid
        // charging an extra cap at exact multiples of a floating fraction.
        Self {
            hp,
            max,
            value,
            rate,
            denominator: u64::from(max) * CAP * if armor { 2 } else { 1 },
        }
    }

    fn numerator(&self) -> u64 {
        u64::from(self.value) * self.rate
    }

    pub fn bill(&self) -> u32 {
        (u64::from(self.max - self.hp) * self.numerator()).div_ceil(self.denominator) as u32
    }

    fn payment(&self, caps: u32) -> (u32, u32) {
        let paid = caps.min(self.bill());
        if paid == 0 {
            return (0, 0);
        }
        let points = (u64::from(paid) * self.denominator).div_ceil(self.numerator());
        (paid, points.min(u64::from(self.max - self.hp)) as u32)
    }
}

impl Trade {
    pub(crate) fn repair_quote(
        &self,
        c: &ItemData,
        bag: &Inventory,
        stats: &Vitals,
        id: Id,
    ) -> Option<RepairQuote> {
        if self.shop != Shop::Repair {
            return None;
        }
        let entry = c.entry(id);
        if matches!(entry.pet_info(), Some(Pet::Owl)) {
            let owl = stats.pet_stats(Pet::Owl);
            return (bag.quantity(id) > 0).then(|| RepairQuote::Owl {
                hp: owl.hp,
                max: owl.max_hp,
                rate: barter_rate(stats),
            });
        }
        let (hp, max) = bag.repair_condition(&c.catalog, &c.data, id)?;
        let armor = entry.kind == Kind::Armor;
        let value = if !armor && c.catalog.get(id).variant > 0 {
            entry.variant_price
        } else {
            entry.price as u32
        };
        Some(RepairQuote::Gear(Repair::new(
            hp,
            max,
            value,
            barter_rate(stats),
            armor,
        )))
    }

    pub(crate) fn pay_repair(
        &mut self,
        c: &ItemData,
        bag: &mut Inventory,
        stats: &mut Vitals,
        id: Id,
        commands: &mut Commands,
    ) -> u32 {
        let Some(quote) = self.repair_quote(c, bag, stats, id) else {
            return 0;
        };
        let money = c
            .catalog
            .find(Kind::Item, "money", 0)
            .expect("camp currency");
        let caps = bag.quantity(money);
        let paid = match quote {
            RepairQuote::Gear(gear) => {
                let (paid, points) = gear.payment(caps);
                if !bag.repair_gear(&c.catalog, &c.data, id, points) {
                    return 0;
                }
                paid
            }
            RepairQuote::Owl { rate, .. } => {
                let paid = caps.min(quote.bill());
                if paid == 0 {
                    return 0;
                }
                let points = f64::from(paid) * CAP as f64 / (f64::from(OWL_RATE) * rate as f64);
                if !stats.heal_pet(Pet::Owl, points as f32) {
                    return 0;
                }
                paid
            }
        };
        let paid = bag.remove_up_to(money, paid);
        self.collect(paid, commands);
        paid
    }
}

#[test]
fn repair_bills_round_up_and_restore_only_affordable_points() {
    let armor = Repair::new(1_000, 2_000, 600, CAP, true);
    assert_eq!(armor.bill(), 150);
    assert_eq!(armor.payment(1), (1, 7));
    assert_eq!(armor.payment(200), (150, 1_000));
    let discounted = Repair::new(41, 100, 85, CAP * 9 / 10, false);
    assert_eq!(discounted.payment(0), (0, 0));
    assert_eq!(discounted.payment(1), (1, 2));
    assert_eq!(discounted.payment(100), (46, 59));
    assert_eq!(Repair::new(100, 100, 85, CAP, false).payment(5), (0, 0));
}
