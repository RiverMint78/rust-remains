//! Physical switches, remote door commands and timed return to rest.
use super::*;
use crate::room::SwitchLink;

#[derive(Component)]
pub(in crate::play) struct AutoClose(pub(in crate::play) f32, pub(in crate::play) PlayerId);

pub(in crate::play) fn auto_close(
    mut room: ResMut<Room>,
    time: Res<Time<Fixed>>,
    mut timers: Query<(Entity, &Prop, &mut AutoClose)>,
    actors: Query<(&Player, &Vitals)>,
    mut feedback: ObjectFeedback,
) {
    feedback.occupants.clear();
    for (entity, prop, mut clock) in &mut timers {
        clock.0 -= time.delta_secs();
        if clock.0 > 0. {
            continue;
        }
        feedback.commands.entity(entity).remove::<AutoClose>();
        let object = &room.objects[prop.0];
        if !object.opened || object.broken {
            continue;
        }
        if object.kind == Kind::Door {
            if feedback.occupants.is_empty() {
                feedback.occupants.extend(
                    actors
                        .iter()
                        .filter(|(_, stats)| stats.active())
                        .map(|(actor, _)| actor.rect(&room)),
                );
            }
            // Close physical doors before processing interactions this tick.
            feedback.door(&mut room, prop.0, false);
        } else {
            feedback
                .commands
                .write_message(Trigger::SetOpen(prop.0, false, clock.1));
        }
    }
}

// Interact.setAct forgets timed switches, but a physical door must
// still respect the same obstruction check as Interact.command.
pub(in crate::play) fn clear_transient_switches(room: &mut Room) {
    for index in 0..room.objects.len() {
        let o = &room.objects[index];
        if o.kind == Kind::Area {
            room.objects[index].opened = false;
        } else if o.auto_close > 0. && o.opened && !o.broken && !o.pushed_open {
            if o.kind == Kind::Door {
                if room.objects.iter().any(|body| {
                    body.spawns_entity()
                        && body.blocks_door(
                            o,
                            body.center.into(),
                            Some(&Rotation::radians(body.angle)),
                            body.hp > 0.,
                        )
                }) {
                    continue;
                }
                room.set_door(index, false);
            } else {
                room.objects[index].opened = false;
            }
        }
    }
}

impl ObjectFeedback<'_, '_> {
    pub(super) fn entity(&self, index: usize) -> Option<Entity> {
        source(&self.props, index).map(|(entity, _)| entity)
    }

    /// A group updates its other switches without recursively sending their
    /// actions back into the group. Repeat opens only renew the timer.
    fn button(&mut self, index: usize, button: &mut Object, open: bool, owner: PlayerId) -> bool {
        let changed = button.opened != open;
        if changed {
            button.toggle(button.center.into(), &mut self.spatial);
        }
        if open {
            button.clear_security();
            if button.auto_close > 0.
                && let Some(entity) = self.entity(index)
            {
                self.commands
                    .entity(entity)
                    .insert(AutoClose(button.auto_close, owner));
            }
        }
        changed
    }

    pub(super) fn door(&mut self, room: &mut Room, index: usize, open: bool) {
        let entity = self.entity(index);
        if !open
            && room.objects[index].opened
            && interaction::overlaps_door(room, index, self.occupants.iter().copied(), &self.props)
        {
            if let Some(entity) = entity {
                self.commands
                    .entity(entity)
                    .insert(AutoClose(150. / REFERENCE_HZ, PlayerId::HOST));
            }
            return;
        }
        interaction::set_door(
            room,
            index,
            open,
            entity,
            &mut self.commands,
            &mut self.spatial,
        );
    }
}

pub(super) fn activate(
    room: &mut Room,
    source: usize,
    open: bool,
    (owner, operator): (PlayerId, Option<&mut OperatorItem>),
    data: &PipData,
    feedback: &mut ObjectFeedback,
) {
    let button = &mut room.objects[source];
    if button.kind == Kind::Button && !feedback.button(source, button, open, owner) {
        return;
    }
    if button.all_action == "bind" {
        // Interact.allAct attaches the chain 20 pixels above the base
        // on both open and close. The physical switch has no group.
        let pin = Vec2::from(button.center) + Vec2::Y * (20. / TILE - button.size[1] * 0.5);
        if let Some(player) = operator {
            player.stats.bind_chain(data, &mut player.actor, pin);
        }
        return;
    }
    if button.all_action == "electro_check" {
        feedback
            .commands
            .write_message(Trigger::CircuitNotice(Some(owner)));
        return;
    }
    let action = crate::story::GroupAction::named(&button.all_action);
    let group = button.group.clone();
    let opened = button.opened;
    if let Some(link) = button.link.clone() {
        match *link {
            SwitchLink::Call(platforms) => {
                for platform in platforms {
                    if let Some(entity) = feedback.entity(platform) {
                        feedback
                            .commands
                            .write_message(platforms::Call::Once(entity));
                    }
                }
            }
            SwitchLink::Open(ids) if opened => {
                for index in ids {
                    feedback.door(room, index, true);
                }
            }
            SwitchLink::Open(_) | SwitchLink::Barrier(_) => {}
            SwitchLink::Toggle(ids) => {
                for index in ids {
                    let open = !room.objects[index].opened;
                    feedback.door(room, index, open);
                }
            }
        }
    }
    if !group.is_empty()
        && let Some(action) = action
    {
        self::group(room, &group, action, Some((source, owner)), feedback);
    }
}

