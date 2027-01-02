//! Each visit starts with the campaign's stock. A guest keeps a private
//! copy. Only confirmed orders transfer caps and goods.
use super::{Focus, Journey, PlayerId, Vitals, items::ItemData};
use crate::{
    catalog::{Catalog, Id, Kind, Role},
    inventory::Inventory,
    pip_data::{Entry, PipData, VendorOffer},
};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

#[cfg(feature = "client")]
mod flash;
mod repair;
mod session;

#[derive(Message, Clone, Copy)]
pub(crate) struct OpenTrade(pub Entity, pub Shop, pub PlayerId);

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shop {
    #[default]
    Merchant,
    Repair,
    Doctor,
    Machine,
    Charity,
}

impl Shop {
    fn retail(self) -> bool {
        !matches!(self, Self::Machine | Self::Charity)
    }
}

impl crate::room::Object {
    pub(crate) fn shop(&self) -> Option<Shop> {
        if self.kind != crate::room::Kind::Npc {
            return None;
        }
        match self.all_action.as_str() {
            "v" => Some(Shop::Merchant),
            "vr" => Some(Shop::Repair),
            "doc" => Some(Shop::Doctor),
            "adoc" => Some(Shop::Machine),
            "vdoc" => Some(Shop::Charity),
            _ => None,
        }
    }
}

