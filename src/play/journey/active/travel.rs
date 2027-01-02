//! One active expedition and any occupied camps. Travel between them runs
//! after ordinary crossings. Camp names never stand in for a room key.
use super::*;
use crate::play::save::{Atlas, travel::Landing};

pub(super) fn install(app: &mut App) {
    app.add_systems(
        FixedLast,
        move_guests
            .after(settle)
            .before(share_experience)
            .in_set(RoomTransition)
            .in_set(Authority::Campaign)
            .run_if(|land: Res<Journey>| !land.campaign.read().party.guest_travel.is_empty()),
    );
}

fn host_stats(world: &World) -> &Vitals {
    world
        .get::<Vitals>(world.resource::<coop::Session>().seats[0].unwrap())
        .unwrap()
}

impl Rooms {
    // A camp may have gained or lost limited drops since the host left.
    // An empty list also supersedes that camp's previous visit.
    pub(in crate::play) fn camp_limits(&self, destination: &str) -> BTreeMap<&str, Vec<&str>> {
        fn limit(drop: &Drop) -> Option<&str> {
            match &drop.origin {
                crate::room::LootOrigin::Limited(group) => Some(group),
                _ => None,
            }
        }
        let mut live = BTreeMap::new();
        for (name, camp) in &self.camps {
            if name == destination {
                continue;
            }
            let mut limits: Vec<_> = camp
                .resource::<Journey>()
                .land
                .drops
                .values()
                .flatten()
                .filter_map(limit)
                .collect();
            for room in std::iter::once(camp).chain(camp.resource::<Rooms>().live.values()) {
                if let Some(mut drops) = room.try_query::<&Drop>() {
                    limits.extend(drops.iter(room).filter_map(limit));
                }
            }
            live.insert(name.as_str(), limits);
        }
        live
    }
}

/// The camp retains its own exploration independently of player vision.
#[derive(Resource)]
pub(in crate::play) struct Camp {
    pub(in crate::play) vision: vision::Vision,
    entrance: (RoomKey, Vec2),
    // Keep an unarchivable camp intact, without retrying at 128 Hz.
    pub(super) archive_failed: bool,
}

fn open_camp(main: &mut World, id: &str) -> Result<World, String> {
    let landing = main.resource_scope(|main, mut journey: Mut<Journey>| {
        main.resource::<Atlas>().prepare_camp(
            id,
            &mut journey.campaign,
            host_stats(main),
            main.resource(),
            main.resource(),
        )
    })?;
    Ok(start_camp(main, landing))
}

fn start_camp(main: &World, landing: Landing) -> World {
    let Landing {
        journey,
        room,
        vision,
        drops,
        player,
        ..
    } = landing;
    let entrance = (journey.scene.at, player.feet);
    let mut camp = start_land(main, journey, room, drops);
    camp.insert_resource(Camp {
        vision,
        entrance,
        archive_failed: false,
    });
    camp
}

fn start_land(main: &World, journey: Journey, room: Room, drops: Vec<Drop>) -> World {
    let mut camp = simulate_room(main);
    camp.insert_resource(journey);
    camp.init_resource::<Rooms>();
    camp.insert_resource(room);
    let tick = coop::tick(main) + 1;
    camp.run_system_cached_with(start, tick).unwrap();
    loot::restore_floor(&mut camp.commands(), drops);
    camp.flush();
    camp
}

// A camp has no permanent host. Move its map clock to a room with a
// participant before ticking again. The new room keeps all its live bodies.
fn anchor(camp: &mut World, key: RoomKey) {
    let mut rooms = camp.remove_resource::<Rooms>().unwrap();
    let mut next = rooms.live.remove(&key).unwrap();
    let previous = camp.resource::<Journey>().scene.at;
    move_resource::<Camp>(camp, &mut next);
    rotate(camp, &mut next);
    rooms.live.insert(previous, next);
    rooms.sleep_vacant(camp);
    camp.insert_resource(rooms);
}

pub(super) fn close_empty(main: &mut World, rooms: &mut Rooms) {
    rooms.camps.retain(|id, camp| {
        if occupied(camp) {
            return true;
        }
        if let Some((&at, _)) = camp
            .resource::<Rooms>()
            .live
            .iter()
            .find(|(_, room)| occupied(room))
        {
            anchor(camp, at);
            return true;
        }
        let state = camp.resource::<Camp>();
        if state.archive_failed {
            return true;
        }
        match main.resource::<Atlas>().capture_camp(
            id,
            camp,
            Some(&state.vision),
            host_stats(main).difficulty,
        ) {
            Ok(visit) => {
                main.resource_mut::<Journey>()
                    .campaign
                    .write()
                    .visited
                    .insert(id.clone(), visit);
                false
            }
            Err(error) => {
                warn!("Keeping camp {id} in memory after failed capture: {error}");
                camp.resource_mut::<Camp>().archive_failed = true;
                true
            }
        }
    });
}

fn arrive(world: &mut World, mut body: PassengerBody, feet: Vec2, via: &LandEntry) {
    let room = world.resource::<Room>();
    via.arrive_actor(
        room.base,
        body.player.stats.downed.is_some(),
        &mut body.player.stats,
        &mut body.player.bag,
        &mut body.player.sats,
        world.resource(),
        world.resource(),
    );
    body.release_scene();
    body.player.actor = Player::new(feet);
    body.player.vision = default();
    body.player.vision.enter(
        room,
        world.resource::<Journey>().scene.at,
        &body.player.actor,
    );
    body.combat = 0.;
    body.player.inbox.cross_room();
    body.put(world, None);
}

