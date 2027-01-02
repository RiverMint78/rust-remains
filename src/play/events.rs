//! Resolve object events only after the action that caused them succeeds.
use super::*;
use crate::{
    breakable::WallHit,
    pip_data::PipData,
    progression::{Ability, Progress},
    room::{Effect, Object},
};
use std::collections::VecDeque;

pub(super) mod heal;
mod horseshoes;
mod switches;
#[cfg(test)]
pub(super) use switches::tests::init_switch_world;
#[cfg(all(test, feature = "client"))]
pub(super) use switches::tests::switch_world;
pub(super) use switches::{AutoClose, auto_close, clear_transient_switches};

#[derive(Message)]
pub(crate) enum Trigger {
    Use(usize, PlayerId),
    ExitArea(usize, PlayerId),
    CircuitNotice(Option<PlayerId>),
    ReopenCheckpoint(usize, PlayerId),
    Teleport(usize, PlayerId),
    Detonate(usize, PlayerId),
    Destroy(usize, PlayerId),
    Take(String, PlayerId),
    LimitPicked(String),
    Group(String, crate::story::GroupAction),
    SetOpen(usize, bool, PlayerId),
    ReleaseBarrier(usize),
    PushDoor(usize),
    Apply(Effect),
}

impl Object {
    // Guests can use a portal in a scripted area without starting its story.
    fn triggers_area(&self, player: PlayerId) -> bool {
        player == PlayerId::HOST || self.kind != Kind::Area || self.script.is_empty()
    }

    fn script_request(&self, id: impl Into<String>) -> StoryRequest {
        StoryRequest::Script {
            id: id.into(),
            owner: self.code.clone(),
        }
    }

    fn drives_switch(&self) -> bool {
        match self.kind {
            Kind::Button => true,
            Kind::Area | Kind::Fixture | Kind::Terminal | Kind::Container => {
                self.device.is_some()
                    || self.link.is_some()
                    || (!self.group.is_empty() && !self.all_action.is_empty())
            }
            _ => false,
        }
    }

    // Scripts name a uid or use the owner's code for "this".
    pub(crate) fn is_script_target(&self, target: &str) -> bool {
        !target.is_empty() && (self.uid == target || self.code == target)
    }
}

impl Room {
    fn live_target(&self, id: &str, accepts: impl Fn(&Object) -> bool) -> Option<usize> {
        self.objects
            .iter()
            .position(|obj| obj.enabled && !obj.broken && obj.is_script_target(id) && accepts(obj))
    }
}

// A terminal forwards on/off to Interact. Its casing stays in the room.
// Areas and actors instead toggle presence in the simulation.
fn set_active(obj: &mut Object, on: bool) {
    if obj.kind == Kind::Terminal {
        obj.interactive = on;
    } else {
        obj.enabled = on;
    }
}

// Prefer the active room. Only its object indices refer to live entities.
fn target_mut<'a>(
    room: &'a mut Room,
    journey: &'a mut Journey,
    id: &str,
) -> Option<(Option<usize>, &'a mut Object)> {
    let local = room
        .objects
        .iter_mut()
        .enumerate()
        .map(|(index, obj)| (Some(index), obj));
    let away = journey
        .land
        .region
        .rooms
        .values_mut()
        .flat_map(|r| &mut r.objects)
        .map(|obj| (None, obj));
    local.chain(away).find(|(_, obj)| obj.is_script_target(id))
}

#[derive(Message)]
pub(super) struct AreaContact {
    index: usize,
    occupied: bool,
    owner: PlayerId,
    arrivals: Vec<(Entity, Vec2)>,
}

/// Only actors gated by a story flag or ability need this query. A perk
/// purchased inside the base takes effect before the next interaction.
#[derive(Component)]
pub(super) struct Conditional;

pub(super) fn availability(
    actors: Query<&Prop, (With<Conditional>, Without<crate::story::Intangible>)>,
    journey: Res<Journey>,
    story: Res<StoryState>,
    players: Query<&Vitals, With<Player>>,
    mut room: ResMut<Room>,
) {
    for prop in &actors {
        let obj = &room.objects[prop.0];
        let enabled = if obj.condition.is_empty() {
            let Some(present) = crate::story::actor_present(&obj.id, &journey) else {
                continue;
            };
            // NPCs can set their next-visit flag before turning and flying
            // away. Let the speaker's own script finish that departure.
            present || obj.enabled && story.running_for(&obj.code)
        } else {
            journey.campaign.read().triggers.contains(&obj.condition)
                || players
                    .iter()
                    .any(|stats| stats.bonuses.value(&obj.condition, 0.) > 0.)
        };
        if obj.enabled != enabled {
            room.objects[prop.0].enabled = enabled;
        }
    }
}

pub(super) fn scan_areas(
    room: Res<Room>,
    players: Query<(Entity, &PlayerId, &Player, Option<&Vitals>)>,
    units: Query<(Entity, &Prop, &Position, &Health), Without<crate::creature::Emergence>>,
    mut contacts: MessageWriter<AreaContact>,
    mut inside: Local<[Vec<(usize, PlayerId)>; 2]>,
) {
    let [previous, current] = &mut *inside;
    current.clear();
    let bodies = players
        .iter()
        .filter(|(.., stats)| stats.is_none_or(Vitals::active))
        .map(|(entity, &id, player, _)| (entity, id, player.bounds(&room)))
        .collect::<smallvec::SmallVec<[_; 2]>>();
    for (index, obj) in room.objects.iter().enumerate() {
        if !obj.enabled
            || !matches!(obj.kind, Kind::Area | Kind::Checkpoint | Kind::Bonus)
            || obj.kind == Kind::Bonus && obj.opened
        {
            continue;
        }
        let overlaps = |at: Vec2, body: Vec2| {
            (at - Vec2::from(obj.center))
                .abs()
                .cmplt((body + Vec2::from(obj.size)) * 0.5)
                .all()
        };
        let portal = obj.area.as_ref().and_then(|a| a.portal).map(Vec2::from);
        let track = portal.is_some() || obj.area.as_ref().is_some_and(|a| !a.on_exit.is_empty());
        let mut arrivals = Vec::new();
        let occupant = if let Some(group) = obj.area.as_ref().and_then(|a| a.unit_group) {
            // Area.step latches one rising edge for the entire zone, even
            // when several matching units enter together. Use authored order.
            let first = units
                .iter()
                .filter(|(_, prop, at, hp)| {
                    let unit = &room.objects[prop.0];
                    unit.enabled
                        && hp.alive()
                        && unit.actor.as_ref().and_then(|a| a.area_group) == Some(group)
                        && overlaps(at.0, unit.size.into())
                })
                .min_by_key(|(_, prop, ..)| prop.0)
                .map(|(entity, ..)| entity);
            if let (Some(feet), Some(entity)) = (portal, first)
                && !obj.opened
            {
                arrivals.push((entity, feet));
            }
            first.map(|_| PlayerId::HOST)
        } else {
            bodies
                .iter()
                .filter(|(_, id, (at, size))| {
                    (obj.triggers_area(*id) || portal.is_some()) && overlaps(*at, *size)
                })
                .map(|&(entity, id, _)| {
                    // Scripts fire once for the zone, portals once per entrant.
                    if track {
                        current.push((index, id));
                    }
                    if let Some(feet) = portal
                        && (!obj.opened || !previous.contains(&(index, id)))
                    {
                        arrivals.push((entity, feet));
                    }
                    id
                })
                .min()
        };
        if occupant.is_some() || obj.kind == Kind::Area && obj.opened {
            // The exit belongs to the last occupant, not necessarily the first entrant.
            let owner = occupant
                .or_else(|| {
                    previous
                        .iter()
                        .filter(|(area, _)| *area == index)
                        .map(|&(_, id)| id)
                        .min()
                })
                .unwrap_or(PlayerId::HOST);
            contacts.write(AreaContact {
                index,
                occupied: occupant.is_some(),
                owner,
                arrivals,
            });
        }
    }
    std::mem::swap(previous, current);
}

