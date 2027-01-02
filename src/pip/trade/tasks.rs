//! The menu projects quest state from the journey. The play systems perform
//! the actual hand-in, rewards and conversations, even while time is paused.
use super::*;
use TaskState::*;

impl TaskState {
    pub fn action(self) -> Option<&'static str> {
        match self {
            Available => Some("actTake"),
            Report => Some("actSurr"),
            Give => Some("actGive"),
            Active | Done => None,
        }
    }

    pub fn status(self) -> Option<&'static str> {
        match self {
            Available => None,
            Report => Some("surr"),
            Give => Some("progress"),
            Active => Some("perform"),
            Done => Some("done"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::pip) struct Task {
    pub index: usize,
    pub state: TaskState,
}

impl TradePage {
    pub(super) fn refresh_tasks(
        &mut self,
        c: &Content,
        bag: &Inventory,
        progress: &crate::progression::Progress,
    ) {
        self.tasks.clear();
        if !self.offers_tasks() {
            return;
        }
        let campaign = c.journey.campaign.read();
        for (index, q) in c.data.quests.iter().enumerate() {
            if let Some(state) =
                q.task_state(&self.vendor, &campaign, &c.data, progress, &c.catalog, bag)
            {
                self.tasks.push(Task { index, state });
            }
        }
        // Report and partial delivery share one priority in PipPageVend.
        self.tasks.sort_by_key(|task| match task.state {
            Available => 0,
            Report | Give => 1,
            Active => 2,
            Done => 3,
        });
    }
}
