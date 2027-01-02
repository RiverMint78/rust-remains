//! Plans are reusable inventory items. Materials can come from the player's vault.
use super::*;
use crate::pip_data::Recipe;
use std::time::Duration;

#[derive(Clone, Copy)]
pub enum WorkAt {
    Station(Entity),
    Portable(Id),
}

impl crate::room::Object {
    pub(crate) fn craft_station(&self) -> Option<CraftStation> {
        if self.kind != crate::room::Kind::Station {
            return None;
        }
        match self.all_action.as_str() {
            "stove" => Some(CraftStation::Stove),
            "lab" => Some(CraftStation::Lab),
            "work" => Some(CraftStation::Workbench),
            _ => None,
        }
    }
}

/// Execute a recipe in the player's active room without opening a menu.
pub fn craft(world: &mut World, player: Entity, at: WorkAt, recipe: usize) -> Option<(Id, u32)> {
    world
        .run_system_cached_with(make, (player, at, recipe))
        .unwrap()
}

fn make(
    In((actor, at, recipe)): In<(Entity, WorkAt, usize)>,
    mut players: Query<(&PlayerId, &Player, &mut Inventory, &Vitals, &mut Focus)>,
    props: Query<crate::play::TargetBody>,
    c: ItemData,
    story: Res<StoryState>,
    clock: Res<Time<Real>>,
    items: MessageWriter<crate::play::ItemTaken>,
    triggers: MessageWriter<crate::play::Trigger>,
) -> Option<(Id, u32)> {
    let (&owner, player, mut bag, stats, mut focus) = players.get_mut(actor).ok()?;
    if !can_manage(&bag, stats, Some((owner, &story))) {
        return None;
    }
    let station = at.resolve(&c, &props, owner, Some((player, stats)), &bag)?;
    let product = station.make(&c, recipe, &mut bag, stats, &mut focus, clock.elapsed())?;
    report_items(owner, [product], (&c.catalog, &c.data), items, triggers);
    Some(product)
}

impl WorkAt {
    pub(crate) fn resolve(
        self,
        c: &ItemData,
        props: &Query<crate::play::TargetBody>,
        owner: PlayerId,
        approaching: Option<(&Player, &Vitals)>,
        bag: &Inventory,
    ) -> Option<CraftStation> {
        match self {
            Self::Station(entity) => c
                .service(
                    props,
                    entity,
                    approaching.map(|(player, stats)| (owner, player, stats)),
                )?
                .craft_station(),
            Self::Portable(id) => {
                if bag.quantity(id) == 0 || c.journey.in_combat(owner) {
                    return None;
                }
                match c.data.item_use(&c.catalog, id, SelectionSource::Ordinary).1 {
                    ItemUse::Station(station) => Some(station),
                    _ => None,
                }
            }
        }
    }
}

impl Recipe {
    pub(crate) fn meets_skill(&self, stats: &Vitals) -> bool {
        stats.progress.rank(&self.skill) >= self.rank
    }

    pub(crate) fn materials<'a>(
        &'a self,
        catalog: &'a Catalog,
    ) -> impl Iterator<Item = (Id, u32)> + 'a {
        self.ingredients.iter().map(|(key, n)| {
            let id = catalog
                .find(Kind::Item, key, 0)
                .expect("compiled recipe item");
            (id, *n)
        })
    }

    fn check(&self, c: &ItemData, bag: &Inventory, stats: &Vitals, focus: &mut Focus) -> bool {
        if !self.meets_skill(stats) {
            focus.reward(
                "info/needSkill",
                format!("eff/{}", self.skill),
                self.rank.into(),
            );
            return false;
        }
        // PipPageWork.checkScheme also uses stored components at field
        // workbenches. Equipment, plans and ordinary item use stay local.
        if self
            .materials(&c.catalog)
            .any(|(id, n)| bag.materials(id) < n)
        {
            focus.notify("info/noMaterials");
            return false;
        }
        true
    }

    fn spend(&self, c: &ItemData, bag: &mut Inventory) {
        for (id, n) in self.materials(&c.catalog) {
            bag.spend_material(id, n);
        }
    }

    pub(crate) fn display_id(&self, catalog: &Catalog) -> Id {
        catalog
            .find(self.kind, &self.product, 0)
            .expect("compiled product")
    }

    pub(crate) fn output_id(&self, catalog: &Catalog) -> Id {
        catalog
            .find(self.output, &self.product, 0)
            .expect("compiled output")
    }
}

