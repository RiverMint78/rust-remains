//! The current station is available only for this visit to the Pip-Buck.
//! Plans are reusable inventory items. Missing materials never hide a recipe.
use super::*;
pub(super) use crate::play::items::Task;
use crate::play::items::{Job, Maintenance, report_items};

#[derive(Default)]
pub(super) struct Station {
    pub at: Option<CraftStation>,
    pub source: Option<WorkAt>,
    pub page: u8,
    pub recipes: Vec<usize>,
    pub jobs: Vec<Job>,
}

impl Station {
    pub fn tabs(&self) -> std::ops::RangeInclusive<u8> {
        match self.at {
            Some(CraftStation::Workbench) => 1..=3,
            Some(CraftStation::PortableRepair) => 3..=3,
            _ => 1..=1,
        }
    }

    fn maintenance(&self) -> Option<Maintenance> {
        match self.page {
            2 => Some(Maintenance::Upgrade),
            3 => Some(Maintenance::Repair),
            _ => None,
        }
    }

    pub fn apply(
        &self,
        c: &Content,
        id: Id,
        bag: &mut Inventory,
        stats: &mut Vitals,
        focus: &mut Focus,
    ) -> bool {
        self.at
            .zip(self.maintenance())
            .is_some_and(|(station, action)| station.maintain(action, c, id, bag, stats, focus))
    }

    pub fn refresh(&mut self, c: &Content, bag: &Inventory, stats: &Vitals) {
        self.recipes.clear();
        self.jobs.clear();
        if !self.tabs().contains(&self.page) {
            self.page = *self.tabs().start();
        }
        let Some(station) = self.at else { return };
        if let Some(action) = self.maintenance() {
            if self.page == 3
                && let Some(id) = c.owned_owl(bag)
                && let Some(job) = station.job(action, c, bag, stats, id)
            {
                self.jobs.push(job);
            }
            for (id, _) in bag.gear() {
                if let Some(job) = station.job(action, c, bag, stats, id) {
                    self.jobs.push(job);
                }
            }
            if self.page == 2 {
                self.jobs.sort_by_key(|job| {
                    (
                        matches!(job.task, Task::UpgradeWeapon { .. }),
                        c.entry(job.id).rank,
                    )
                });
            }
            return;
        }
        let recipes = &c.data.recipes;
        for (i, recipe) in recipes.iter().enumerate() {
            if station.offers(recipe, c, bag) {
                self.recipes.push(i);
            }
        }
        // Keep the source order for tied rows, as in PipPageWork.
        self.recipes.sort_by_key(|&i| {
            let r = &recipes[i];
            (!r.meets_skill(stats), &r.skill, r.rank)
        });
    }
}

// Quest and acquisition readers run in the fixed schedule. Retain every
// craft and purchase while the inventory pauses that schedule.
pub(super) fn rewards(
    mut menu: ResMut<Menu>,
    items: MessageWriter<crate::play::ItemTaken>,
    triggers: MessageWriter<crate::play::Trigger>,
    catalog: Res<Catalog>,
    data: Res<PipData>,
) {
    if menu.received.is_empty() {
        return;
    }
    report_items(
        menu.owner,
        menu.received.drain(..),
        (&catalog, &data),
        items,
        triggers,
    );
}
