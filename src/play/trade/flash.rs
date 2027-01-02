//! Vendor.save stores named shops by item ID and variant. A sold-out
//! lot still occupies its slot, or replenish would give it away again.
use super::*;
use crate::play::save::{flash::amf::Value as V, recovery};

fn load_lot(item: &V) -> Option<Lot> {
    let V::Number(condition) = *item.get("sost") else {
        return None;
    };
    if !(0.0..=1.).contains(&condition) {
        return None;
    }
    Some(Lot {
        count: item.get("kol").unsigned(i32::MAX as u32)?,
        condition: condition as f32,
        level: item.get("lvl").unsigned(i32::MAX as u32)?,
        barter: item.get("barter").unsigned(u8::MAX.into())? as u8,
    })
}

impl VendorLedger {
    pub(crate) fn import_flash(&mut self, vendors: &V, data: &PipData) {
        let Ok(shops) = vendors.fields() else {
            if !matches!(vendors, V::Null) {
                recovery::warn(format_args!("invalid Flash vendor list"));
            }
            return;
        };
        for (name, items) in shops {
            // The campaign indexes this shop by NPC ID, Flash by vendor ID.
            let name = if name == "random" {
                "vendor_random"
            } else {
                name.as_str()
            };
            let Ok(goods) = items.fields() else {
                if !matches!(items, V::Null) {
                    recovery::warn(format_args!("invalid Flash inventory for vendor {name}"));
                }
                continue;
            };
            for item in goods.values() {
                let id = item.get("id").text();
                let Some(variant) = item.get("variant").unsigned(u8::MAX.into()) else {
                    if !matches!(item, V::Null) {
                        recovery::warn(format_args!("invalid Flash variant for {name}/{id}"));
                    }
                    continue;
                };
                let variant = variant as u8;
                // Vendor loads a random shop's existing rolls directly. The
                // camp pool only selects new stock on the next refresh.
                let Some(offer) = data.vendors.iter().find(|o| {
                    o.id == id
                        && o.variant == variant
                        && (o.vendor == name || name == "vendor_random" && !o.group.is_empty())
                }) else {
                    continue;
                };
                let Some(lot) = load_lot(item) else {
                    recovery::warn(format_args!(
                        "invalid Flash stock for {name}/{id}^{variant}"
                    ));
                    continue;
                };
                let shop = self.shops.entry(name.to_owned()).or_default();
                shop.goods.insert((offer.kind, id.to_owned(), variant), lot);
            }
        }
    }

    pub(crate) fn export_flash(&self, data: &PipData) -> V {
        let mut vendors = V::array();
        for (name, shop) in &self.shops {
            // Unnamed travelling vendors have no global Flash shop code.
            if name.contains('/') {
                continue;
            }
            let mut items = V::array();
            let mut index = 0;
            for ((kind, id, variant), lot) in &shop.goods {
                let Some(entry) = data.entries.get(kind).and_then(|entries| entries.get(id)) else {
                    continue;
                };
                let mut item = V::object();
                item.put("tip", &entry.category);
                item.put("id", id);
                item.put("variant", *variant);
                item.put("kol", lot.count);
                item.put("sost", lot.condition);
                item.put("lvl", lot.level);
                item.put("barter", lot.barter);
                items.put(&index.to_string(), item);
                index += 1;
            }
            vendors.put(
                if name == "vendor_random" {
                    "random"
                } else {
                    name
                },
                items,
            );
        }
        vendors
    }
}

#[test]
#[ignore = "requires compiled vendor offers"]
fn shipment_reaches_flash_before_reopening_the_shop() {
    let data = &crate::content::PIP;
    let stats = Vitals::new(data.physiology);
    let mut ledger = VendorLedger::default();
    let key = (Kind::Item, "pot1".into(), 0);
    let mut sold = data
        .vendors
        .iter()
        .find(|o| o.vendor == "vendor_medic" && o.id == "pot1")
        .unwrap()
        .lot();
    sold.count = 0;
    ledger
        .shops
        .entry("vendor_medic".into())
        .or_default()
        .goods
        .insert(key.clone(), sold);
    ledger.refill(data, &stats);
    let mut restored = VendorLedger::default();
    restored.import_flash(&ledger.export_flash(data), data);
    assert_eq!(restored.shops["vendor_medic"].goods[&key].count, 7);
}

#[test]
#[ignore = "requires compiled vendor offers"]
fn flash_vendor_keeps_sold_out_lots_and_weapon_condition() {
    let data = &crate::content::PIP;
    let mut vendors = V::array();
    for (name, merchant) in [
        ("vendor_weapon", "vendor_weapon"),
        ("random", "vendor_random"),
    ] {
        let offer = data
            .vendors
            .iter()
            .find(|o| o.vendor == merchant && o.kind == Kind::Weapon)
            .unwrap();
        let mut item = V::object();
        item.put("id", &offer.id);
        item.put("variant", offer.variant);
        item.put("kol", 0);
        item.put("sost", 0.75);
        item.put("lvl", 3);
        item.put("barter", 2);
        let mut items = V::array();
        items.put("0", item.clone());
        item.put("kol", -1);
        items.put("1", item.clone());
        // A real Flash roll from the regional pool, absent from both
        // the camp random table and the fixed weapon shop's stock.
        item.put("id", "carbine");
        item.put("variant", 1);
        item.put("kol", 1);
        items.put("2", item);
        vendors.put(name, items);
    }
    let mut ledger = VendorLedger::default();
    vendors.put("invalid_shop", false);
    ledger.import_flash(&vendors, data);
    assert_eq!(ledger.shops.len(), 2);
    let carbine = (Kind::Weapon, "carbine".to_owned(), 1);
    assert_eq!(ledger.shops["vendor_random"].goods[&carbine].count, 1);
    assert!(!ledger.shops["vendor_weapon"].goods.contains_key(&carbine));
    let bytes = postcard::to_allocvec(&ledger).unwrap();
    let mut loaded: VendorLedger = postcard::from_bytes(&bytes).unwrap();
    for (name, shop) in &mut loaded.shops {
        let offers = data
            .vendors
            .iter()
            .filter(|o| o.vendor == *name)
            .collect::<Vec<_>>();
        let key = shop.goods.keys().find(|k| **k != carbine).unwrap().clone();
        shop.supply(&offers, None);
        let lot = shop.goods[&key];
        assert_eq!(
            (lot.count, lot.condition, lot.level, lot.barter),
            (0, 0.75, 3, 2)
        );
    }
    let restored = loaded.export_flash(data);
    assert_eq!(restored.fields().unwrap().len(), 2);
    assert_eq!(restored.get("random").get("0").get("sost").num(), 0.75);
}
