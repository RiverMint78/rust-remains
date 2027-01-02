//! PipPageMed bills the selected injury immediately. The doctor and the
//! repaired machine use the same rates, with different payment items.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Service {
    Doctor,
    Machine,
    Charity,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Treatment {
    Health,
    Organ(usize),
    Blood,
    Magic,
    Radiation,
    Wound,
    Poison,
}

use Treatment::*;

// The heading between HP and the organs occupies a full, non-clickable line.
pub(super) fn rows() -> impl Iterator<Item = (Vec2, Option<Treatment>)> {
    [
        Some(Health),
        None,
        Some(Organ(0)),
        Some(Organ(1)),
        Some(Organ(2)),
        Some(Blood),
        Some(Magic),
        Some(Radiation),
        Some(Wound),
        Some(Poison),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, treatment)| (Vec2::Y * (index as f32 * ROW_HEIGHT), treatment))
}

impl Service {
    pub fn currency(self) -> &'static str {
        match self {
            Self::Doctor => "money",
            Self::Machine => "gel",
            Self::Charity => "good",
        }
    }
}

impl Treatment {
    pub fn condition(self, v: &Vitals) -> (String, usize) {
        let stages = v.injury_stages();
        let (organ, level) = match self {
            Organ(i) => (["Head", "Tors", "Legs"][i], stages[i].min(3)),
            Blood => ("Blood", stages[3].min(3)),
            Magic => ("Mana", stages[4]),
            _ => return (self.name().into(), 0),
        };
        (format!("stat{organ}{level}"), level)
    }

    pub fn name(self) -> &'static str {
        match self {
            Health => "hp",
            Organ(i) => ["head", "tors", "legs"][i],
            Blood => "blood",
            Magic => "mana",
            Radiation => "rad",
            Wound => "cut",
            Poison => "poison",
        }
    }

    pub fn reading(self, v: &Vitals) -> (f32, Option<f32>) {
        match self {
            Health => (v.health, Some(v.max_health)),
            Organ(i) => (v.organs[i], Some(v.organ_hp)),
            Blood => (v.blood, Some(v.organ_hp)),
            Magic => (v.magic_health, Some(v.max_magic_health)),
            Radiation => (v.radiation, None),
            Wound => (v.bleeding, None),
            Poison => (v.poison, None),
        }
    }

    // Pers.setGlobalDif prices. One visit restores up to 200 organ or
    // blood points or 100 points of magic health, independently of HP.
    fn rate(self, v: &Vitals) -> f32 {
        let hard = v.difficulty >= 3;
        match self {
            Health => 0.5,
            Organ(_) | Blood => {
                if hard {
                    1.
                } else {
                    0.5
                }
            }
            Magic => 1.,
            Radiation => {
                if hard {
                    1.5
                } else {
                    1.
                }
            }
            Wound | Poison => {
                if hard {
                    6.
                } else {
                    4.
                }
            }
        }
    }

    pub fn price(self, v: &Vitals) -> f32 {
        let need = match self {
            Health => v.max_health - v.radiation - v.health,
            Organ(i) => (v.organ_hp - v.organs[i]).min(200.),
            Blood => (v.organ_hp - v.blood).min(200.),
            Magic => (v.max_magic_health - v.magic_health).min(100.),
            Radiation => v.radiation,
            Wound => v.bleeding,
            Poison => v.poison,
        };
        need.max(0.) * self.rate(v)
    }

    pub fn treat(
        self,
        service: Service,
        catalog: &Catalog,
        bag: &mut Inventory,
        v: &mut Vitals,
    ) -> (u32, Option<(NumberKind, f32)>) {
        let id = catalog
            .find(Kind::Item, service.currency(), 0)
            .expect("clinic currency");
        let available = bag.quantity(id);
        let bill = self.price(v).min(available as f32);
        // Early-game emergency care allows a stranded player to travel again.
        let first_aid = matches!(self, Organ(_) | Blood)
            && available == 0
            && v.progress.level < 7
            && self.reading(v).0 <= 127.;
        let amount = if first_aid { 49. } else { bill / self.rate(v) };
        if amount <= 0. {
            return (0, None);
        }
        // Report the applied change, independently of the rounded bill.
        let mut recovery = None;
        match self {
            Health => recovery = Some((NumberKind::Regeneration, v.recover_health(amount))),
            Organ(i) => v.organs[i] = (v.organs[i] + amount).min(v.organ_hp),
            Blood => v.blood = (v.blood + amount).min(v.organ_hp),
            Magic => recovery = Some((NumberKind::MagicHealth, v.recover_magic(amount))),
            Radiation => v.radiation = (v.radiation - amount).max(0.),
            Wound => v.bleeding = (v.bleeding - amount).max(0.),
            Poison => v.poison = (v.poison - amount).max(0.),
        }
        if matches!(self, Organ(_) | Blood) {
            v.update_trauma();
        }
        (bag.remove_up_to(id, bill.round() as u32), recovery)
    }
}