fn destination(main: &World) -> (RoomKey, Vec2) {
    let land = main.resource::<Journey>();
    land.recall_point(main.resource()).unwrap_or_else(|| {
        let entity = main.resource::<coop::Session>().seats[0].unwrap();
        (land.scene.at, main.get::<Player>(entity).unwrap().feet)
    })
}

fn move_guests(main: &mut World) {
    let mut requests = std::mem::take(
        &mut main
            .resource_mut::<Journey>()
            .campaign
            .write()
            .party
            .guest_travel,
    );
    requests.sort_by_key(|t| t.0);
    requests.dedup_by_key(|t| t.0);
    for (id, target, via) in requests.drain(..) {
        if let Err(error) = move_one(main, id, &target, &via) {
            warn!("Travel to {target} refused for {id:?}: {error}");
        }
    }
    main.resource_mut::<Journey>()
        .campaign
        .write()
        .party
        .guest_travel = requests;
}

fn move_one(main: &mut World, id: PlayerId, target: &str, via: &LandEntry) -> Result<(), String> {
    let source = std::iter::once(&*main)
        .chain(main.resource::<Rooms>().camps.values())
        .find(|land| present_on_map(land, id))
        .ok_or("absent player")?
        .resource::<Room>()
        .region
        .clone();
    let host_region = &main.resource::<Room>().region;
    let atlas = main.resource::<Atlas>();
    if !atlas.guest_destination(
        target,
        &source,
        host_region,
        main.resource(),
        main.resource(),
    ) {
        coop::player_component::<Focus>(main, id)
            .unwrap()
            .notify("info/coopTravel");
        return Ok(());
    }
    if target != host_region && !main.resource::<Rooms>().camps.contains_key(target) {
        let camp = open_camp(main, target)?;
        main.resource_mut::<Rooms>()
            .camps
            .insert(target.into(), camp);
    }
    let body = coop::with_player(main, id, |world, entity| {
        if *via == LandEntry::ReturnRune {
            let (base, rune) = world.resource::<Atlas>().rune_target(
                world.resource(),
                &source,
                world.get::<Inventory>(entity).unwrap(),
                world.resource(),
            )?;
            if base != target
                || !world
                    .get_mut::<Inventory>(entity)
                    .unwrap()
                    .consume_one(rune)
            {
                return Err("invalid return rune");
            }
        }
        world.run_system_cached_with(coop::disengage, id).unwrap();
        Ok(PassengerBody::take(world, id))
    })
    .unwrap()?;
    main.resource_scope(|main, mut rooms: Mut<Rooms>| {
        if let Some(camp) = rooms.camps.get_mut(target) {
            camp.resource_mut::<Camp>().archive_failed = false;
            let (at, feet) = camp.resource::<Camp>().entrance;
            camp.resource_scope(|main, mut rooms: Mut<Rooms>| {
                rooms.visit(main, at, |room| arrive(room, body, feet, via));
            });
        } else {
            let (to, feet) = destination(main);
            rooms.visit(main, to, |world| arrive(world, body, feet, via));
        }
        rooms.sleep_vacant(main);
        close_empty(main, &mut rooms);
    });
    Ok(())
}

/// Map travel may replace the driver itself. Validate the destination while
/// the party is intact, then change drivers outside either world's schedules.
#[derive(Resource)]
pub(in crate::play) struct Departure {
    pub(in crate::play) staying: Option<((RoomKey, Vec2), vision::Vision)>,
    pub(in crate::play) via: LandEntry,
    pub(in crate::play) journey: Journey,
    pub(in crate::play) room: Room,
    pub(in crate::play) drops: Vec<Drop>,
    pub(in crate::play) story: StoryState,
    pub(in crate::play) vision: vision::Vision,
}

impl Departure {
    pub(in crate::play) fn install(self, main: &mut World, receipts: MessageCursor<ItemTaken>) {
        let Self {
            staying,
            via,
            journey,
            room,
            drops,
            story,
            vision,
        } = self;

        // Keep a live camp and its solvers, including the room under the host.
        // A travel record supplies the entrance, never replacements for live bodies.
        let mut camps = std::mem::take(&mut main.resource_mut::<Rooms>().camps);
        let mut next = if let Some(mut camp) = camps.remove(&room.region) {
            let at = journey.scene.at;
            if camp.resource::<Journey>().scene.at != at {
                camp.resource_scope(|world, mut rooms: Mut<Rooms>| rooms.visit(world, at, |_| ()));
                anchor(&mut camp, at);
            }
            camp.remove_resource::<Camp>();
            camp
        } else {
            start_land(main, journey, room, drops)
        };
        let mut host = PassengerBody::take(main, PlayerId::HOST);
        host.detach();
        host.combat = 0.;
        host.player.vision = vision;
        host.player.inbox.cross_room();
        let feet = host.player.actor.feet;
        move_driver(main, &mut next, receipts);
        next.insert_resource(story);
        host.put(&mut next, None);
        crate::input::reset_session(&mut next);
        next.write_message(crate::play::save::Loaded::Travel);
        std::mem::swap(main, &mut next);
        if let Some((entrance, vision)) = staying {
            let name = next.resource::<Room>().region.clone();
            next.insert_resource(Camp {
                entrance,
                vision,
                archive_failed: false,
            });
            camps.insert(name, next);
        } else {
            let mut guests = take_guests(&mut next);
            for other in next.resource_mut::<Rooms>().live.values_mut() {
                guests.extend(take_guests(other));
            }
            for body in guests {
                arrive(main, body, feet, &via);
            }
        }
        main.resource_mut::<Rooms>().camps = camps;
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "../../../../tests/unit/play/journey/party.rs"]
mod tests;
