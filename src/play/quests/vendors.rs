//! Transactions run between menu input and presentation, including while the
//! virtual clock is paused. The game clock resumes for dialogue, not for trade.
use super::*;
use crate::options::GameOptions;
use crate::progression::Progress;

#[derive(Message)]
pub(crate) struct VendorQuest {
    pub vendor: String,
    pub quest: String,
}

#[derive(Message)]
pub(crate) struct AcceptAllQuests;

#[derive(Message, Clone, Copy)]
pub(crate) enum QuestUpdate {
    Trade,
    Dialogue,
    Journal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TaskState {
    Available,
    Report,
    Give,
    Active,
    Done,
}

struct Delivery {
    item: crate::catalog::Id,
    paid: u32,
    count: u32,
    price: u32,
}

impl QuestStage {
    // Quest.chGive caps the shipment before displaying the action or paying.
    fn delivery(
        &self,
        campaign: &CampaignState,
        catalog: &Catalog,
        bag: &Inventory,
    ) -> Option<Delivery> {
        let price = self.pay?;
        let item = self.item(catalog).expect("validated delivery item");
        let paid = self.recorded(campaign);
        let count = bag.quantity(item).min(self.count - paid);
        (count > 0).then_some(Delivery {
            item,
            paid,
            count,
            price,
        })
    }
}

impl Quest {
    fn offered(&self, campaign: &CampaignState, data: &PipData, progress: &Progress) -> bool {
        self.vendor.is_some()
            && self
                .skill
                .as_ref()
                .is_none_or(|(name, needed)| progress.points(name) >= u16::from(*needed))
            && self
                .requires
                .as_ref()
                .is_none_or(|key| campaign.triggers.contains(key))
            && self.land.as_ref().is_none_or(|id| {
                campaign.visited_land(id)
                    || campaign.triggers.contains(&format!("openland_{id}"))
                    || data
                        .destinations
                        .iter()
                        .any(|land| land.id == *id && progress.level >= land.recommended)
            })
    }

    pub(crate) fn bulk_available(
        &self,
        room: &Room,
        campaign: &CampaignState,
        data: &PipData,
        progress: &Progress,
    ) -> bool {
        room.base
            && !self.manual
            && !self.active(campaign)
            && self.offered(campaign, data, progress)
    }

    fn refresh_stages(&self, campaign: &mut CampaignState, catalog: &Catalog, bag: &Inventory) {
        for stage in &self.stages {
            stage.refresh(campaign, catalog, bag);
        }
    }

    fn report(&self, complete: impl Fn(&QuestStage) -> bool) -> Option<&QuestStage> {
        let report = self.stages.iter().find(|s| s.report)?;
        self.stages
            .iter()
            .all(|s| s.report || s.optional || complete(s))
            .then_some(report)
    }

    pub(crate) fn task_state(
        &self,
        vendor: &str,
        campaign: &CampaignState,
        data: &PipData,
        progress: &Progress,
        catalog: &Catalog,
        bag: &Inventory,
    ) -> Option<TaskState> {
        if self.vendor.as_deref() != Some(vendor) || !self.offered(campaign, data, progress) {
            return None;
        }
        Some(if self.done(campaign) {
            TaskState::Done
        } else if !self.active(campaign) {
            TaskState::Available
        } else if self
            .report(|s| s.status(campaign, catalog, bag).done)
            .is_some()
        {
            TaskState::Report
        } else if self
            .stages
            .iter()
            .any(|s| s.delivery(campaign, catalog, bag).is_some())
        {
            TaskState::Give
        } else {
            TaskState::Active
        })
    }
}

impl Rewards<'_, '_> {
    fn offer(
        &mut self,
        quest: &Quest,
        campaign: &mut CampaignState,
        catalog: &Catalog,
        sound: bool,
    ) {
        self.start(quest, campaign, catalog, sound);
        quest.refresh_stages(campaign, catalog, &self.player.0);
    }

    fn submit(&mut self, quest: &Quest, campaign: &mut CampaignState, catalog: &Catalog) {
        // Give first, then check report. A single click may finish the last
        // shipment and report it, even for several different types of goods.
        for stage in &quest.stages {
            if let Some(shipment) = stage.delivery(campaign, catalog, &self.player.0) {
                let count = self.player.0.remove_up_to(shipment.item, shipment.count);
                let delivered = shipment.paid + count;
                campaign
                    .objectives
                    .counts
                    .insert(stage.completion(), delivered);
                self.grant(
                    catalog,
                    GoodKind::Item,
                    "money",
                    0,
                    count.saturating_mul(shipment.price),
                );
                self.focus.withdrawn(shipment.item, count);
                if delivered == stage.count {
                    self.focus.notify("info/doneStage").name = Some(stage.name_key());
                }
            }
        }
        quest.refresh_stages(campaign, catalog, &self.player.0);
        if let Some(report) = quest.report(|s| s.done(campaign))
            && campaign.triggers.insert(report.completion())
        {
            self.focus.notify("info/doneStage").name = Some(report.name_key());
        }
        if quest.objectives_met(campaign) {
            self.finish(quest, campaign, catalog);
        }
    }
}

pub(in crate::play) fn transact(
    mut visits: MessageReader<VendorQuest>,
    mut batch: MessageReader<AcceptAllQuests>,
    (mut journey, room): (ResMut<Journey>, Res<Room>),
    (data, catalog): (Res<PipData>, Res<Catalog>),
    options: Res<GameOptions>,
    mut dialogue: MessageWriter<StoryRequest>,
    mut updates: MessageWriter<QuestUpdate>,
    mut rewards: Rewards,
) {
    let mut trade = None;
    for visit in visits.read() {
        trade.get_or_insert(QuestUpdate::Trade);
        let Some(quest) = data.quests.iter().find(|q| q.id == visit.quest) else {
            continue;
        };
        // A previous order in this batch may have consumed the proof or goods.
        let mut campaign = journey.campaign.write();
        let line = match quest.task_state(
            &visit.vendor,
            &campaign,
            &data,
            &rewards.player.1.progress,
            &catalog,
            &rewards.player.0,
        ) {
            Some(TaskState::Available) => {
                rewards.offer(quest, &mut campaign, &catalog, true);
                quest.intro.as_ref()
            }
            Some(TaskState::Give | TaskState::Report) => {
                rewards.submit(quest, &mut campaign, &catalog);
                quest.outro.as_ref().filter(|_| quest.done(&campaign))
            }
            Some(TaskState::Active) => {
                quest.refresh_stages(&mut campaign, &catalog, &rewards.player.0);
                continue;
            }
            Some(TaskState::Done) | None => continue,
        };
        if options.dialogue
            && let Some(id) = line
        {
            dialogue.write(StoryRequest::Dialog(id.clone()));
            trade = Some(QuestUpdate::Dialogue);
        }
    }
    if let Some(update) = trade {
        updates.write(update);
    }
    if batch.read().count() > 0 {
        let mut campaign = journey.campaign.write();
        for quest in &data.quests {
            if quest.bulk_available(&room, &campaign, &data, &rewards.player.1.progress) {
                rewards.offer(quest, &mut campaign, &catalog, false);
            }
        }
        updates.write(QuestUpdate::Journal);
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/play/quests/vendors.rs"]
mod tests;
