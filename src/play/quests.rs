//! Quest starts retain their original save keys. Stages and rewards survive
//! room changes and reloads independently of the objects that triggered them.
use super::journey::CampaignState;
use super::*;
use crate::pip_data::{Collection, PipData, Quest, QuestStage};

#[cfg(feature = "client")]
pub(super) mod vendors;

/// Event totals and quantities already handed over persist independently
/// of the items the player happens to be carrying.
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct QuestProgress {
    pub(super) counts: std::collections::BTreeMap<String, u32>,
    pub(crate) reputation: i32,
}

#[cfg(feature = "client")]
impl QuestProgress {
    pub(super) fn validate(&self, data: &PipData) -> Result<(), &'static str> {
        for (key, count) in &self.counts {
            if !data.quests.iter().flat_map(|q| &q.stages).any(|s| {
                s.tracks_count() && s.completion() == *key && (1..=s.count).contains(count)
            }) {
                return Err("unknown objective or invalid objective count");
            }
        }
        Ok(())
    }
}

#[cfg(feature = "client")]
impl Journey {
    pub(super) fn restore_quest_links(&mut self, data: &PipData, commands: &mut Commands) {
        // Keep saved counts and reputation authoritative. Only link the
        // completed quest to its available shipment and follow-up quests.
        let mut campaign = self.campaign.write();
        for quest in &data.quests {
            if !quest.done(&campaign) {
                continue;
            }
            // Quest restores a missing unlock without replaying rewards.
            // Keep an existing value, including a shipment already released.
            if let Some(unlock) = &quest.unlock {
                let key = unlock.split('=').next();
                if !campaign
                    .triggers
                    .iter()
                    .any(|flag| flag.split('=').next() == key)
                {
                    campaign.triggers.insert(unlock.clone());
                }
            }
            // Game.prepare starts missing successors only on load. In normal
            // play the conversations own their timing, deposits and notices.
            for next in &quest.next {
                if !campaign.triggers.contains(next) {
                    commands.write_message(Change::Start(next.clone()));
                }
            }
        }
    }
}

#[derive(Message)]
pub(crate) enum Change {
    Start(String),
    Stage(String, u8),
    Show(String, u8),
    Count(String),
    Defeat(crate::catalog::Id),
    Bestiary(usize),
}

impl Change {
    // Unit.incStat credits a final death regardless of the killer or XP.
    pub(crate) fn bestiary(obj: &crate::room::Object) -> Option<Self> {
        obj.actor.as_ref()?.guide.map(Self::Bestiary)
    }
}

impl Quest {
    pub fn active(&self, campaign: &CampaignState) -> bool {
        campaign.triggers.contains(&self.id)
    }

    pub(super) fn completion(&self) -> String {
        format!("quest/{}/done", self.id)
    }

    pub fn done(&self, campaign: &CampaignState) -> bool {
        campaign.triggers.contains(&self.completion())
    }

    fn objectives_met(&self, campaign: &CampaignState) -> bool {
        self.stages
            .iter()
            .all(|stage| stage.optional || stage.done(campaign))
    }

    // Quest.isResult checks declaration order, including optional stages.
    // Revealing a step does not complete it or revoke it on later item loss.
    fn reveal_results(&self, campaign: &mut CampaignState) {
        if !self.stages.iter().any(|stage| stage.result) {
            return;
        }
        for stage in &self.stages {
            if stage.result && !stage.visible(campaign) {
                campaign
                    .triggers
                    .insert(format!("{}/visible", stage.completion()));
            }
            if !stage.done(campaign) {
                break;
            }
        }
    }

    pub fn name_key(&self) -> String {
        format!("txt/{}", self.id)
    }

    pub fn info_key(&self) -> String {
        format!("quest_info/{}", self.id)
    }
}

#[cfg(feature = "client")]
pub(crate) struct StageStatus {
    pub done: bool,
    pub progress: Option<(u32, u32)>,
    pub hidden: bool,
    pub pending: u32,
}