fn host_barter(_owner: PlayerId, stats: &Vitals, _journey: &Journey) -> f32 {
    #[cfg(feature = "coop")]
    if _owner != PlayerId::HOST {
        return _journey.campaign.read().party.host_barter;
    }
    stats.bonuses.value("barterLvl", 0.)
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub(crate) struct VendorLedger {
    shops: BTreeMap<String, Stock>,
}

impl VendorLedger {
    pub(crate) fn refill(&mut self, data: &PipData, stats: &Vitals) {
        // A shipment uses today's barter skill, even for shops not yet visited.
        // Travelling merchants belong to their individual room placements.
        let limit = stats.bonuses.value("limitBuys", 1.);
        let mut shops = BTreeMap::<&str, Vec<_>>::new();
        for offer in &data.vendors {
            if !offer.vendor.contains('/') {
                shops.entry(&offer.vendor).or_default().push(offer);
            }
        }
        for (name, offers) in shops {
            self.shops
                .entry(name.into())
                .or_default()
                .supply(&offers, Some(limit));
        }
    }

    #[cfg(any(feature = "client", test))]
    pub(crate) fn discard_region(&mut self, region: &str) {
        let prefix = format!("{region}/");
        self.shops.retain(|name, _| !name.starts_with(&prefix));
    }
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
struct Stock {
    goods: BTreeMap<(Kind, String, u8), Lot>,
    // Vendor.save persists goods only. Keep cash through visits to a live
    // shop, and roll it lazily after loading, never while previewing a slot.
    #[serde(skip)]
    till: Option<u32>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Lot {
    count: u32,
    condition: f32,
    level: u32,
    barter: u8,
}

impl VendorOffer {
    // Keep the stock keyed by item and variant across saves. Only the
    // displayed offer depends on the campaign's inventory rules.
    fn unlocked(&self, limited_weight: bool, journey: &Journey) -> bool {
        (!self.limited_weight || limited_weight)
            && (self.trigger.is_empty() || journey.campaign.read().triggers.contains(&self.trigger))
    }

    fn lot(&self) -> Lot {
        Lot {
            count: self.count as u32,
            condition: if self.used {
                0.6 + fastrand::f32() * 0.25
            } else {
                1.
            },
            level: self.level,
            barter: self.barter,
        }
    }
}

// Barter and Economy change the stock limit in whole percentages. Recover
// that rate before rounding stock up, or 25 * 1.2_f32 grants a 31st item.
fn refill_limit(base: f64, multiplier: f32) -> u32 {
    let percent = (f64::from(multiplier) * 100.).round();
    (base * percent / 100.).ceil() as u32
}

impl Stock {
    // PipPageVend.sell rounds the player's proceeds down but checks
    // the merchant's ceiling before transferring even one item.
    fn pay_sale(&mut self, subtotal: u64) -> Result<(), &'static str> {
        if let Some(till) = &mut self.till {
            let owed = subtotal.div_ceil(CAP);
            if owed > u64::from(*till) {
                return Err("info/noSell");
            }
            *till -= owed as u32;
        }
        Ok(())
    }

    fn supply(&mut self, offers: &[&VendorOffer], shipment: Option<f32>) {
        if offers.iter().any(|o| !o.group.is_empty()) {
            if shipment.is_some() || self.goods.is_empty() {
                self.randomize(offers, 30., 100., false);
            }
            return;
        }
        for o in offers {
            let lot = self
                .goods
                .entry((o.kind, o.id.clone(), o.variant))
                .or_insert_with(|| o.lot());
            if o.refill
                && let Some(limit) = shipment
            {
                let max = refill_limit(o.count, limit);
                if lot.count < max {
                    lot.count = lot.count.saturating_add(max.div_ceil(4)).min(max);
                }
            }
        }
    }

    fn randomize(&mut self, offers: &[&VendorOffer], budget: f32, difficulty: f32, doctor: bool) {
        self.goods.clear();
        let n = (budget * (0.5 + fastrand::f32() * 0.7)).round() as u32;
        let equipped = (n as f32 * (0.1 + fastrand::f32() * 0.3)) as u32;
        for i in 0..n {
            let group = if doctor {
                if fastrand::u8(0..110) < 70 {
                    "med"
                } else {
                    "him"
                }
            } else if i < equipped {
                "weapon"
            } else {
                match fastrand::u8(0..110) {
                    0..5 => "uniq",
                    5..10 => "scheme",
                    10..25 => "med",
                    25..35 => "him",
                    35..55 => "e",
                    55..60 => "compa",
                    60..65 => "compw",
                    65..70 => "compe",
                    70..75 => "compm",
                    _ => "a",
                }
            };
            let mut choices = offers.iter().copied().filter(|o| o.group == group);
            let mut eligible = choices.clone();
            let Some(first) = eligible.next() else {
                continue;
            };
            let o = if eligible.next().is_none() {
                first
            } else {
                let mut roll = fastrand::f32() * choices.clone().map(|o| o.weight).sum::<f32>();
                let Some(selected) = choices.find(|o| {
                    roll -= o.weight;
                    roll < 0.
                }) else {
                    continue;
                };
                selected
            };
            let unique = matches!(group, "weapon" | "uniq" | "scheme");
            self.goods
                .entry((o.kind, o.id.clone(), o.variant))
                .and_modify(|lot| {
                    if !unique {
                        lot.count += o.count as u32;
                    }
                })
                .or_insert_with(|| {
                    let mut lot = o.lot();
                    if group == "weapon" {
                        if fastrand::f32() < 0.2 {
                            lot.barter = (1. + fastrand::f32() * difficulty / 4.).min(5.) as u8;
                        }
                    } else if fastrand::f32() < 0.3 {
                        lot.level = (1. + fastrand::f32() * difficulty).min(5.) as u32;
                    }
                    if !unique {
                        let factor = if group == "a" {
                            3. + fastrand::f32() * 12.
                        } else {
                            1. + fastrand::f32() * 4.
                        };
                        lot.count = (lot.count as f32 * factor).round() as u32;
                    }
                    lot
                });
        }
    }
}

// Source prices use tenths and discounts use hundredths. Reserve four
// decimal places and round just once at checkout, even for mixed stacks.
pub(crate) const CAP: u64 = 10_000;

fn barter_rate(stats: &Vitals) -> u64 {
    // PipBuck.setPage replaces even Vendor.setRndBuys' initial multiplier.
    (f64::from(stats.bonuses.value("barterMult", 1.)) * CAP as f64).round() as u64
}

#[derive(Clone, Copy)]
pub(crate) struct Quote {
    pub available: u32,
    pub(crate) price: u64,
    pub condition: f32,
}

impl Quote {
    pub(crate) fn new(available: u32, price: f64, condition: f32) -> Self {
        Self {
            available,
            price: ((price * CAP as f64).round() as u64).max(1),
            condition,
        }
    }

    fn sale(entry: &Entry, count: u32) -> Option<Self> {
        (count > 0 && entry.sell > 0. && entry.id != "money")
            .then(|| Self::new(count, f64::from(entry.sell), 1.))
    }
}

impl ItemData<'_> {
    fn lot_key(&self, id: Id) -> (Kind, String, u8) {
        let item = self.catalog.get(id);
        (item.role.kind(), item.name.to_string(), item.variant)
    }
}

impl Lot {
    fn quote(
        &self,
        vendor: &str,
        id: Id,
        c: &ItemData,
        bag: &Inventory,
        stats: &Vitals,
    ) -> Option<Quote> {
        if self.count == 0
            || self.level > stats.progress.level
            || self.barter > stats.bonuses.value("barterLvl", 0.) as u8
        {
            return None;
        }
        let available = self.count.min(bag.purchase_limit(&c.catalog, &c.data, id));
        if available == 0 {
            return None;
        }
        let item = c.entry(id);
        let variant = c.catalog.get(id).variant;
        let offer = c.data.vendors.iter().find(|o| {
            o.vendor == vendor && o.kind == item.kind && o.id == item.id && o.variant == variant
        });
        if offer.is_some_and(|o| !o.unlocked(stats.progress.rules.limited_weight, &c.journey)) {
            return None;
        }
        // A merchant can resell goods received from the player only when
        // the item definition includes a purchase price.
        let base = offer.map_or(f64::from(item.price), |o| o.price);
        if base <= 0. {
            return None;
        }
        let factor = if offer.is_some_and(|o| o.fixed) {
            1.
        } else {
            let floor = if item.price > 0. && item.sell > 0. {
                f64::from(item.sell) / f64::from(item.price)
            } else {
                0.1
            };
            (barter_rate(stats) as f64 / CAP as f64).max(floor)
        };
        let price = base * f64::from(self.condition) * factor;
        Some(Quote::new(available, price, self.condition))
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    #[default]
    Buy,
    Sell,
}

impl Side {
    fn round_total(self, subtotal: u64) -> u64 {
        if self == Self::Sell {
            subtotal / CAP
        } else {
            subtotal.div_ceil(CAP)
        }
    }
}

pub(crate) enum Selection {
    Add(u32),
    Remove(u32),
}

/// One visit owns its quotes and stock. Guests never publish their copy.
#[derive(Component, Default)]
pub struct Trade {
    owner: PlayerId,
    pub(crate) source: Option<Entity>,
    pub(crate) vendor: String,
    offers_key: String,
    stock_key: String,
    pub(crate) shop: Shop,
    pub(crate) side: Side,
    pub(crate) quotes: BTreeMap<Id, Quote>,
    pub(crate) basket: BTreeMap<Id, u32>,
    pub(crate) short: u32,
    pub(crate) valuables: bool,
    stock: Stock,
}

impl Inventory {
    // Apply the same ownership limit to a quote and to its eventual purchase.
    // Ordinary stacks are limited by stock, with space checked at checkout.
    fn purchase_limit(&self, catalog: &Catalog, data: &PipData, id: Id) -> u32 {
        let def = catalog.get(id);
        let item = data.entry(def);
        let allowed = match (def.role, item.category.as_str()) {
            (Role::Internal | Role::Spell, _) => false,
            (Role::Equipment | Role::Outfit | Role::Accessory, _) => self
                .owned_variant(id)
                .is_none_or(|owned| catalog.get(owned).variant < def.variant),
            (Role::SpellItem, _) | (_, "art" | "impl") => self.quantity(id) == 0,
            (_, "scheme") => {
                let product = item.id.trim_start_matches("s_");
                self.quantity(id) == 0
                    && catalog
                        .find(Kind::Weapon, product, 0)
                        .is_none_or(|gear| self.owned_variant(gear).is_none())
            }
            _ => return u32::MAX,
        };
        u32::from(allowed)
    }
}

fn local_vendor(vendor: &str) -> bool {
    matches!(vendor, "vendor" | "doctor")
}

impl Trade {
    pub(crate) fn valid_for(
        &self,
        c: &ItemData,
        props: &Query<crate::play::TargetBody>,
        owner: PlayerId,
    ) -> bool {
        let Some(actor) = self.source.and_then(|id| c.service(props, id, None)) else {
            return false;
        };
        self.owner == owner && self.vendor == actor.id && actor.shop() == Some(self.shop)
    }

    #[cfg(feature = "client")]
    pub(crate) fn offers_tasks(&self) -> bool {
        self.owner == PlayerId::HOST && !local_vendor(&self.vendor)
    }

    pub fn till(&self) -> Option<u32> {
        self.stock.till
    }

    pub(crate) fn collect(&mut self, paid: u32, commands: &mut Commands) {
        if let Some(till) = &mut self.stock.till
            && paid > 0
        {
            *till = till.saturating_add(paid);
            self.persist(commands);
        }
    }

    pub(crate) fn open(
        request: OpenTrade,
        actor: &crate::room::Object,
        c: &ItemData,
        stats: &Vitals,
        commands: &mut Commands,
    ) -> Option<Self> {
        let OpenTrade(entity, shop, owner) = request;
        let mut trade = Self {
            owner,
            source: Some(entity),
            vendor: actor.id.clone(),
            shop,
            ..default()
        };
        if !shop.retail() {
            return Some(trade);
        }
        let vendor = actor.id.as_str();
        // An unnamed NPC has a private stock for this placement. Generated
        // room names include the run seed and coordinates, even on repeats.
        let (room, journey, data) = (&c.room, &c.journey, &c.data);
        let local = local_vendor(vendor);
        let (offers_key, stock_key, difficulty) = if local {
            (
                format!("{}/{vendor}", room.region),
                format!("{}/{}", room.name, actor.code),
                journey.room_difficulty(room, data).floor(),
            )
        } else {
            (vendor.to_owned(), vendor.to_owned(), 100.)
        };
        let offers: Vec<_> = data
            .vendors
            .iter()
            .filter(|o| o.vendor == offers_key && o.min_difficulty <= difficulty)
            .collect();
        if offers.is_empty() {
            return None;
        }
        let saved = journey
            .campaign
            .read()
            .vendors
            .shops
            .get(&stock_key)
            .cloned();
        let fresh = saved.is_none();
        let mut stock = saved.unwrap_or_default();
        if !local {
            stock.supply(&offers, None);
        } else if fresh {
            let doctor = vendor == "doctor";
            let budget =
                (5. + 3. * host_barter(owner, stats, journey)) * if doctor { 1. } else { 2. };
            stock.randomize(&offers, budget, difficulty, doctor);
        }
        if !room.base && stock.till.is_none() {
            let caps = (fastrand::f32() * 450. + 50.).round() as u32;
            stock.till = Some(if fastrand::f32() < 0.2 {
                caps * 2
            } else {
                caps
            });
        }
        trade.offers_key = offers_key;
        trade.stock_key = stock_key;
        trade.stock = stock;
        trade.persist(commands);
        Some(trade)
    }

    fn persist(&self, commands: &mut Commands) {
        if self.owner != PlayerId::HOST {
            return;
        }
        let vendor = self.stock_key.clone();
        let stock = self.stock.clone();
        commands.queue(move |world: &mut World| {
            world
                .resource_mut::<Journey>()
                .campaign
                .write()
                .vendors
                .shops
                .insert(vendor, stock);
        });
    }

    pub(crate) fn clear(&mut self) {
        self.basket.clear();
        self.short = 0;
    }

    pub(crate) fn quote(&mut self, c: &ItemData, bag: &Inventory, stats: &Vitals) {
        self.quotes.clear();
        self.valuables = false;
        if self.side == Side::Sell {
            for (id, available) in bag.stacks() {
                let entry = c.entry(id);
                if let Some(q) = Quote::sale(entry, available) {
                    self.valuables |= entry.category == "valuables";
                    self.quotes.insert(id, q);
                }
            }
        } else {
            for ((kind, name, variant), lot) in &self.stock.goods {
                if let Some(id) = c.catalog.find(*kind, name, *variant)
                    && let Some(q) = lot.quote(&self.offers_key, id, c, bag, stats)
                {
                    self.quotes.insert(id, q);
                }
            }
        }
        self.basket
            .retain(|id, n| self.quotes.get(id).is_some_and(|q| *n <= q.available));
    }

    fn subtotal(&self) -> u64 {
        self.basket
            .iter()
            .map(|(id, n)| self.quotes[id].price.saturating_mul(u64::from(*n)))
            .fold(0, u64::saturating_add)
    }

    fn current_quote(
        &self,
        id: Id,
        c: &ItemData,
        bag: &Inventory,
        stats: &Vitals,
    ) -> Option<Quote> {
        match self.side {
            Side::Sell => Quote::sale(c.entry(id), bag.quantity(id)),
            Side::Buy => {
                self.stock
                    .goods
                    .get(&c.lot_key(id))?
                    .quote(&self.offers_key, id, c, bag, stats)
            }
        }
    }

    #[cfg(any(feature = "client", test))]
    pub(crate) fn total(&self) -> u64 {
        self.side.round_total(self.subtotal())
    }

    // Inventory owns one slot per (kind, name). Variants of the same
    // equipment replace that slot, while equally named stacks stay separate.
    pub(crate) fn conflicts(&self, catalog: &Catalog, id: Id) -> bool {
        catalog.get(id).role.kind() != Kind::Item
            && self
                .basket
                .keys()
                .any(|&other| other != id && other.base() == id.base())
    }

    fn valid_order(&self, catalog: &Catalog) -> bool {
        self.basket.iter().all(|(&id, &count)| {
            count > 0
                && self.quotes.get(&id).is_some_and(|q| count <= q.available)
                && !self.conflicts(catalog, id)
        })
    }

    pub(crate) fn select(&mut self, catalog: &Catalog, id: Id, change: Selection, caps: u32) {
        use Selection::*;
        let Some(q) = self.quotes.get(&id) else {
            return;
        };
        self.short = 0;
        let current = self.basket.get(&id).copied().unwrap_or(0);
        let mut count = match change {
            Remove(n) => current.saturating_sub(n),
            Add(n) => current.saturating_add(n).min(q.available),
        };
        if count > current && self.side == Side::Buy {
            if self.conflicts(catalog, id) {
                return;
            }
            let remaining = (u64::from(caps) * CAP).saturating_sub(self.subtotal());
            let extra = (remaining / q.price).min(u64::from(u32::MAX)) as u32;
            if extra == 0 {
                self.short = (q.price - remaining).div_ceil(CAP) as u32;
            }
            count = count.min(current.saturating_add(extra));
        }
        if count == 0 {
            self.basket.remove(&id);
        } else {
            self.basket.insert(id, count);
        }
    }

    pub(crate) fn transact(
        &mut self,
        c: &ItemData,
        bag: &mut Inventory,
        stats: &Vitals,
        now: Duration,
        commands: &mut Commands,
        received: &mut Vec<(Id, u32)>,
        focus: &mut Focus,
    ) -> Result<bool, &'static str> {
        let (catalog, data) = (&*c.catalog, &*c.data);
        // The character can change while a live menu is open. Never charge
        // a different price or silently process only part of a stale basket.
        if self.basket.is_empty()
            || !self.valid_order(catalog)
            || self.basket.iter().any(|(&id, &n)| {
                self.current_quote(id, c, bag, stats)
                    .is_none_or(|live| live.price != self.quotes[&id].price || n > live.available)
            })
        {
            return Ok(false);
        }
        let money = catalog.find(Kind::Item, "money", 0).expect("camp currency");
        let subtotal = self.subtotal();
        let Ok(total) = u32::try_from(self.side.round_total(subtotal)) else {
            return Ok(false);
        };
        if self.side == Side::Sell {
            if total > bag.stack_space(money) {
                return Ok(false);
            }
            self.stock.pay_sale(subtotal)?;
            for (&id, &n) in &self.basket {
                let name = data.entry(catalog.get(id)).id.clone();
                let lot = self
                    .stock
                    .goods
                    .entry((Kind::Item, name, 0))
                    .or_insert(Lot {
                        count: 0,
                        condition: 1.,
                        level: 0,
                        barter: 0,
                    });
                lot.count = lot.count.saturating_add(n);
                bag.remove_up_to(id, n);
            }
            bag.add_stack(money, total);
        } else {
            if total > bag.quantity(money)
                || self.basket.iter().any(|(&id, &n)| n > bag.stack_space(id))
            {
                return Ok(false);
            }
            for (&id, &n) in &self.basket {
                let key = c.lot_key(id);
                let lot = self.stock.goods.get_mut(&key).expect("quoted lot");
                crate::play::ItemTaken {
                    owner: self.owner,
                    id,
                    count: n,
                    feet: None,
                }
                .acquire(
                    (catalog, data),
                    (stats, bag),
                    now,
                    focus,
                    crate::play::Acquisition::Purchase(self.quotes[&id].condition),
                )
                .expect("validated vendor item");
                lot.count -= n;
                received.push((id, n));
            }
            bag.remove_up_to(money, total);
            if let Some(till) = &mut self.stock.till {
                *till = till.saturating_add(total);
            }
        }
        self.persist(commands);
        self.clear();
        Ok(true)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/play/trade.rs"]
pub(crate) mod tests;