pub(super) fn areas(
    mut contacts: MessageReader<AreaContact>,
    state: Res<StoryState>,
    mut room: ResMut<Room>,
    mut journey: ResMut<Journey>,
    mut players: Query<(&mut Player, &mut Position, &mut Inventory, PlayerPortal)>,
    mut units: Query<
        (
            &Prop,
            &Health,
            &mut Position,
            Option<&mut crate::creature::Brain>,
        ),
        Without<Player>,
    >,
    mut triggers: MessageWriter<Trigger>,
    mut story: MessageWriter<StoryRequest>,
) {
    // During departure an actor can still settle onto a platform. Entering
    // a dialogue zone then would take control of the outgoing fade.
    if journey.land.travel.is_some() {
        contacts.clear();
        return;
    }
    for contact in contacts.read() {
        let index = contact.index;
        let obj = &room.objects[index];
        let active = contact.occupied && obj.triggers_area(contact.owner);
        if contact.occupied {
            if active && !obj.message.is_empty() {
                story.write(StoryRequest::Message {
                    id: obj.message.clone(),
                    down: obj.down,
                });
            }
            for &(entity, feet) in &contact.arrivals {
                if let Ok((mut actor, mut position, mut bag, mut portal)) = players.get_mut(entity)
                {
                    if room.clear_for(feet, actor.size(&room)) {
                        portal.land(&room, feet, &mut actor, &mut position, &mut bag);
                    }
                } else if let Ok((prop, health, mut pos, brain)) = units.get_mut(entity) {
                    let size = Vec2::from(room.objects[prop.0].size);
                    if health.alive() && room.clear_for(feet, size) {
                        let destination = feet + Vec2::Y * size.y * 0.5;
                        if let Some(mut brain) = brain {
                            brain.move_with_weapon(pos.0, destination);
                        }
                        pos.0 = destination;
                    }
                }
            }
            if active
                && !obj.opened
                && (!obj.triggered || journey.campaign.write().triggers.insert(obj.uid.clone()))
            {
                if !obj.script.is_empty() && !state.owner_busy(&obj.code) {
                    story.write(obj.script_request(&obj.script));
                }
                triggers.write(Trigger::Use(index, contact.owner));
            }
        } else if obj.opened && obj.area.as_ref().is_some_and(|a| !a.on_exit.is_empty()) {
            triggers.write(Trigger::ExitArea(index, contact.owner));
        }
        if obj.kind == Kind::Area {
            room.objects[index].opened = active;
        }
    }
}

// A timed switch or projectile can outlive its operator in this room.
#[derive(QueryData)]
#[query_data(mutable)]
pub(super) struct Operator {
    pub entity: Entity,
    pub id: &'static PlayerId,
    pub actor: &'static mut Player,
    pub stats: &'static mut Vitals,
    pub inventory: &'static mut Inventory,
    pub focus: &'static mut Focus,
}

impl Operator {
    pub(super) fn find<'a, 's>(
        players: &'a mut Query<'_, 's, Self>,
        owner: PlayerId,
    ) -> Option<OperatorItem<'a, 's>> {
        players.iter_mut().find(|player| *player.id == owner)
    }
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Checkpoint<'w> {
    party: Option<Res<'w, super::PartyRules>>,
    #[cfg(feature = "client")]
    panels: Option<ResMut<'w, Messages<crate::pip::OpenPanel>>>,
    #[cfg(feature = "client")]
    atlas: Option<Res<'w, super::save::Atlas>>,
    #[cfg(feature = "client")]
    trade: Option<ResMut<'w, Messages<crate::pip::OpenTrade>>>,
    story: Option<Res<'w, crate::story::Content>>,
    catalog: Res<'w, Catalog>,
    data: Res<'w, PipData>,
    numbers: MessageWriter<'w, CombatNumber>,
    quests: MessageWriter<'w, quests::Change>,
    experience: MessageWriter<'w, Experience>,
    time: Res<'w, Time<Fixed>>,
}

