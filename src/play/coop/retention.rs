//! Spectators and disconnected guests both leave the simulation. Keep the
//! character, not a disabled player entity that must follow the host.
use super::*;
use journey::active::{self, PassengerBody};

pub(super) struct Away {
    origin: Option<RoomVisit>,
    land: (String, Option<(u64, u8)>),
    body: PassengerBody,
    watching: Option<PlayerId>,
    fallen: bool,
}

fn campaign_mut(world: &mut World) -> std::sync::RwLockWriteGuard<'_, journey::CampaignState> {
    world
        .resource_mut::<Journey>()
        .into_inner()
        .campaign
        .write()
}

pub(crate) fn observing(world: &World, id: PlayerId) -> PlayerId {
    world
        .resource::<Journey>()
        .campaign
        .read()
        .party
        .away
        .get(&id)
        .and_then(|a| a.watching)
        .unwrap_or(id)
}

impl Party {
    pub(in crate::play) fn fallen_observers(&self) -> impl Iterator<Item = PlayerId> {
        self.away
            .iter()
            .filter_map(|(&id, a)| (a.fallen && a.watching.is_some()).then_some(id))
    }

    fn retain(&mut self, id: PlayerId, away: Away) {
        for other in self.away.values_mut() {
            if other.watching == Some(id) {
                other.watching = Some(PlayerId::HOST);
            }
        }
        self.away.insert(id, away);
    }
}

// Two maps can reuse the same room coordinates for different terrain.
fn floor(campaign: &journey::CampaignState, region: &str) -> Option<(u64, u8)> {
    campaign.runs.get(region).map(|r| (r.seed, r.stage))
}

impl Away {
    fn take(room: &mut World, id: PlayerId, fallen: bool) -> Self {
        let origin = (!fallen && room.resource::<Session>().present(PlayerId::HOST))
            .then(|| RoomVisit(visit(room)));
        let mut body = PassengerBody::take(room, id);
        body.release_scene();
        let region = room.resource::<Room>().region.clone();
        let stage = floor(&room.resource::<Journey>().campaign.read(), &region);
        Self {
            origin,
            land: (region, stage),
            body,
            watching: fallen.then_some(PlayerId::HOST),
            fallen,
        }
    }
}

pub(in crate::play) fn disengage(
    In(id): In<PlayerId>,
    mut journey: ResMut<Journey>,
    mut residents: journey::Residents,
) {
    residents.player_left(&mut journey, id, None);
}

pub fn leave(world: &mut World, id: PlayerId) -> bool {
    suspend(world, id);
    campaign_mut(world).party.away.remove(&id).is_some()
}

pub fn suspend(world: &mut World, id: PlayerId) -> bool {
    if id == PlayerId::HOST {
        return false;
    }
    if let Some(away) = campaign_mut(world).party.away.get_mut(&id) {
        return away.watching.take().is_some();
    }
    let Some(away) = active::for_seat(world, id, |room| {
        room.run_system_cached_with(disengage, id).unwrap();
        Away::take(room, id, false)
    }) else {
        return false;
    };
    campaign_mut(world).party.retain(id, away);
    active::retire_empty(world);
    true
}

/// The defeat step has already disengaged the player. Empty rooms retire
/// after their occupants and pending rewards return to the campaign.
pub(crate) fn watch_finale(world: &mut World, id: PlayerId) {
    let away = Away::take(world, id, true);
    campaign_mut(world).party.retain(id, away);
}

/// Watch an active player without borrowing their controls or progress.
/// A guest may switch targets freely. Only the campaign can end a defeat.
pub fn watch(world: &mut World, id: PlayerId, target: PlayerId) -> bool {
    if id == PlayerId::HOST
        || id == target
        || active::find_room(world, |room| room.resource::<Session>().present(target)).is_none()
    {
        return false;
    }
    if world.resource::<StoryState>().game_over()
        || (observing(world, id) == id && !suspend(world, id))
    {
        return false;
    }
    campaign_mut(world)
        .party
        .away
        .get_mut(&id)
        .unwrap()
        .watching = Some(target);
    true
}

