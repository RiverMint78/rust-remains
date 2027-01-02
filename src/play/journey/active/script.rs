//! Cross-room scripts run on the host. Local actions keep their source
//! even if a conversation waits through a room handoff.
use super::*;
use crate::story::RoomScript;

pub(super) fn consumed(
    mut requests: ResMut<Messages<StoryRequest>>,
    mut levels: ResMut<Messages<LevelUp>>,
) {
    requests.clear();
    levels.clear();
}

pub(super) fn relay(from: &mut World, to: &mut World) {
    if from.resource::<Messages<StoryRequest>>().is_empty() {
        return;
    }
    let (at, region) = if let Some(scene) = from.get_resource::<RoomState>() {
        (scene.at, to.resource::<Room>().region.clone())
    } else {
        (
            from.resource::<Journey>().scene.at,
            from.resource::<Room>().region.clone(),
        )
    };
    let mut requests = from.resource_mut::<Messages<StoryRequest>>();
    to.write_message_batch(requests.drain().map(|request| {
        match request {
            StoryRequest::Script { .. } => StoryRequest::FromRoom(
                RoomScript {
                    region: region.clone(),
                    at,
                    request,
                }
                .into(),
            ),
            other => other,
        }
    }));
}

pub(super) fn pending(story: Res<StoryState>, journey: Res<Journey>) -> bool {
    !story.room_commands.is_empty() || !journey.campaign.read().party.switches.is_empty()
}

// Dialogue can outlive the room that requested it. Campaign progress takes
// effect immediately. Each room consumes only its own commands, once, when
// its normal gameplay systems next run, even after a camp has closed.
pub(super) fn dispatch(
    mut story: ResMut<StoryState>,
    mut journey: ResMut<Journey>,
    mut commands: MessageWriter<StoryCommand>,
) {
    for (source, command) in story.room_commands.drain(..) {
        match command {
            StoryCommand::Passed => journey.mark_passed(&source.region),
            StoryCommand::UpLand => journey.clear_exit(&source.region, source.at),
            _ => journey
                .campaign
                .write()
                .party
                .switches
                .push((source, command)),
        }
    }
    let journey = &mut *journey;
    let mut campaign = journey.campaign.write();
    for (_, command) in campaign.party.switches.extract_if(.., |(source, _)| {
        source.at == journey.scene.at && source.region == journey.land.region_id
    }) {
        commands.write(command);
    }
}