impl Checkpoint<'_> {
    // The same departure checks apply to a door and to a script that
    // credits a quest stage immediately before travelling.
    fn can_travel(
        &self,
        journey: &Journey,
        id: &str,
        player: &mut OperatorItem,
        story: &mut MessageWriter<StoryRequest>,
    ) -> bool {
        // The standalone factory experiment has no campaign atlas.
        let available = self.party.is_none();
        #[cfg(feature = "client")]
        let available = self.atlas.as_ref().map_or(available, |a| a.includes(id));
        if !available {
            player.focus.notify("info/noPoss");
            return false;
        }
        if let Some(key) =
            player
                .stats
                .departure_error(id, journey.campaign.read().base.as_deref(), || {
                    player.inventory.mass(&self.catalog, &self.data)
                })
        {
            story.write(StoryRequest::Message {
                id: key.into(),
                down: false,
            });
            return false;
        }
        true
    }

    fn activate(
        &mut self,
        room: &mut Room,
        index: usize,
        journey: &mut Journey,
        mut operator: Option<&mut OperatorItem>,
    ) {
        let obj = &room.objects[index];
        if obj.main || obj.opened || obj.lock.level > 0 || obj.active_trap().is_some() {
            return;
        }
        if let Some(player) = operator.as_mut() {
            let restored = player.stats.recover_magic(50.);
            if restored >= 0.5 {
                self.numbers.write(CombatNumber {
                    kind: NumberKind::MagicHealth,
                    center: player.actor.center(room),
                    amount: restored,
                    time: self.time.elapsed_secs_f64(),
                });
            }
        }
        // CheckPoint.activate grants XP independently of magic recovery.
        if obj.xp > 0 {
            self.experience.write(Experience {
                amount: obj.xp,
                center: None,
            });
        }
        let obj = &mut room.objects[index];
        obj.opened = true;
        obj.interactive = false;
        // After activation, save the state of the return vial in place
        // of the disarmed trap. The same point cannot be armed again.
        obj.trap = None;
        Self::remember(obj, journey, operator.map(|p| &mut *p.focus));
    }

    fn remember(obj: &Object, journey: &mut Journey, focus: Option<&mut Focus>) {
        journey.land.checkpoint = Some((journey.scene.at, obj.checkpoint_feet()));
        if let Some(focus) = focus {
            focus.notify("info/checkPoint");
        }
    }
}

pub(super) fn pending(triggers: Res<Messages<Trigger>>) -> bool {
    !triggers.is_empty()
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct ObjectFeedback<'w, 's> {
    commands: Commands<'w, 's>,
    occupants: Local<'s, Vec<Rect>>,
    props: interaction::Props<'w, 's>,
    walls: MessageWriter<'w, WallHit>,
    rolls: ResMut<'w, LootRolls>,
    spatial: MessageWriter<'w, SpatialCue>,
}

fn source(props: &interaction::Props, index: usize) -> Option<(Entity, Vec2)> {
    props
        .iter()
        .find(|(_, body, _)| body.prop.0 == index)
        .map(|(entity, body, _)| (entity, body.position.0))
}

// A scripted terrain change uses the same wall damage queue as contact with
// a tile. This keeps collision, sight, debris and the saved tile state in sync.
pub(super) fn detonate(
    room: &mut Room,
    index: usize,
    owner: PlayerId,
    pending: &mut VecDeque<Trigger>,
) -> Option<burst::Burst> {
    let obj = &mut room.objects[index];
    if obj.broken || !obj.enabled {
        return None;
    }
    let effect = obj.terrain.as_ref()?;
    obj.broken = true;
    obj.enabled = false;
    obj.interactive = false;
    obj.sign = false;
    let center = Vec2::from(obj.center);
    let radius = effect.radius;
    let damage = effect.damage;
    // UnitDamager uses separate damage values for actors and scenery.
    let blast = traps::explosion(center, radius, 250., damage, Periodic::Rival);
    let inside = |point: Vec2| point.distance_squared(center) < radius * radius;
    // Adjoining effects can reach each other. Mark each one broken before
    // visiting its neighbors so its sound and on_die actions only run once.
    for (index, other) in room.objects.iter().enumerate() {
        if other.terrain.is_some() && other.enabled && !other.broken && inside(other.center.into())
        {
            pending.push_back(Trigger::Detonate(index, owner));
        }
    }
    pending.push_front(Trigger::Destroy(index, owner));
    Some(blast)
}

pub(super) fn damage_area(
    room: &Room,
    index: usize,
    damage: f32,
    walls: &mut MessageWriter<WallHit>,
) -> Option<Vec2> {
    let target = &room.objects[index];
    // Area.damTiles hits the complete authored rectangle,
    // independently of the radius of an explosion.
    let center = Vec2::from(target.center);
    let half = Vec2::from(target.size) * 0.5;
    let min = (center - half).as_ivec2();
    let max = (center + half).as_ivec2();
    demolition(room, min, max, damage, |hit| {
        walls.write(hit);
    })
}

// One sound source for the entire breach. Doors have their own break cue.
fn demolition(
    room: &Room,
    min: IVec2,
    max: IVec2,
    damage: f32,
    mut send: impl FnMut(WallHit),
) -> Option<Vec2> {
    let mut sum = Vec2::ZERO;
    let mut count = 0;
    for y in min.y..max.y {
        for x in min.x..max.x {
            let tile = room.tile(x, y);
            if tile.hp <= 0. {
                continue;
            }
            let hit = WallHit {
                impulse: bevy::prelude::Vec2::ZERO,
                decal: 9,
                audible: true,
                cell: ivec2(x, y),
                point: None,
                damage,
            };
            if tile.door_index().is_none()
                && hit.effective_damage(&tile).is_some_and(|d| d >= tile.hp)
            {
                sum += hit.cell.as_vec2() + Vec2::splat(0.5);
                count += 1;
            }
            send(hit);
        }
    }
    (count > 0).then(|| sum / count as f32)
}

// Land.itemScripts is a once-per-land event. Owning another copy does
// not mean the event has run. Both pickups and trial settlement use it.
pub(super) fn take_effects<'a>(
    land: &'a crate::room::Region,
    region: &str,
    id: &str,
    flags: &mut std::collections::BTreeSet<String>,
) -> Option<&'a Vec<Effect>> {
    let effects = land.on_take.get(id)?;
    flags
        .insert(format!("take/{region}/{id}"))
        .then_some(effects)
}