impl QuestStage {
    #[cfg(feature = "client")]
    pub(super) fn tracks_count(&self) -> bool {
        self.pay.is_some() || matches!(self.collect, Some(Collection::Event(_)))
    }

    pub(super) fn completion(&self) -> String {
        format!("quest/{}/{}", self.quest, self.id)
    }

    pub fn done(&self, campaign: &CampaignState) -> bool {
        campaign.triggers.contains(&self.completion())
    }

    pub fn visible(&self, campaign: &CampaignState) -> bool {
        !self.invisible
            || self.done(campaign)
            || campaign
                .triggers
                .contains(&format!("{}/visible", self.completion()))
    }

    pub fn name_key(&self) -> String {
        format!("txt/{}{}", self.quest, self.id)
    }

    pub fn collection_item(&self) -> Option<&str> {
        match self.collect.as_ref()? {
            Collection::Item(name) => Some(name),
            Collection::Event(_) | Collection::Weapon(_) => None,
        }
    }

    fn item(&self, catalog: &Catalog) -> Option<crate::catalog::Id> {
        let (kind, name) = match self.collect.as_ref()? {
            Collection::Item(name) => (GoodKind::Item, name),
            Collection::Weapon(name) => (GoodKind::Weapon, name),
            Collection::Event(_) => return None,
        };
        catalog.find(kind, name, 0)
    }

    pub fn progress(
        &self,
        campaign: &CampaignState,
        catalog: &Catalog,
        bag: &Inventory,
    ) -> Option<(u32, u32)> {
        let count = match self.collect.as_ref()? {
            Collection::Item(_) | Collection::Weapon(_) if self.pay.is_none() => {
                if self.usable && self.done(campaign) {
                    self.count
                } else if campaign
                    .triggers
                    .contains(&format!("quest/{}/done", self.quest))
                {
                    // Closing a job must not mark an optional objective accomplished.
                    if self.done(campaign) { self.count } else { 0 }
                } else {
                    let id = self.item(catalog)?;
                    if matches!(self.collect, Some(Collection::Weapon(_))) {
                        u32::from(bag.owned_variant(id).is_some())
                    } else {
                        bag.quantity(id).min(self.count)
                    }
                }
            }
            _ => self.recorded(campaign),
        };
        Some((count, self.count))
    }

    // A paid delivery counts only what was handed over. The journal shows
    // the full stack still in the bag, even when it exceeds the remainder.
    #[cfg(feature = "client")]
    pub(crate) fn status(
        &self,
        campaign: &CampaignState,
        catalog: &Catalog,
        bag: &Inventory,
    ) -> StageStatus {
        let progress = self.progress(campaign, catalog, bag);
        let done = progress.map_or_else(|| self.done(campaign), |(have, need)| have == need);
        let held =
            if !done && (self.hidden || self.pay.is_some()) && self.collection_item().is_some() {
                bag.quantity(self.item(catalog).expect("validated collection item"))
            } else {
                progress.map_or(0, |(count, _)| count)
            };
        StageStatus {
            done,
            progress,
            hidden: self.hidden && !done && held == 0,
            pending: if self.pay.is_some() && !done { held } else { 0 },
        }
    }

    fn recorded(&self, campaign: &CampaignState) -> u32 {
        campaign
            .objectives
            .counts
            .get(&self.completion())
            .copied()
            .unwrap_or(0)
    }

