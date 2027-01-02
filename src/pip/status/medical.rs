//! PipPageStat uses the same dose selector as the H and B shortcuts.
//! Limb rows additionally supply an explicit treatment site to Pers.heal.
use super::*;
use crate::play::{health::addiction_rank, treatment::Organ};

impl Status {
    pub(super) fn medical(&mut self, c: &Content, bag: &Inventory, v: &Vitals) {
        for (name, now, max) in [
            ("hp", v.health, v.max_health),
            ("head", v.organs[0], v.organ_hp),
            ("tors", v.organs[1], v.organ_hp),
            ("legs", v.organs[2], v.organ_hp),
            ("blood", v.blood, v.organ_hp),
            ("mana", v.magic_health, v.max_magic_health),
        ] {
            if name == "head" {
                self.push(
                    "organism",
                    &format!("{}:", c.pip("organism")),
                    String::new(),
                );
            }
            self.rows.push(Row {
                id: name.into(),
                name: if name == "hp" {
                    c.pip(name).into()
                } else {
                    format!("   {}", c.pip(name))
                },
                value: format!("{}/{}", now.round(), max.round()),
                enabled: true,
                bar: Some(now / max),
                factors: None,
            });
        }
        let gear = Protection::equipped(bag, &c.catalog, &c.data);
        for (condition, value, resistance, transmission) in [
            (
                "rad",
                v.radiation.round(),
                "radx",
                v.parameter("radX") * gear.radiation_transmission(),
            ),
            (
                "cut",
                round_tenth(v.bleeding),
                "resbleeding",
                gear.vulnerability(v, 13),
            ),
            (
                "poison",
                round_tenth(v.poison),
                "respoison",
                gear.vulnerability(v, 12),
            ),
        ] {
            self.push(condition, c.pip(condition), value.to_string());
            self.push(
                resistance,
                c.pip(resistance),
                format!("{}%", ((1. - transmission) * 100.).round()),
            );
        }
        // PipPageStat shows the same factor breakdown as the overview for
        // these four medical values. Include only modifiers used by Vitals.
        let params = [
            ("hp", "maxhp", 0),
            ("radx", "radX", 3),
            ("resbleeding", "res/13", 4),
            ("respoison", "res/12", 4),
        ];
        let mut sources = stat_sources(
            &c.data,
            v,
            &gear,
            params.iter().map(|&(_, target, _)| target),
        );
        for (armor, factor) in gear.radiation_sources() {
            if factor != 1. {
                sources
                    .entry("radX")
                    .or_default()
                    .push((format!("armor/{armor}"), Step(Operation::Multiply, factor)));
            }
        }
        for (name, target, style) in params {
            if let Some(steps) = sources.remove(target)
                && let Some(row) = self.rows.iter_mut().find(|row| row.id == name)
            {
                row.factors = Some(Factors {
                    style,
                    base: v.base(target),
                    show_base: true,
                    steps,
                });
            }
        }
        if c.journey.campaign.read().triggers.contains("pet_phoenix") {
            let pet = v.pet_stats(Pet::Phoenix);
            self.push(
                "phoenix",
                c.text("unit/phoenix"),
                format!("{}/{}", pet.hp.round(), pet.max_hp.round()),
            );
        }
        for (id, &points) in &v.addictions {
            if points > 0 {
                let rank = addiction_rank(points);
                self.push(
                    id,
                    c.text(&format!("eff/{id}_ad")),
                    format!("{points}% ({})", c.pip(&format!("ad{rank}"))),
                );
            }
        }
    }
}

impl Row {
    // Resolve from the current inventory for both the footer and the click.
    pub(in crate::pip) fn remedy(
        &self,
        c: &Content,
        bag: &Inventory,
        v: &Vitals,
    ) -> Option<Remedy> {
        let kit = |site: Organ| {
            site.kit(v, bag, &c.catalog, &c.data)
                .map(|id| Remedy::Item(id, Some(site)))
        };
        let name = match self.id.as_str() {
            "hp" => return Some(Remedy::Health),
            "mana" => return Some(Remedy::Mana),
            "head" => return kit(Organ::Head),
            "tors" => return kit(Organ::Torso),
            "legs" => return kit(Organ::Legs),
            "blood" => "bloodpak",
            "rad" => "antiradin",
            "cut" => "pot0",
            "poison" => "antidote",
            "phoenix" => "radcookie",
            id if id.starts_with("post_") => "detoxin",
            _ => return None,
        };
        Some(Remedy::Item(c.catalog.find(Kind::Item, name, 0)?, None))
    }

    pub(in crate::pip) fn medical_stock<'a>(
        &self,
        c: &'a Content,
        bag: &Inventory,
        v: &Vitals,
    ) -> Option<(&'a str, u32)> {
        let (name, group) = match self.remedy(c, bag, v)? {
            Remedy::Health => (c.pip("healpotions"), "hp"),
            Remedy::Mana => (c.text("item/potm1"), "mana"),
            Remedy::Item(id, _) => return Some((c.name(id), bag.quantity(id))),
        };
        let count = bag
            .stacks()
            .filter(|(id, _)| c.entry(*id).heal == group)
            .map(|(_, count)| count)
            .sum();
        Some((name, count))
    }
}