// The trigger queue has one consumer at each schedule boundary. Drain
// it so a late contact cannot replay earlier interactions or pickups.
pub(super) fn resolve(
    mut triggers: ResMut<Messages<Trigger>>,
    mut room: ResMut<Room>,
    mut journey: ResMut<Journey>,
    mut feedback: ObjectFeedback,
    (mut story, mut state, mut commands): (
        MessageWriter<StoryRequest>,
        ResMut<StoryState>,
        MessageWriter<StoryCommand>,
    ),
    mut players: Query<Operator>,
    mut checkpoint: Checkpoint,
    mut pending: Local<VecDeque<Trigger>>,
) {
    feedback.occupants.clear();
    feedback.occupants.extend(
        players
            .iter()
            .filter(|p| p.stats.active())
            .map(|p| p.actor.rect(&room)),
    );
    pending.extend(triggers.drain());
    while let Some(event) = pending.pop_front() {
        // Follow-up effects retain the initiating player even after they
        // leave. Only a campaign script starts with the host by default.
        let (owner, mut operator, effects, objective) = match event {
            Trigger::Use(index, owner) | Trigger::Teleport(index, owner) => {
                let mut operator = Operator::find(&mut players, owner);
                let obj = &mut room.objects[index];
                let teleport = matches!(event, Trigger::Teleport(..));
                // A one-shot conversation may grant a reward before travelling.
                // Validate the departure before queuing any step of the script.
                let mut queue = |obj: &Object, id: &str, player: Option<&mut OperatorItem>| {
                    if let Some(dest) = checkpoint.story.as_ref().and_then(|s| s.destination(id))
                        && let Some(player) = player
                        && !checkpoint.can_travel(&journey, dest, player, &mut story)
                    {
                        return false;
                    }
                    story.write(obj.script_request(id));
                    true
                };
                let guest_service = obj.kind == Kind::Npc && owner != PlayerId::HOST;
                if obj.kind == Kind::Npc && !guest_service && state.owner_busy(&obj.code) {
                    continue;
                }
                if !teleport
                    && !guest_service
                    && !matches!(obj.kind, Kind::Area | Kind::Checkpoint)
                    && !obj.script_on_touch
                    && !obj.script.is_empty()
                    && !queue(obj, &obj.script, operator.as_mut())
                {
                    continue;
                }
                // Player exits share the same combat, dialogue and inventory gates.
                // Scripted transfers below may happen during a conversation.
                if teleport || obj.kind == Kind::NextStage {
                    let Some(player) = operator.as_mut() else {
                        continue;
                    };
                    if journey.boss_fight() {
                        player.focus.notify("info/noOutLoc");
                        continue;
                    }
                    if owner == PlayerId::HOST && !state.can_travel() {
                        continue;
                    }
                    let (id, via) = if teleport {
                        let Some(id) = obj.checkpoint_destination(&journey) else {
                            continue;
                        };
                        (id, LandEntry::Checkpoint)
                    } else {
                        if owner != PlayerId::HOST {
                            player.focus.notify("info/coopFloor");
                            continue;
                        }
                        if !journey
                            .campaign
                            .read()
                            .runs
                            .get(&room.region)
                            .is_some_and(|r| r.cleared)
                        {
                            player.focus.notify("info/noPoss");
                            continue;
                        }
                        (room.region.clone(), LandEntry::NextFloor)
                    };
                    if checkpoint.can_travel(&journey, &id, player, &mut story) {
                        journey.depart(owner, id, via, &mut state);
                    }
                    continue;
                }
                match obj.kind {
                    Kind::Bonus => {
                        let Some(player) = operator.as_mut() else {
                            continue;
                        };
                        if let Some(reward) = horseshoes::take(&mut room, index, &journey) {
                            checkpoint.experience.write(Experience {
                                amount: reward.xp,
                                center: Some(reward.center),
                            });
                            let sound = if reward.last { "bonus2" } else { "bonus1" };
                            sound_at(&mut feedback.spatial, reward.center, sound, 1.);
                            if reward.stealth > 0 {
                                checkpoint.experience.write(Experience {
                                    amount: reward.stealth,
                                    center: Some(player.actor.feet + Vec2::Y * 2.5),
                                });
                                player.focus.notify("info/sneakBonus");
                            }
                        }
                        continue;
                    }
                    Kind::Checkpoint => {
                        checkpoint.activate(&mut room, index, &mut journey, operator.as_mut())
                    }
                    Kind::Npc => {
                        let Some(player) = operator.as_mut() else {
                            continue;
                        };
                        if journey.room_locked() && obj.all_action == "travel" {
                            player.focus.notify("info/noOutLoc");
                            continue;
                        }
                        // A completed hold belongs to the original actor,
                        // even if the pointer now rests on someone else.
                        let speaker = source(&feedback.props, index);
                        if let Some(content) = &checkpoint.story
                            && let Some((entity, position)) = speaker
                        {
                            content.greet(
                                &obj.id,
                                player.actor.feet.x - position.x,
                                entity,
                                &mut feedback.commands,
                            );
                        }
                        // Guests can use the same merchants but never choose dialogue
                        // from their own inventory or accept story rewards.
                        let repair = obj.all_action == "adoc" && !journey.autodoc_repaired();
                        let conversation = checkpoint.story.as_ref().and_then(|content| {
                            content.conversation(
                                &obj.id,
                                &journey,
                                &player.stats.progress,
                                &player.inventory,
                                &checkpoint.catalog,
                            )
                        });
                        if !guest_service {
                            // NPC.patient opens the eyes after recovery, not during treatment.
                            if obj.all_action == "patient" && journey.patient_recovered() {
                                obj.opened = true;
                            }
                            if let Some(id) = conversation {
                                queue(obj, id, Some(player));
                                continue;
                            }
                            if repair {
                                let Some(parts) = checkpoint.data.clinic_parts.get(&obj.id) else {
                                    continue;
                                };
                                let (id, missing) = journey.autodoc_script(
                                    &obj.id,
                                    &player.stats.progress,
                                    parts,
                                    &player.inventory,
                                    &checkpoint.catalog,
                                );
                                for (item, count) in missing {
                                    let line = player.focus.notify("info/required");
                                    line.item = Some(item);
                                    line.value = Some(count);
                                }
                                story.write(obj.script_request(id));
                                continue;
                            }
                        } else if repair {
                            player.focus.notify("info/coopStory");
                            continue;
                        }
                        #[cfg(feature = "client")]
                        if obj.all_action == "travel"
                            && let Some(panels) = &mut checkpoint.panels
                        {
                            panels.write(crate::pip::OpenPanel(owner, crate::pip::Panel::Map));
                            continue;
                        }
                        #[cfg(feature = "client")]
                        if let Some(shop) = obj.shop()
                            && let Some(trade) = &mut checkpoint.trade
                            && let Some((entity, ..)) = speaker
                        {
                            trade.write(crate::pip::OpenTrade(entity, shop, owner));
                            continue;
                        }
                        if guest_service {
                            if !obj.script.is_empty() || conversation.is_some() {
                                player.focus.notify("info/coopStory");
                            }
                            continue;
                        }
                        // NPC.activate falls back to a "dial" remark. When a
                        // speaker has no such line, the conversation ends quietly.
                    }
                    _ if obj.drives_switch() => {
                        // A volley may hit an impact-only latch more than once.
                        if obj.kind == Kind::Button
                            && obj.impact.is_some()
                            && !obj.interactive
                            && obj.opened
                        {
                            continue;
                        }
                        let open = !obj.opened;
                        switches::activate(
                            &mut room,
                            index,
                            open,
                            (owner, operator.as_mut()),
                            &checkpoint.data,
                            &mut feedback,
                        );
                    }
                    _ => {}
                }
                (
                    owner,
                    operator,
                    room.objects[index].actions.clone(),
                    Some(index),
                )
            }
            Trigger::PushDoor(index) => {
                if let Some(entity) = feedback.entity(index) {
                    interaction::push_door(
                        &mut room,
                        index,
                        entity,
                        &mut feedback.commands,
                        &mut feedback.spatial,
                    );
                }
                continue;
            }
            Trigger::ReleaseBarrier(index) => {
                switches::release_barrier(&mut room, index, &mut feedback);
                continue;
            }
            Trigger::SetOpen(index, open, owner) => {
                let obj = &mut room.objects[index];
                if obj.broken {
                    continue;
                }
                // Interact.command sets a definite state, without looking
                // for a key or replaying the player's interaction script.
                match obj.kind {
                    Kind::Door => feedback.door(&mut room, index, open),
                    Kind::Button => {
                        switches::activate(
                            &mut room,
                            index,
                            open,
                            (owner, Operator::find(&mut players, owner).as_mut()),
                            &checkpoint.data,
                            &mut feedback,
                        );
                    }
                    _ => {}
                }
                continue;
            }
            Trigger::Group(group, action) => {
                switches::group(&mut room, &group, action, None, &mut feedback);
                continue;
            }
            Trigger::Apply(effect) => (
                PlayerId::HOST,
                Operator::find(&mut players, PlayerId::HOST),
                vec![effect],
                None,
            ),
            Trigger::CircuitNotice(recipient) => {
                let key = if room.electro_damage() > 0. {
                    "info/electroOn"
                } else {
                    "info/electroOff"
                };
                for mut player in &mut players {
                    if recipient.is_none_or(|id| id == *player.id) {
                        player.focus.notify(key);
                    }
                }
                continue;
            }
            Trigger::ExitArea(index, owner) => {
                let area = room.objects[index]
                    .area
                    .as_ref()
                    .expect("exit trigger from a scripted area");
                (
                    owner,
                    Operator::find(&mut players, owner),
                    area.on_exit.clone(),
                    None,
                )
            }
            Trigger::ReopenCheckpoint(index, owner) => {
                let point = &room.objects[index];
                if point.kind == Kind::Checkpoint
                    && point.enabled
                    && point.lock.level == 0
                    && point.active_trap().is_none()
                    && point.checkpoint_is_old(&journey)
                {
                    let mut operator = Operator::find(&mut players, owner);
                    Checkpoint::remember(
                        point,
                        &mut journey,
                        operator.as_mut().map(|p| &mut *p.focus),
                    );
                }
                continue;
            }
            Trigger::Detonate(index, owner) => {
                if let Some(blast) = detonate(&mut room, index, owner, &mut pending) {
                    feedback.commands.write_message(blast);
                }
                continue;
            }
            Trigger::Destroy(index, owner) => {
                // A lethal blow can precede the caster's next control tick.
                switches::release_barrier(&mut room, index, &mut feedback);
                // Unit.die creates the next generation before checking the
                // trial. A later creature tick would let the exit open early.
                crate::creature::nest::divide(
                    &mut room,
                    &journey,
                    &mut feedback.commands,
                    index,
                    || source(&feedback.props, index).map(|(_, position)| position),
                );
                let obj = &room.objects[index];
                let mut operator = Operator::find(&mut players, owner);
                if obj.actor.as_ref().is_some_and(|actor| actor.hero > 0)
                    && let Some(player) = operator.as_mut()
                {
                    player.focus.notify("info/killHero").name = Some(format!("unit/{}", obj.label));
                }
                // A room may link the same defeat to a local door group
                // and a named campaign script. The story queue preserves
                // both in order even while another speaker has control.
                if obj.kind == Kind::Creature && !obj.script.is_empty() {
                    story.write(obj.script_request(&obj.script));
                }
                if let Some(actor) = &obj.actor
                    && !actor.dialogue.is_empty()
                    && actor.dialogue != obj.script
                {
                    story.write(obj.script_request(&actor.dialogue));
                }
                (owner, operator, obj.on_die.clone(), Some(index))
            }
            Trigger::LimitPicked(name) => {
                journey::record_limited_pickup(&mut journey.campaign.write().triggers, &name);
                continue;
            }
            Trigger::Take(id, owner) => {
                let journey = &mut *journey;
                let Some(effects) = take_effects(
                    &journey.land.region,
                    &room.region,
                    &id,
                    &mut journey.campaign.write().triggers,
                ) else {
                    continue;
                };
                (
                    owner,
                    Operator::find(&mut players, owner),
                    effects.clone(),
                    None,
                )
            }
        };
        // Check the new switch or death state before secondary scripts run.
        if let Some(index) = objective {
            trials::check(
                &mut room,
                &mut journey,
                index,
                operator.as_mut().map(|p| &mut *p.focus),
                &feedback.props,
                &mut feedback.spatial,
                &mut feedback.commands,
            );
        }
        // An exit's completion flag belongs to its own transfer. An unrelated
        // or refused request in this tick must not mark this land as passed.
        let mut transfer = None;
        let mut passed = false;
        for effect in effects {
            match effect {
                Effect::Platform(id, control) => {
                    if let Some(i) = room
                        .objects
                        .iter()
                        .position(|o| o.path.is_some() && o.is_script_target(&id))
                        && let Some(entity) = feedback.entity(i)
                    {
                        feedback
                            .commands
                            .write_message(platforms::Call::Control(entity, control));
                    }
                }
                Effect::ReturnGroup(id) => {
                    for (i, obj) in room.objects.iter().enumerate() {
                        if obj.group == id
                            && obj.path.is_some()
                            && let Some(entity) = feedback.entity(i)
                        {
                            feedback.commands.write_message(platforms::Call::Control(
                                entity,
                                crate::room::Motion::Return,
                            ));
                        }
                    }
                }
                Effect::Open(id) => {
                    if let Some(i) = room.objects.iter().position(|o| o.is_script_target(&id)) {
                        pending.push_back(Trigger::SetOpen(i, true, owner));
                    }
                }
                Effect::Check(id) => {
                    if let Some(i) = room.objects.iter().position(|o| {
                        o.is_script_target(&id) && o.kind == Kind::Checkpoint && o.enabled
                    }) {
                        if room.objects[i].opened {
                            pending.push_back(Trigger::ReopenCheckpoint(i, owner));
                        } else {
                            checkpoint.activate(&mut room, i, &mut journey, operator.as_mut());
                        }
                    }
                }
                Effect::Fraction(id, faction) => {
                    // Unit.command("fraction") changes allegiance, without
                    // forcing a sighting. The sentries resume their own
                    // species' faction when the escort is withdrawn.
                    if let Some(obj) = room.objects.iter_mut().find(|obj| {
                        obj.kind == Kind::Creature && obj.enabled && obj.is_script_target(&id)
                    }) && let Some(actor) = &mut obj.actor
                    {
                        actor.player_guard = faction == 100;
                    }
                }
                Effect::DisableTurret(id) => {
                    // UnitTurret.command("hack") calls hack(0). Only a player
                    // using a control console can take ownership and earn XP.
                    if let Some(i) = room.live_target(&id, Object::is_turret) {
                        room.objects[i].power_down_turret();
                    }
                }
                Effect::Break(id) => {
                    // Keep breakage in the same system as ordinary impacts so
                    // glass, collision, sound and persistent state agree.
                    let Some(i) = room.live_target(&id, |_| true) else {
                        continue;
                    };
                    let obj = &room.objects[i];
                    // Doors own tiles, not a Health component. One broken
                    // cell removes their entire span in the wall pass.
                    if obj.kind == Kind::Door {
                        if let Some(cell) = room.tiles.iter().position(|tile| {
                            tile.door_index() == Some(i) && tile.solid && tile.hp > 0.
                        }) {
                            feedback.walls.write(WallHit {
                                cell: ivec2(cell as i32 % room.columns, cell as i32 / room.columns),
                                damage: obj.hp.max(obj.threshold).ceil(),
                                impulse: Vec2::ZERO,
                                point: None,
                                decal: 0,
                                audible: false,
                            });
                        }
                    } else if let Some(entity) = feedback.entity(i) {
                        let mut effects = strike::HitEffects::plain();
                        effects.owner = owner;
                        feedback.commands.write_message(strike::Blow {
                            target: strike::Impact::Container(entity, obj.center.into()),
                            force: obj.hp + obj.threshold,
                            damage: 0.,
                            impulse: Vec2::ZERO,
                            kind: 2,
                            audible: false,
                            effects,
                        });
                    }
                }
                Effect::Unlock(id) => {
                    commands.write(StoryCommand::Unlock(id));
                }
                Effect::Damage(id, damage) => {
                    let Some(index) = room.live_target(&id, |_| true) else {
                        continue;
                    };
                    let target = &room.objects[index];
                    if target.terrain.is_some() {
                        pending.push_back(Trigger::Detonate(index, owner));
                    } else if target.kind == Kind::Area && damage > 0. {
                        if let Some(origin) = damage_area(&room, index, damage, &mut feedback.walls)
                        {
                            let (sample, reach) = TrapVisual::burst(0, room.wet(origin)).feedback();
                            sound_at(&mut feedback.spatial, origin, sample, 1.);
                            feedback
                                .commands
                                .write_message(crate::creature::Alarm::at(origin, reach));
                        }
                    } else if target.device.is_some() {
                        devices::trigger_payload(&mut room.objects[index]);
                    }
                }
                Effect::Enable(id, on) => {
                    if let Some((_, o)) = target_mut(&mut room, &mut journey, &id) {
                        set_active(o, on);
                    }
                }
                Effect::Shoot(id) => {
                    if let Some(index) = room.live_target(&id, Object::is_turret)
                        && let Some(entity) = feedback.entity(index)
                    {
                        feedback
                            .commands
                            .entity(entity)
                            .insert(crate::creature::ScriptedShot);
                    }
                }
                Effect::ToggleArea(id) => {
                    if let Some((_, o)) = target_mut(&mut room, &mut journey, &id)
                        && o.kind == Kind::Area
                    {
                        o.enabled = !o.enabled;
                    }
                }
                Effect::Sign(id, on) => {
                    // A tutorial area can fire every time it is entered.
                    // Repeating the same request must not re-arm a consumed
                    // hint. An explicit off/on cycle starts a new request.
                    let key = format!("hint/{}/{id}", room.region);
                    if !on {
                        journey.campaign.write().triggers.remove(&key);
                    } else if journey.campaign.read().triggers.contains(&key) {
                        continue;
                    }
                    if let Some((_, o)) = target_mut(&mut room, &mut journey, &id) {
                        o.sign = on && !o.broken && !o.opened;
                        if o.sign {
                            journey.campaign.write().triggers.insert(key);
                        }
                    }
                }
                Effect::Message { id, down } => {
                    story.write(StoryRequest::Message { id, down });
                }
                Effect::Dialog(id) => {
                    story.write(StoryRequest::Dialog(id));
                }
                Effect::Quest(id) => {
                    checkpoint.quests.write(quests::Change::Start(id));
                }
                Effect::Stage(id, stage) => {
                    checkpoint.quests.write(quests::Change::Stage(id, stage));
                }
                Effect::BeginWave => trials::waves::begin(&mut room),
                Effect::ActivateCells => {
                    traps::activate_cells(
                        &mut room,
                        &journey,
                        &mut feedback.commands,
                        &mut feedback.rolls.rng(),
                    );
                }
                Effect::ActivateTrial => {
                    if room.trial.as_ref().is_some_and(|trial| !trial.closed) {
                        trials::activate(&mut room);
                    }
                }
                Effect::Count(id) => {
                    checkpoint.quests.write(quests::Change::Count(id));
                }
                Effect::Script(id) => {
                    story.write(StoryRequest::Script {
                        id,
                        owner: String::new(),
                    });
                }
                Effect::Raise(id) => {
                    if let Some(index) = room.objects.iter().position(|o| o.is_script_target(&id))
                        && let Some(entity) = feedback.entity(index)
                    {
                        let target = operator.as_ref().map_or_else(
                            || Vec2::from(room.objects[index].center),
                            |p| p.actor.feet,
                        );
                        feedback
                            .commands
                            .entity(entity)
                            .entry::<crate::creature::Brain>()
                            .and_modify(move |mut brain| brain.raise(target));
                    }
                }
                Effect::Alarm => journey.signal(&room, &mut feedback.walls),
                Effect::GoToLand(id, at) => {
                    if let Some(player) = operator.as_mut()
                        && checkpoint.can_travel(&journey, &id, player, &mut story)
                    {
                        transfer = Some((id, at));
                    }
                }
                Effect::Passed => passed = true,
                Effect::Equip(name) => {
                    if let Some(player) = operator.as_mut()
                        && let Some(id) = checkpoint.catalog.find(GoodKind::Weapon, &name, 0)
                        && player.inventory.selected() != Some(id)
                        && player.inventory.held() != Some(id)
                    {
                        let _ = player.inventory.select(
                            &checkpoint.catalog,
                            id,
                            SelectionRules::default(),
                        );
                    }
                }
            }
        }
        if let Some((id, at)) = transfer {
            let via = if passed {
                LandEntry::Exit(at)
            } else {
                LandEntry::Transfer(at)
            };
            journey.depart(owner, id, via, &mut state);
        }
    }
}