    fn refresh(
        &self,
        campaign: &mut CampaignState,
        catalog: &Catalog,
        bag: &Inventory,
    ) -> Option<u32> {
        let (count, needed) = self.progress(campaign, catalog, bag)?;
        if count == needed {
            campaign.triggers.insert(self.completion());
        } else {
            campaign.triggers.remove(&self.completion());
        }
        Some(count)
    }
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Rewards<'w, 's> {
    data: Res<'w, PipData>,
    player:
        crate::LocalActor<'w, 's, (&'static mut Inventory, &'static mut Vitals, &'static Player)>,
    focus: crate::LocalActor<'w, 's, &'static mut Focus>,
    sound: MessageWriter<'w, Cue>,
    xp: MessageWriter<'w, Experience>,
    clock: Res<'w, Time<Real>>,
    commands: Commands<'w, 's>,
}

impl Rewards<'_, '_> {
    fn grant(&mut self, catalog: &Catalog, kind: GoodKind, name: &str, variant: u8, count: u32) {
        if count == 0 {
            return;
        }
        let id = catalog
            .find(kind, name, variant)
            .expect("validated quest item");
        let pickup = ItemTaken {
            owner: crate::play::PlayerId::HOST,
            id,
            count,
            feet: Some(self.player.2.feet),
        };
        let (bag, stats, _) = &mut *self.player;
        pickup
            .acquire(
                (catalog, &self.data),
                (stats, bag),
                self.clock.elapsed(),
                &mut self.focus,
                Acquisition::Reward,
            )
            .expect("validated quest grant");
        self.commands.write_message(pickup);
    }

    fn start(
        &mut self,
        quest: &Quest,
        campaign: &mut CampaignState,
        catalog: &Catalog,
        sound: bool,
    ) {
        if !campaign.triggers.insert(quest.id.clone()) {
            return;
        }
        self.focus.notify("info/addTask").name = Some(quest.name_key());
        if sound {
            audible(&mut self.sound, "quest", 1.);
        }
        for item in &quest.deposits {
            self.grant(catalog, item.kind, &item.name, item.variant, item.count);
        }
    }

    fn finish(&mut self, quest: &Quest, campaign: &mut CampaignState, catalog: &Catalog) {
        if !campaign.triggers.insert(quest.completion()) {
            return;
        }
        campaign.objectives.reputation = campaign
            .objectives
            .reputation
            .saturating_add(quest.reputation);
        for stage in quest.stages.iter().filter(|s| s.consume) {
            if let Some(item) = stage.item(catalog) {
                let removed = if matches!(stage.collect, Some(Collection::Weapon(_))) {
                    u32::from(self.player.0.hand_over(catalog, &self.data, item))
                } else {
                    self.player.0.remove_up_to(item, stage.count)
                };
                self.focus.withdrawn(item, removed);
            }
        }
        if let Some(trigger) = &quest.unlock {
            campaign.triggers.insert(trigger.clone());
        }
        for item in &quest.rewards {
            self.grant(catalog, item.kind, &item.name, item.variant, item.count);
        }
        let granted = self
            .player
            .1
            .progress
            .grant_skill_points(quest.skill_points);
        if granted > 0 {
            let mut learned = Vec::new();
            if self
                .player
                .1
                .progress
                .auto_allocate(&self.data.progression, &mut learned)
            {
                self.player.1.recalculate(&self.data);
            }
            if granted == 1 {
                self.focus.notify("info/skillPoint");
            } else {
                self.focus
                    .reward("info/skillPoints", String::new(), granted);
            }
            audible(&mut self.sound, "skill", 1.);
            self.focus.report_growth(learned, &mut self.sound);
        }
        if quest.xp > 0 {
            self.xp.write(Experience {
                amount: quest.xp,
                center: None,
            });
        }
        self.focus.notify("info/doneTask").name = Some(quest.name_key());
        audible(&mut self.sound, "quest_ok", 1.);
    }
}

pub(super) fn resolve(
    mut changes: ResMut<Messages<Change>>,
    mut pickups: MessageReader<ItemTaken>,
    mut journey: ResMut<Journey>,
    data: Res<PipData>,
    catalog: Res<Catalog>,
    mut rewards: Rewards,
) {
    if changes.is_empty() && pickups.is_empty() && !rewards.player.0.is_added() {
        return;
    }
    let mut campaign = journey.campaign.write();
    let mut counted = Vec::new();
    // The campaign is the sole consumer of these counters. Pickups also feed
    // the HUD and shortcuts and keep their independent readers.
    for ref change in changes.drain() {
        let id = match change {
            Change::Start(id) | Change::Stage(id, _) | Change::Show(id, _) => id,
            Change::Bestiary(index) => {
                let id = &data.bestiary[*index].id;
                let count = campaign.defeats.entry(id.clone()).or_default();
                *count = count.saturating_add(1);
                continue;
            }
            Change::Count(_) | Change::Defeat(_) => {
                for quest in &data.quests {
                    if !quest.active(&campaign) || quest.done(&campaign) {
                        continue;
                    }
                    for stage in &quest.stages {
                        let Some(Collection::Event(id)) = &stage.collect else {
                            continue;
                        };
                        let matches = match change {
                            Change::Count(event) => id == event,
                            Change::Defeat(gear) => {
                                id.strip_prefix("kill_") == Some(catalog.get(*gear).name.as_ref())
                            }
                            _ => false,
                        };
                        if matches {
                            let key = stage.completion();
                            let n = campaign.objectives.counts.entry(key).or_default();
                            *n = n.saturating_add(1).min(stage.count);
                            counted.push((quest.id.as_str(), stage.id));
                        }
                    }
                }
                continue;
            }
        };
        let Some(quest) = data.quests.iter().find(|q| q.id == *id) else {
            eprintln!("Unknown quest {id}");
            continue;
        };
        // Game.showQuest reveals a step even if the employer has not been
        // met yet. It does not grant a deposit or complete the objective.
        if let Change::Show(_, index) = change {
            if !quest.done(&campaign)
                && let Some(stage) = quest.stages.iter().find(|s| s.id == *index)
                && campaign
                    .triggers
                    .insert(format!("{}/visible", stage.completion()))
            {
                rewards.focus.notify("info/addTask2").name = Some(stage.name_key());
                audible(&mut rewards.sound, "quest", 1.);
            }
            continue;
        }
        // Game.closeQuest can record a stage before the player has met
        // the employer. Only accepting the job grants its advance.
        if quest.vendor.is_some()
            && !quest.active(&campaign)
            && let Change::Stage(_, index @ 1..) = change
        {
            if let Some(stage) = quest.stages.iter().find(|s| s.id == *index) {
                campaign.triggers.insert(stage.completion());
            }
            continue;
        }
        rewards.start(quest, &mut campaign, &catalog, true);
        if let Change::Stage(_, index) = change {
            if *index == 0 {
                rewards.finish(quest, &mut campaign, &catalog);
            } else if !quest.done(&campaign)
                && let Some(stage) = quest.stages.iter().find(|s| s.id == *index)
                && campaign.triggers.insert(stage.completion())
            {
                rewards.focus.notify("info/doneStage").name = Some(stage.name_key());
            }
        }
    }

    // Invent.take runs the pickup trigger before Quest.check. A batch of
    // identical drops shares its final count and a single collection notice.
    let items: Vec<_> = pickups
        .read()
        .filter(|pickup| pickup.owner == PlayerId::HOST)
        .map(|pickup| pickup.id)
        .collect();
    for quest in &data.quests {
        if !quest.active(&campaign) || quest.done(&campaign) {
            continue;
        }
        let mut collected = None;
        for stage in &quest.stages {
            let Some(mut count) = stage.refresh(&mut campaign, &catalog, &rewards.player.0) else {
                continue;
            };
            if let Some(item) = stage.item(&catalog) {
                if !items.contains(&item) {
                    continue;
                }
                // A pickup notice includes the current bag. Submission and
                // payment only count what reached the merchant.
                if stage.pay.is_some() {
                    if count == stage.count {
                        continue;
                    }
                    count = count
                        .saturating_add(rewards.player.0.quantity(item))
                        .min(stage.count);
                }
            } else if !counted.contains(&(quest.id.as_str(), stage.id)) {
                continue;
            }
            collected = Some((stage, count));
        }
        quest.reveal_results(&mut campaign);
        if quest.objectives_met(&campaign) {
            rewards.finish(quest, &mut campaign, &catalog);
        }
        if let Some((stage, count)) = collected {
            let line = rewards.focus.notify("info/collect");
            line.name = Some(stage.name_key());
            line.value = Some(count);
            line.total = Some(stage.count);
        }
    }
}