impl CraftStation {
    pub(crate) fn offers(self, recipe: &Recipe, c: &ItemData, bag: &Inventory) -> bool {
        let matches = self == recipe.station
            || (self == Self::Workbench && recipe.station == Self::Explosives);
        if !matches || c.count(bag, &recipe.plan) == 0 {
            return false;
        }
        if !recipe.single {
            return true;
        }
        let id = recipe.output_id(&c.catalog);
        match recipe.output {
            Kind::Item => bag.quantity(id) == 0,
            _ => bag.owned_variant(id).is_none(),
        }
    }

    pub(crate) fn make(
        self,
        c: &ItemData,
        index: usize,
        bag: &mut Inventory,
        stats: &Vitals,
        focus: &mut Focus,
        now: Duration,
    ) -> Option<(Id, u32)> {
        let recipe = c.data.recipes.get(index)?;
        if !self.offers(recipe, c, bag) || !recipe.check(c, bag, stats, focus) {
            return None;
        }
        let product = recipe.output_id(&c.catalog);
        let count = recipe.yield_count(&stats.progress);
        // Keep the player's current selection, including empty hooves. Only
        // spend materials after the inventory accepts the output.
        if bag
            .take_drop(
                &c.catalog,
                product,
                count,
                1.,
                now,
                SelectionRules {
                    action_blocked: true,
                },
            )
            .is_err()
        {
            focus.notify("info/noAct");
            return None;
        }
        recipe.spend(c, bag);
        let (message, value) = match recipe.output {
            Kind::Weapon => {
                bag.load_crafted_weapon(&c.catalog, &c.data, product);
                ("info/created", None)
            }
            Kind::Armor => ("info/created3", None),
            Kind::Item if c.entry(product).category == "impl" => ("info/created4", None),
            Kind::Item => ("info/created2", Some(bag.quantity(product))),
        };
        let notice = focus.notify(message);
        notice.name = Some(c.key(recipe.display_id(&c.catalog)));
        notice.value = value;
        Some((product, count))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Maintenance {
    Upgrade,
    Repair,
}

pub fn maintain(world: &mut World, actor: Entity, at: WorkAt, action: Maintenance, id: Id) -> bool {
    world
        .run_system_cached_with(service, (actor, at, action, id))
        .unwrap()
}

fn service(
    In((actor, at, action, id)): In<(Entity, WorkAt, Maintenance, Id)>,
    mut players: Query<(&PlayerId, &Player, &mut Inventory, &mut Vitals, &mut Focus)>,
    props: Query<crate::play::TargetBody>,
    c: ItemData,
    story: Res<StoryState>,
) -> bool {
    let Ok((&owner, player, mut bag, mut stats, mut focus)) = players.get_mut(actor) else {
        return false;
    };
    if !can_manage(&bag, &stats, Some((owner, &story))) {
        return false;
    }
    let Some(station) = at.resolve(&c, &props, owner, Some((player, &stats)), &bag) else {
        return false;
    };
    station.maintain(action, &c, id, &mut bag, &mut stats, &mut focus)
}

pub(crate) struct Job {
    pub id: Id,
    pub task: Task,
}

pub(crate) enum Task {
    UpgradeWeapon { recipe: usize, variant: Id },
    UpgradeArmor { material: Id, count: u32 },
    Repair { material: Id, points: f32 },
}

impl Task {
    pub fn part(&self) -> Option<(Id, u32)> {
        match *self {
            Self::UpgradeWeapon { .. } => None,
            Self::UpgradeArmor { material, count } => Some((material, count)),
            Self::Repair { material, .. } => Some((material, 1)),
        }
    }
}

impl CraftStation {
    pub(crate) fn job(
        self,
        action: Maintenance,
        c: &ItemData,
        bag: &Inventory,
        stats: &Vitals,
        id: Id,
    ) -> Option<Job> {
        let def = c.catalog.get(id);
        let level = bag.armor_level(id);
        let item = |key: &str| c.catalog.find(Kind::Item, key, 0);
        if action == Maintenance::Upgrade {
            if self != Self::Workbench {
                return None;
            }
            if def.role.kind() == Kind::Weapon {
                // PipPageWork, page 2: an owned craft weapon is itself
                // sufficient to attempt an upgrade. No second plan is spent.
                if def.variant != 0 || c.entry(id).skill != 3 || bag.owned_variant(id) != Some(id) {
                    return None;
                }
                let variant = c.catalog.find(Kind::Weapon, &def.name, 1)?;
                let recipe = c
                    .data
                    .recipes
                    .iter()
                    .position(|r| r.output == Kind::Weapon && r.product == def.name.as_ref())?;
                return Some(Job {
                    id,
                    task: Task::UpgradeWeapon { recipe, variant },
                });
            }
            if level >= stats.bonuses.value("maxArmorLvl", 0.) as u8 {
                return None;
            }
            let next = c.data.armor_for(def, level + 1)?;
            return Some(Job {
                id,
                task: Task::UpgradeArmor {
                    material: item(&next.component)?,
                    count: next.upgrade_parts,
                },
            });
        }
        if !matches!(self, Self::Workbench | Self::PortableRepair) {
            return None;
        }
        let multiplier = stats.parameter("repairMult");
        let (hp, max, material, points) = if matches!(c.entry(id).pet_info(), Some(Pet::Owl)) {
            if bag.quantity(id) == 0 {
                return None;
            }
            let owl = stats.pet_stats(Pet::Owl);
            (owl.hp, owl.max_hp, item("scrap")?, 100. * multiplier)
        } else {
            let (hp, max) = bag.repair_condition(&c.catalog, &c.data, id)?;
            let base = max as f32 * multiplier;
            let (material, points) = if let Some(a) = c.data.armor_for(def, level) {
                if a.und || a.norep {
                    return None;
                }
                (item(&a.component)?, base / a.repair_parts as f32)
            } else {
                (item("frag")?, base * c.entry(id).repair_eff * 0.25)
            };
            (hp as f32, max as f32, material, points)
        };
        (hp < max && points >= 1.).then_some(Job {
            id,
            task: Task::Repair { material, points },
        })
    }

    pub(crate) fn maintain(
        self,
        action: Maintenance,
        c: &ItemData,
        id: Id,
        bag: &mut Inventory,
        stats: &mut Vitals,
        focus: &mut Focus,
    ) -> bool {
        // Re-evaluate the target level and cost before committing the work.
        let Some(Job { id, task }) = self.job(action, c, bag, stats, id) else {
            if action == Maintenance::Repair {
                focus.notify("info/noRepair");
            }
            return false;
        };
        if let Task::UpgradeWeapon { recipe, variant } = task {
            let plan = &c.data.recipes[recipe];
            if !plan.check(c, bag, stats, focus) || !bag.upgrade_weapon(&c.catalog, id, variant) {
                return false;
            }
            plan.spend(c, bag);
            focus.notify("info/created").item = Some(variant);
            return true;
        }
        let Some((part, count)) = task.part() else {
            return false;
        };
        if bag.quantity(part) + if c.room.base { bag.stored(part) } else { 0 } < count {
            focus.notify("info/noMaterials");
            return false;
        }
        if let Task::Repair { points, .. } = task {
            let repaired = match c.entry(id).pet_info() {
                Some(Pet::Owl) => stats.heal_pet(Pet::Owl, points),
                _ => bag.repair_gear(&c.catalog, &c.data, id, points as u32),
            };
            if !repaired {
                return false;
            }
            if c.entry(id).kind == Kind::Weapon {
                let notice = focus.notify("info/repairWeapon");
                notice.item = Some(id);
                notice.value = bag.durability(id).map(|hp| (hp * 100.).round() as u32);
            }
        } else {
            if !bag.upgrade_armor(id) {
                return false;
            }
            focus.notify("info/upArmor");
        }
        bag.spend_material(part, count);
        true
    }
}