#[test]
fn clinic_reports_only_the_health_and_magic_actually_restored() {
    let catalog = Catalog::fixture(&[("money", Role::Stack)]);
    let caps = catalog.find(Kind::Item, "money", 0).unwrap();
    let mut bag = Inventory::default();
    bag.add_stack(caps, 10);
    let mut v = Vitals::new(default());
    v.radiation = 10.;
    v.health = v.max_health - 18.;
    v.healing = 5.;
    v.magic_health -= 3.;
    let mut treat = |item: Treatment| item.treat(Service::Doctor, &catalog, &mut bag, &mut v);
    assert_eq!(treat(Health), (4, Some((NumberKind::Regeneration, 8.))));
    assert_eq!(treat(Health), (0, None));
    assert_eq!(treat(Magic), (3, Some((NumberKind::MagicHealth, 3.))));
    assert_eq!(treat(Magic), (0, None));
    assert_eq!(bag.quantity(caps), 3);
    assert_eq!((v.health, v.healing), (v.max_health - 10., 0.));
    assert_eq!(v.magic_health, v.max_magic_health);
}

#[test]
#[ignore = "requires compiled clinic currencies and player data"]
fn velvet_obeys_clinic_restrictions_and_charges_only_kindness() {
    let (catalog, data) = crate::content::inventory_tables();
    let mut menu = Menu {
        section: Section::Trade,
        ..default()
    };
    menu.trade.tab = trade::Tab::Clinic(Service::Charity);
    let [x, y, width, height] = data.layout["row"];
    let hp = vec2(x + width / 2., y + height / 2.);
    menu.cursor = Some(hp);
    menu.point(data);
    assert!(menu.hover == Target::Clinic(Service::Charity, Health));
    assert!(menu.requires_control());
    menu.cursor = Some(hp + Vec2::Y * ROW_HEIGHT);
    assert!(menu.hit(data) == Target::Outside);
    menu.section = Section::Status;
    menu.hover = Target::Row(Line::Stat(0));
    assert!(!menu.requires_control());

    let caps = catalog.find(Kind::Item, "money", 0).unwrap();
    let kindness = catalog.find(Kind::Item, "good", 0).unwrap();
    let mut bag = Inventory::default();
    bag.add_stack(caps, 35);
    bag.add_stack(kindness, 10);
    let mut v = Vitals::new(data.physiology);
    v.health = v.max_health - 40.;
    assert_eq!(
        Health.treat(Service::Charity, catalog, &mut bag, &mut v),
        (10, Some((NumberKind::Regeneration, 20.)))
    );
    assert_eq!(v.health, v.max_health - 20.);
    assert_eq!((bag.quantity(kindness), bag.quantity(caps)), (0, 35));
    v.organs[0] = 120.;
    for _ in 0..2 {
        assert_eq!(
            Organ(0).treat(Service::Charity, catalog, &mut bag, &mut v),
            (0, None)
        );
    }
    assert_eq!(v.organs[0], 169.);
    assert_eq!(bag.quantity(caps), 35);
}