impl Focus {
    pub(super) fn withdrawn(&mut self, item: crate::catalog::Id, count: u32) {
        if count > 0 {
            let line = self.notify("info/withdraw");
            line.item = Some(item);
            line.value = Some(count);
        }
    }

    pub(crate) fn report_growth(
        &mut self,
        learned: impl IntoIterator<Item = crate::progression::Advancement>,
        sounds: &mut MessageWriter<Cue>,
    ) {
        use crate::progression::Advancement;
        for change in learned {
            match change {
                Advancement::Skill(id, rank) => {
                    self.reward("info/skill", format!("eff/{id}"), rank.into());
                }
                Advancement::ExtraPerks(count) => {
                    self.reward("info/perkPoint", String::new(), count.into());
                }
                Advancement::Perk(id, rank) => {
                    self.reward(
                        "info/perk",
                        format!("eff/{id}"),
                        if rank > 1 { rank.into() } else { 0 },
                    );
                    audible(sounds, "skill", 1.);
                }
            }
        }
    }

    /// Pers.addPerk applies the same rank cap and feedback to scripted
    /// rewards and paid upgrades. Only the latter need points and prerequisites.
    pub(crate) fn grant_perk(
        &mut self,
        progress: &mut Progress,
        perk: &Ability,
        sounds: &mut MessageWriter<Cue>,
    ) -> bool {
        let Some(change) = progress.add_perk(perk) else {
            self.reward("info/noPerk", String::new(), 0);
            return false;
        };
        self.report_growth([change], sounds);
        true
    }
}