/// UnitAlicorn releases only its own field, even if several fields or
/// activation groups share the room. Do not add an E action to an energy wall.
pub(super) fn release_barrier(room: &mut Room, caster: usize, feedback: &mut ObjectFeedback) {
    for n in 0..room.objects[caster].barriers().len() {
        let index = room.objects[caster].barriers()[n];
        let door = &room.objects[index];
        if door.broken || door.opened {
            continue;
        }
        if let Some(entity) = feedback.entity(index) {
            feedback.commands.write_message(RemoteUnlock(entity));
        }
        feedback.door(room, index, true);
    }
}

/// A switch has already changed state before it addresses its peers.
/// A scripted command has no originating member and may target all groups.
pub(super) fn group(
    room: &mut Room,
    id: &str,
    action: crate::story::GroupAction,
    source: Option<(usize, PlayerId)>,
    feedback: &mut ObjectFeedback,
) {
    use crate::story::GroupAction;
    for index in 0..room.objects.len() {
        let member = &mut room.objects[index];
        if source.is_some_and(|(i, _)| i == index)
            || member.broken
            || !id.is_empty() && member.group != id
        {
            continue;
        }
        match (action, member.kind) {
            (GroupAction::Activate, Kind::Creature) if !member.enabled && member.hp > 0. => {
                member.enabled = true;
                let position = Vec2::from(member.center);
                let unit =
                    feedback
                        .commands
                        .spawn((Prop(index), Position(position), Health(member.hp)));
                #[cfg(feature = "client")]
                {
                    let source = unit.id();
                    feedback
                        .commands
                        .write_message(crate::creature::view::StatusParticle {
                            source,
                            position,
                            name: "tele",
                        });
                }
                #[cfg(not(feature = "client"))]
                let _ = unit;
            }
            #[cfg(feature = "client")]
            (GroupAction::Red | GroupAction::Green, Kind::Door) => {
                if let Some(source) = feedback.entity(index) {
                    feedback
                        .commands
                        .write_message(crate::creature::view::StatusParticle {
                            source,
                            position: member.center.into(),
                            name: if action == GroupAction::Red {
                                "red"
                            } else {
                                "green"
                            },
                        });
                }
            }
            (
                GroupAction::Open | GroupAction::Close | GroupAction::Swap,
                Kind::Door | Kind::Button,
            ) => {
                let open =
                    action == GroupAction::Open || action == GroupAction::Swap && !member.opened;
                if member.kind == Kind::Door {
                    feedback.door(room, index, open);
                } else {
                    feedback.button(
                        index,
                        member,
                        open,
                        source.map_or(PlayerId::HOST, |(_, id)| id),
                    );
                }
            }
            (GroupAction::Platform(motion), Kind::Platform) => {
                if let Some(entity) = feedback.entity(index) {
                    feedback
                        .commands
                        .write_message(platforms::Call::Control(entity, motion));
                }
            }
            (GroupAction::ToggleArea, Kind::Area) => member.enabled = !member.enabled,
            // Clearing security must not perform the player's use action.
            (GroupAction::Unlock | GroupAction::Hack, Kind::Door) => {
                member.remote_unlock(feedback.entity(index), &mut feedback.commands);
                if action == GroupAction::Hack && member.unlock_activates {
                    feedback.door(room, index, true);
                }
            }
            (GroupAction::Unlock, Kind::Captive | Kind::Container | Kind::Terminal)
                if !member.opened =>
            {
                member.remote_unlock(feedback.entity(index), &mut feedback.commands);
            }
            _ => {}
        }
    }
}

pub(super) fn power_on(
    room: &mut Room,
    journey: &mut Journey,
    props: &Query<(Entity, &Prop)>,
    commands: &mut Commands,
    spatial: &mut MessageWriter<SpatialCue>,
) {
    // Location.allon is part of the timed blackout program. The
    // entrance sensor is enabled separately by the switch itself.
    journey.set_power(room, crate::room::GridPower::On);
    for index in 0..room.objects.len() {
        let obj = &mut room.objects[index];
        if obj.broken
            || !obj.interactive
            || !obj.condition.is_empty()
            || !matches!(
                obj.kind,
                Kind::Door | Kind::Container | Kind::Terminal | Kind::Button
            )
        {
            continue;
        }
        obj.enabled = true;
        if obj.kind == Kind::Door && obj.lock.kind == 4 && obj.opened {
            let entity = props.iter().find(|(_, p)| p.0 == index).map(|row| row.0);
            interaction::set_door(room, index, false, entity, commands, spatial);
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/play/events/switches.rs"]
pub(super) mod tests;