/// Return whether a spectator handled the key, even with only one target.
pub fn cycle_observer(world: &mut World, id: PlayerId, forward: bool) -> bool {
    let session = world.resource::<Session>();
    let mut target = observing(world, id);
    if target == id {
        return false;
    }
    let n = session.seats.len() as u32;
    let step = if forward { 1 } else { n - 1 };
    for _ in 1..n {
        target = PlayerId((target.0 + step) % n);
        if watch(world, id, target) {
            break;
        }
    }
    true
}

pub(in crate::play) fn rejoin_observers(world: &mut World) {
    let game = world.resource::<Session>();
    if world.resource::<StoryState>().game_over()
        || world.get::<Vitals>(game.seats[0].unwrap()).unwrap().alicorn
    {
        return;
    }
    let fallen: Vec<_> = world
        .resource::<Journey>()
        .campaign
        .read()
        .party
        .fallen_observers()
        .collect();
    for id in fallen {
        resume(world, id);
    }
}

/// Rejoin the host if the session has moved on. Travelling never revives a player.
pub fn resume(world: &mut World, id: PlayerId) -> bool {
    let mut players = world.query::<(&PlayerId, &Player, &Vitals)>();
    let game = world.resource::<Session>();
    let current = world.resource::<Journey>().campaign.read();
    let Some(away) = current
        .party
        .away
        .get(&id)
        .filter(|_| !world.resource::<StoryState>().game_over())
    else {
        return false;
    };
    let host = world.get::<Vitals>(game.seats[0].unwrap()).unwrap();
    let (finale, difficulty) = (host.alicorn, host.difficulty);
    if away.fallen && finale {
        if away.watching.is_some() {
            return false;
        }
        drop(current);
        campaign_mut(world)
            .party
            .away
            .get_mut(&id)
            .unwrap()
            .watching = Some(PlayerId::HOST);
        return true;
    }
    let room = world.resource::<Room>();
    let changed_land = away.land.0 != room.region || away.land.1 != floor(&current, &room.region);
    let crossed = changed_land || away.origin != Some(RoomVisit(visit(world)));
    let actor = &away.body.player.actor;
    let size = if crossed {
        actor.standing_size(room)
    } else {
        actor.size(room)
    };
    let feet = if !crossed && room.clear_for(actor.feet, size) {
        actor.feet
    } else {
        let alive = players
            .iter(world)
            .filter(|(_, _, stats)| stats.health > 0.);
        let Some((_, anchor, _)) = alive.clone().min_by_key(|(id, ..)| **id) else {
            return false;
        };
        let Some(at) = room.rescue_feet(anchor.feet, size) else {
            return false;
        };
        let occupied = alive
            .map(|(_, p, _)| (p.feet, p.size(room)))
            .collect::<Vec<_>>();
        room.beside_entry(at, size, &occupied)
    };
    drop(current);
    let Away {
        mut body, fallen, ..
    } = campaign_mut(world).party.away.remove(&id).unwrap();
    let player = &mut body.player;
    if player.stats.difficulty != difficulty {
        player.stats.difficulty = difficulty;
        player.stats.recalculate(world.resource());
    }
    finale::sync_form(
        finale,
        &mut player.stats,
        &mut player.bag,
        world.resource(),
        world.resource(),
    );
    if fallen {
        player.actor.respawn(feet);
        player.bag.reset_primary();
        player.stats.resurrect();
        player.sats.refill_for_transition(&player.stats);
    }
    player.actor.teleport(feet);
    player.actor.velocity = Vec2::ZERO;
    player.actor.strike = None;
    player.inbox.restart();
    if crossed {
        let room = world.resource::<Room>();
        player.actor.enter_room(room, feet, None);
        player.stats.enter_room();
        if changed_land {
            player.vision = default();
        }
        player
            .vision
            .enter(room, world.resource::<Journey>().scene.at, &player.actor);
    }
    let entity = body.put(world, None);
    if let Some(local) = world.entity_mut(entity).take::<Client>() {
        let mut client = Client::new(id, snapshot(world));
        client.pickups = local.pickups;
        world.entity_mut(entity).insert(client);
    }
    true
}