impl StoryCommand {
    /// Keep script targets in the room that issued the request. Campaign
    /// progress, gifts, and changes to the host stay in the host's world.
    pub(crate) fn targets_room(&self) -> bool {
        use StoryCommand::*;
        match self {
            Apply(
                Effect::Equip(_)
                | Effect::GoToLand(..)
                | Effect::Quest(_)
                | Effect::Count(_)
                | Effect::Stage(..)
                | Effect::Message { .. }
                | Effect::Dialog(_),
            ) => false,
            PowerOn | PowerOff | Quake(_) | Pull(_) | SetActive(..) | Unlock(_) | SetOpen(..)
            | MoveToEnd(_) | Sign(..) | Actor(..) | Group(..) | UpLand | Passed | Apply(_) => true,
            _ => false,
        }
    }
}

pub(super) fn commands(
    (mut events, mut commands, mut requests): (
        MessageReader<StoryCommand>,
        Commands,
        MessageWriter<StoryRequest>,
    ),
    mut room: ResMut<Room>,
    mut journey: ResMut<Journey>,
    mut actors: Query<Operator>,
    mut checkpoint: Checkpoint,
    (mut story, props): (ResMut<StoryState>, Query<(Entity, &Prop)>),
    live: Query<ActiveProp>,
    (mut sounds, mut spatial, mut story_events): (
        MessageWriter<Cue>,
        MessageWriter<SpatialCue>,
        MessageWriter<ItemTaken>,
    ),
    clock: Res<Time<Real>>,
) {
    if events.is_empty() && story.control {
        return;
    }
    let mut host = Operator::find(&mut actors, PlayerId::HOST);
    if !story.control
        && let Some(player) = host.as_mut()
    {
        player.focus.interrupt();
    }
    for event in events.read() {
        match event {
            StoryCommand::SetActive(id, on) => {
                let Some((local, obj)) = target_mut(&mut room, &mut journey, id) else {
                    continue;
                };
                if *on
                    && obj.kind == Kind::Checkpoint
                    && let Some(index) = local
                {
                    checkpoint.activate(&mut room, index, &mut journey, host.as_mut());
                } else {
                    set_active(obj, *on);
                }
            }
            StoryCommand::Unlock(id) => {
                if let Some((local, obj)) = target_mut(&mut room, &mut journey, id) {
                    let entity =
                        local.and_then(|i| props.iter().find(|(_, p)| p.0 == i).map(|row| row.0));
                    obj.remote_unlock(entity, &mut commands);
                }
            }
            StoryCommand::PowerOff => {
                // Location.alloff changes the current room's lighting. It does
                // not disable doors or clear objectives in the rest of the map.
                journey.set_power(&mut room, crate::room::GridPower::Off);
            }
            StoryCommand::Quake(force) => {
                room.tremor = *force;
            }
            StoryCommand::Pull(id) => {
                if let Some((_, obj)) = target_mut(&mut room, &mut journey, id) {
                    obj.triggered = true;
                }
            }
            StoryCommand::PowerOn => {
                switches::power_on(&mut room, &mut journey, &props, &mut commands, &mut spatial);
            }
            StoryCommand::Group(group, action) => {
                commands.write_message(Trigger::Group(group.clone(), *action));
            }
            StoryCommand::Apply(effect) => {
                commands.write_message(Trigger::Apply(effect.clone()));
            }
            StoryCommand::GoTo(point) => {
                if !journey.go_to(*point) {
                    warn!("Missing room or spawn for story destination {point:?}");
                }
            }
            StoryCommand::TimedEffect(id, seconds) => {
                let Some(player) = host.as_mut() else {
                    continue;
                };
                if let Some(rule) = checkpoint.data.timed_effects.get(id) {
                    let duration = if *seconds == 0 {
                        rule.seconds
                    } else {
                        f32::from(*seconds)
                    };
                    if player.stats.add_effect(&checkpoint.data, id, duration) {
                        player.focus.notify(format!("eff_start/{id}"));
                    }
                    if treatment::transforms_body(id) {
                        let center = player.actor.center(&room);
                        commands.write_message(PlayerEmission::Transform(center));
                    }
                } else {
                    warn!("Missing scripted effect {id}");
                }
            }
            StoryCommand::RemoveEffect(id) => {
                if let Some(player) = host.as_mut()
                    && player.stats.remove_effect(&checkpoint.data, id)
                {
                    let center = player.actor.center(&room);
                    if let Some(fx) = player.focus.effect_ended(
                        id,
                        checkpoint.data.timed_effects[id].meal,
                        center,
                    ) {
                        commands.write_message(fx);
                    }
                }
            }
            StoryCommand::MoveToEnd(id) => {
                if let Some((entity, _)) = props.iter().find(|(_, prop)| {
                    let obj = &room.objects[prop.0];
                    obj.path.is_some()
                        && obj.is_script_target(id)
                        && (obj.kind != Kind::Platform || !obj.opened)
                }) {
                    commands.write_message(platforms::Call::Once(entity));
                }
            }
            StoryCommand::SetOpen(id, open) => {
                let linked = |o: &Object| {
                    matches!(o.kind, Kind::Door | Kind::Button) && o.is_script_target(id)
                };
                if let Some(index) = room.objects.iter().position(linked) {
                    commands.write_message(Trigger::SetOpen(index, *open, PlayerId::HOST));
                } else if let Some((other, index)) =
                    journey.land.region.rooms.values_mut().find_map(|r| {
                        let index = r.objects.iter().position(linked)?;
                        Some((r, index))
                    })
                    && !other.objects[index].broken
                {
                    if other.objects[index].kind == Kind::Door {
                        other.set_door(index, *open);
                    } else {
                        other.objects[index].opened = *open;
                    }
                }
            }
            StoryCommand::Quest(id) => {
                checkpoint.quests.write(quests::Change::Start(id.clone()));
            }
            StoryCommand::Stage(id, n) => {
                checkpoint
                    .quests
                    .write(quests::Change::Stage(id.clone(), *n));
            }
            StoryCommand::ShowStage(id, n) => {
                checkpoint
                    .quests
                    .write(quests::Change::Show(id.clone(), *n));
            }
            StoryCommand::Trigger(key, value) => {
                journey.set_trigger(key, value);
            }
            StoryCommand::Take(name, n) | StoryCommand::Reward(name, n) => {
                let Some(player) = host.as_mut() else {
                    continue;
                };
                let Some(id) = checkpoint.catalog.grant_id(name) else {
                    warn!("Unknown item {name} in dialogue");
                    continue;
                };
                let stack = checkpoint.catalog.get(id).role.kind() == GoodKind::Item;
                if *n < 0 && stack {
                    player
                        .focus
                        .withdrawn(id, player.inventory.remove_up_to(id, n.unsigned_abs()));
                } else if *n > 0 {
                    let pickup = ItemTaken {
                        owner: PlayerId::HOST,
                        id,
                        count: if stack { *n as u32 } else { 1 },
                        feet: Some(player.actor.feet),
                    };
                    let source = if matches!(event, StoryCommand::Reward(..)) {
                        Acquisition::Reward
                    } else {
                        Acquisition::Gift
                    };
                    if pickup
                        .acquire(
                            (&checkpoint.catalog, &checkpoint.data),
                            (&player.stats, &mut player.inventory),
                            clock.elapsed(),
                            &mut player.focus,
                            source,
                        )
                        .is_ok()
                    {
                        story_events.write(pickup);
                    }
                }
            }
            StoryCommand::Xp(amount) => {
                checkpoint.experience.write(Experience {
                    amount: *amount,
                    center: None,
                });
            }
            StoryCommand::Refill => {
                if let Some(player) = host.as_mut()
                    && journey.restock(
                        &room,
                        live,
                        &checkpoint.catalog,
                        &checkpoint.data,
                        &mut player.inventory,
                        &player.stats,
                    )
                {
                    player.focus.notify("info/refill");
                }
            }
            StoryCommand::Note(id) => {
                if journey
                    .campaign
                    .write()
                    .triggers
                    .insert(format!("note_{id}"))
                {
                    journey.campaign.write().notes.push(id.clone());
                }
            }
            StoryCommand::Perk(id) => {
                let Some(perk) = checkpoint.data.progression.find(id).filter(|a| a.perk) else {
                    warn!("Unknown story perk {id}");
                    continue;
                };
                if let Some(player) = host.as_mut()
                    && player
                        .focus
                        .grant_perk(&mut player.stats.progress, perk, &mut sounds)
                {
                    player.stats.recalculate(&checkpoint.data);
                }
            }
            StoryCommand::UpLand => {
                let at = journey.scene.at;
                journey.clear_exit(&room.region, at);
            }
            StoryCommand::Passed => journey.mark_passed(&room.region),
            StoryCommand::GoToLand {
                id,
                quick,
                encounter,
                passed,
            } => {
                if let Some(player) = host.as_mut()
                    && checkpoint.can_travel(&journey, id, player, &mut requests)
                {
                    let via = match encounter {
                        Some(flag) => LandEntry::Encounter {
                            flag: flag.clone(),
                            passed: *passed,
                        },
                        None if *passed => LandEntry::Exit(None),
                        None => LandEntry::Transfer(None),
                    };
                    journey.land.travel = Some((id.clone(), via));
                    if *quick {
                        story.depart_in_blackout();
                    } else {
                        story.depart();
                    }
                }
            }
            StoryCommand::OpenLand(id) => {
                journey
                    .campaign
                    .write()
                    .triggers
                    .insert(format!("openland_{id}"));
            }
            StoryCommand::Sign(id, on) => {
                if let Some((_, obj)) = target_mut(&mut room, &mut journey, id) {
                    obj.sign = *on;
                }
            }
            StoryCommand::Actor(..)
            | StoryCommand::Tame(_)
            | StoryCommand::Alicorn(_)
            | StoryCommand::Armor(_)
            | StoryCommand::Music(..)
            | StoryCommand::Pip(..)
            | StoryCommand::Turn(_) => {}
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/play/events.rs"]
mod tests;
