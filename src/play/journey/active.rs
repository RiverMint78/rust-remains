//! Each occupied room has its own entities, solver and fixed schedules. The
//! map visits its rooms in turn. Campaign state stays shared throughout.
use super::*;
use crate::{creature::CreatureData, pip_data::PipData, pulse::PulseData};
use bevy::{app::FixedMain, ecs::message::MessageCursor, input::InputPlugin};

/// One campaign schedule, even if the party is split across several maps.
/// The host finishes the current step before the destination takes over.
#[derive(Resource, Default)]
pub(in crate::play) struct CampaignStep {
    departure: Option<(Transit, MessageCursor<ItemTaken>)>,
}

impl CampaignStep {
    pub(in crate::play) fn departing(&self) -> bool {
        self.departure.is_some()
    }
}

#[derive(Resource, Default)]
pub(crate) struct Rooms {
    pub(crate) live: BTreeMap<RoomKey, World>,
    #[cfg(feature = "client")]
    pub(in crate::play) camps: BTreeMap<String, World>,
}

mod script;
#[cfg(feature = "client")]
mod travel;
#[cfg(feature = "client")]
pub(in crate::play) use travel::{Camp, Departure};

impl Rooms {
    // Purely local changes never acquire the map or campaign.
    pub(in crate::play) fn for_each_local(&mut self, visit: &mut impl FnMut(&mut World)) {
        for room in self.worlds_mut() {
            if let Some(mut children) = room.get_resource_mut::<Rooms>() {
                children.for_each_local(visit);
            }
            visit(room);
        }
    }

    fn empty(&self) -> bool {
        self.worlds().next().is_none()
    }

    fn worlds(&self) -> impl Iterator<Item = &World> {
        let worlds = self.live.values();
        #[cfg(feature = "client")]
        let worlds = worlds.chain(self.camps.values());
        worlds
    }

    fn worlds_mut(&mut self) -> impl Iterator<Item = &mut World> {
        let worlds = self.live.values_mut();
        #[cfg(feature = "client")]
        let worlds = worlds.chain(self.camps.values_mut());
        worlds
    }
}

pub(in crate::play) fn install(app: &mut App) {
    use Authority::{Campaign, Land};
    app.configure_sets(FixedFirst, Campaign.run_if(resource_exists::<CampaignStep>))
        .configure_sets(
            FixedUpdate,
            Campaign.run_if(resource_exists::<CampaignStep>),
        )
        .configure_sets(
            FixedLast,
            (
                Land.run_if(resource_exists::<Rooms>),
                Campaign.run_if(resource_exists::<CampaignStep>),
            ),
        )
        .add_systems(
            FixedUpdate,
            script::dispatch
                .after(StoryStep)
                .before(events::commands)
                .run_if(script::pending),
        );
    // MessageReader keeps a copy for other readers. Only requests written
    // after this step of the timeline may follow the host to the next room.
    app.add_systems(
        FixedUpdate,
        script::consumed
            .in_set(Campaign)
            .in_set(StoryStep)
            .after(crate::story::play)
            .run_if(resource_exists::<crate::story::Content>),
    );
    #[cfg(feature = "client")]
    travel::install(app);
    app.add_systems(
        FixedLast,
        (
            transmit_form
                .before(step)
                .run_if(on_message::<StoryCommand>),
            coop::rejoin_observers
                .after(health::award)
                .run_if(|journey: Res<Journey>| {
                    journey
                        .campaign
                        .read()
                        .party
                        .fallen_observers()
                        .next()
                        .is_some()
                }),
            share_experience
                .after(quests::resolve)
                .after(settle)
                .before(health::award),
        )
            .in_set(Campaign),
    );
    app.add_systems(
        FixedLast,
        step.in_set(Land)
            .after(transfer::collect_exits)
            .before(offscreen::step)
            .run_if(|rooms: Option<Res<Rooms>>| rooms.is_some_and(|r| !r.empty())),
    )
    .add_systems(
        FixedLast,
        settle
            .after(cross)
            .in_set(RoomTransition)
            .before(health::award)
            .in_set(Land)
            .run_if(|journey: Res<Journey>| {
                !journey.land.transits.is_empty() || journey.land.traffic.pending()
            }),
    );
}

fn inherit<T: Resource + Clone>(main: &World, app: &mut App) {
    if let Some(table) = main.get_resource::<T>() {
        app.insert_resource(table.clone());
    }
}

fn simulate_room(main: &World) -> World {
    let count = main.resource::<coop::Session>().seats.len();
    let mut app = App::new();
    app.insert_resource(main.resource::<LootRolls>().clone());
    app.add_plugins((
        MinimalPlugins,
        InputPlugin,
        TransformPlugin,
        crate::SimulationPlugin,
        PlayPlugin::install_room,
        crate::creature::CreaturePlugin,
    ));
    inherit::<Catalog>(main, &mut app);
    inherit::<PipData>(main, &mut app);
    inherit::<CreatureData>(main, &mut app);
    inherit::<PulseData>(main, &mut app);
    inherit::<crate::inventory::quick::QuickItems>(main, &mut app);
    inherit::<crate::room::picking::Silhouettes>(main, &mut app);
    inherit::<crate::story::Content>(main, &mut app);
    #[cfg(feature = "client")]
    {
        inherit::<crate::play::save::Atlas>(main, &mut app);
        inherit::<crate::play::CastOrigins>(main, &mut app);
    }
    coop::install_room(&mut app, count);
    crate::story::install_simulation(&mut app);
    // The initial population comes from activate(), even if this room
    // later runs the authority's main schedule.
    app.world_mut()
        .resource_mut::<bevy::app::MainScheduleOrder>()
        .startup_labels
        .clear();
    #[cfg(feature = "client")]
    {
        let _ = app.world_mut().query::<ActiveProp>();
        crate::client::scene::inherit(main, &mut app);
    }
    app.finish();
    app.cleanup();
    std::mem::take(app.world_mut())
}

impl Room {
    fn test_entry(&self, to: RoomKey, size: Vec2) -> Option<Passage> {
        let middle = vec2(self.columns as f32, self.rows as f32) * 0.5;
        let feet = self.nearest_feet(middle, |p| {
            self.floor_below(p, size, 1.)
                .filter(|&f| self.clear_for(f, size))
        })?;
        Some(Passage {
            to,
            feet,
            arrival: Arrival::Script,
        })
    }
}

fn move_resource<T: Resource>(from: &mut World, to: &mut World) {
    if let Some(value) = from.remove_resource::<T>() {
        to.insert_resource(value);
    }
}

// Each map has one Journey and one room checked out of its Region. Switching
// the solver selects a different scene; no sibling has a second, empty map.
fn select_room(from: &mut World, to: &mut World) {
    let mut next = to.remove_resource::<RoomState>().unwrap();
    let mut map = from.remove_resource::<Journey>().unwrap();
    let mut room = from.remove_resource::<Room>().unwrap();
    map.exchange_room(&mut room, next.at)
        .expect("occupied room");
    std::mem::swap(&mut map.scene, &mut next);
    from.insert_resource(next);
    to.insert_resource(map);
    to.insert_resource(room);
}

fn in_room<T>(main: &mut World, other: &mut World, run: impl FnOnce(&mut World) -> T) -> T {
    select_room(main, other);
    let result = run(other);
    select_room(other, main);
    result
}

fn relay<M: Message>(from: &mut World, to: &mut World) {
    let mut messages = from.resource_mut::<Messages<M>>();
    if !messages.is_empty() {
        to.write_message_batch(messages.drain());
    }
}

fn transmit_form(mut events: MessageReader<StoryCommand>, mut rooms: ResMut<Rooms>) {
    for event in events.read() {
        if let StoryCommand::Alicorn(active) = event {
            rooms.for_each_local(&mut |room| {
                room.write_message(StoryCommand::Alicorn(*active));
            });
        }
    }
}

fn sync_clock(main: &World, other: &mut World) {
    other.insert_resource(*main.resource::<coop::Rules>());
    other.insert_resource(*main.resource::<Time<Fixed>>());
    other.insert_resource(*main.resource::<Time>());
    other.insert_resource(*main.resource::<Time<Real>>());
    other.resource_mut::<coop::Session>().tick = coop::tick(main);
    if let Some(listener) = main.get_resource::<coop::Listening>() {
        other.insert_resource(*listener);
    }
}

fn step(world: &mut World) {
    world.resource_scope(|main, mut rooms: Mut<Rooms>| {
        #[cfg(feature = "client")]
        travel::close_empty(main, &mut rooms);
        // A player can leave a camp by map or disconnect between fixed steps.
        rooms.sleep_vacant(main);
        for other in rooms.live.values_mut() {
            sync_clock(main, other);
            in_room(main, other, advance);
            relay_events(other, main);
        }
        #[cfg(feature = "client")]
        for camp in rooms.camps.values_mut() {
            if !camp.resource::<Camp>().archive_failed {
                sync_clock(main, camp);
                advance(camp);
                relay_events(camp, main);
            }
        }
    });
}

fn advance(world: &mut World) {
    // No variable update runs here. Rotate the message buffers once per step.
    world.run_schedule(First);
    world.run_schedule(FixedMain);
    world.clear_trackers();
}

fn relay_events(other: &mut World, main: &mut World) {
    relay::<Experience>(other, main);
    relay::<quests::Change>(other, main);
    script::relay(other, main);
    relay::<loot::HostPickup>(other, main);
}

fn share_experience(
    mut rewards: MessageMutator<Experience>,
    mut commands: Commands,
    rooms: Res<Rooms>,
) {
    if rewards.is_empty() {
        return;
    }
    // A shared reward belongs over each recipient, even in the source room.
    let mut amounts = smallvec::SmallVec::<[u32; 4]>::new();
    for reward in rewards.read() {
        reward.center = None;
        amounts.push(reward.amount);
    }
    if rooms.empty() {
        return;
    }
    commands.queue(move |main: &mut World| {
        for_each_room(main, |world, room| {
            world
                .run_system_cached_with(health::award_shared, (&*room, amounts.as_slice()))
                .unwrap();
        });
    });
}

// Visit the other bodies with their geometry. The map and the campaign stay
// with their owners. Visit each camp's rooms before updating the camp itself.
pub(super) fn for_each_room(main: &mut World, visit: impl Fn(&mut World, &mut Room) + Copy) {
    if !main.contains_resource::<Rooms>() {
        return;
    }
    main.resource_scope(|main, mut rooms: Mut<Rooms>| {
        let mut map = main.resource_mut::<Journey>();
        for (at, world) in &mut rooms.live {
            visit(world, map.land.region.rooms.get_mut(at).unwrap());
        }
        #[cfg(feature = "client")]
        for camp in rooms.camps.values_mut() {
            for_each_room(camp, visit);
            camp.resource_scope(|world, mut room: Mut<Room>| visit(world, &mut room));
        }
    });
}

fn start(
    In(tick): In<u64>,
    mut commands: Commands,
    mut room: ResMut<Room>,
    mut journey: ResMut<Journey>,
    catalog: Res<Catalog>,
    pip: Res<PipData>,
) {
    activate(&mut commands, &mut room, &mut journey, &catalog, &pip);
    commands.queue(move |world: &mut World| {
        let visit = *world.resource::<RoomVisit>();
        let mut session = world.resource_mut::<coop::Session>();
        session.visit = visit;
        session.tick = tick;
    });
}

// Retirement never runs gameplay. Pass the map and the local scene directly
// without making the departing world a temporary campaign driver.
fn park_room(world: &mut World, land: &mut LandState, scene: &mut RoomState) {
    fn sleep(
        (InMut(land), InMut(scene)): (InMut<LandState>, InMut<RoomState>),
        mut room: ResMut<Room>,
        mut residents: Residents,
        mut drops: loot::FloorItems,
    ) {
        park(
            land,
            scene,
            &mut room,
            &mut residents,
            &mut drops,
            None,
            &[],
        );
    }

    world
        .run_system_cached_with(sleep, (&mut *land, &mut *scene))
        .unwrap();
    let room = world.remove_resource::<Room>().unwrap();
    land.region.rooms.insert(scene.at, room);
}

// No map or campaign loans are needed to deliver input or retire an old view.
pub(crate) fn find_room(
    world: &mut World,
    matches: impl Fn(&World) -> bool + Copy,
) -> Option<&mut World> {
    if matches(world) {
        return Some(world);
    }
    world
        .get_resource_mut::<Rooms>()?
        .into_inner()
        .worlds_mut()
        .find_map(|room| find_room(room, matches))
}

#[cfg(feature = "client")]
fn present_on_map(land: &World, id: PlayerId) -> bool {
    let occupied = |world: &World| world.resource::<coop::Session>().present(id);
    occupied(land)
        || land
            .get_resource::<Rooms>()
            .is_some_and(|rooms| rooms.live.values().any(occupied))
}

pub(in crate::play) fn for_seat<T>(
    main: &mut World,
    id: PlayerId,
    run: impl FnOnce(&mut World) -> T,
) -> Option<T> {
    if main.resource::<coop::Session>().present(id) {
        return Some(run(main));
    }
    main.get_resource::<Rooms>()?;
    main.resource_scope(|main, mut rooms: Mut<Rooms>| {
        if let Some(other) = rooms
            .live
            .values_mut()
            .find(|room| room.resource::<coop::Session>().present(id))
        {
            return Some(in_room(main, other, run));
        }
        #[cfg(feature = "client")]
        if let Some(camp) = rooms
            .camps
            .values_mut()
            .find(|camp| present_on_map(camp, id))
        {
            return for_seat(camp, id, run);
        }
        None
    })
}

pub(super) struct Transit {
    from: RoomKey,
    id: PlayerId,
    passage: Passage,
}

impl Journey {
    pub(super) fn queue_crossing(&mut self, id: PlayerId, passage: Passage) {
        self.land.transits.push(Transit {
            from: self.scene.at,
            id,
            passage,
        });
    }
}

fn settle(world: &mut World) {
    world.resource_scope(|main, mut rooms: Mut<Rooms>| {
        let mut moves = {
            let land = &mut main.resource_mut::<Journey>().land;
            land.deliver_occupied(&mut rooms);
            std::mem::take(&mut land.transits)
        };
        moves.sort_unstable_by_key(|t| (t.id == PlayerId::HOST, t.id));
        for t in moves.drain(..) {
            if t.id != PlayerId::HOST {
                rooms.transfer(main, t);
                continue;
            }
            // Earlier pickups already reached quests. Only the receipts
            // generated by departure (e.g. trial prizes) follow the host.
            let receipts = main.resource::<Messages<ItemTaken>>().get_cursor_current();
            t.passage.settle_trial(main);
            let alone = main
                .resource::<coop::Session>()
                .seats
                .iter()
                .skip(1)
                .all(Option::is_none);
            if alone && !rooms.live.contains_key(&t.passage.to) {
                main.resource_mut::<Journey>().set_occupied(t.from, false);
                main.run_system_cached_with(enter_primary, t.passage)
                    .unwrap();
                main.resource_mut::<Journey>()
                    .set_occupied(t.passage.to, true);
            } else {
                main.resource_mut::<CampaignStep>().departure = Some((t, receipts));
            }
        }
        main.resource_mut::<Journey>().land.transits = moves;
        if !main
            .get_resource::<CampaignStep>()
            .is_some_and(CampaignStep::departing)
        {
            rooms.sleep_vacant(main);
        }
    });
}

// Change the driving World only outside its own schedules.
pub(in crate::play) fn handover(main: &mut World) {
    let Some((t, receipts)) = main.resource_mut::<CampaignStep>().departure.take() else {
        return;
    };
    let mut rooms = main.remove_resource::<Rooms>().unwrap();
    let from = t.from;
    let passage = t.passage;
    let escort = if main.resource::<Room>().guarded_entry() {
        take_guests(main)
    } else {
        Vec::new()
    };
    rooms.transfer(main, t);
    let mut next = rooms.live.remove(&passage.to).unwrap();
    let staying = occupied(main);
    move_driver(main, &mut next, receipts);
    rotate(main, &mut next);
    for body in escort {
        let id = body.player.id;
        body.put(main, Some((from, passage)));
        coop::acknowledge_arrival(main, id);
    }
    if staying {
        rooms.live.insert(from, next);
    } else {
        main.resource_mut::<Journey>().set_occupied(from, false);
        retire_room(main, &mut next);
    }
    rooms.sleep_vacant(main);
    main.insert_resource(rooms);
    coop::acknowledge_arrival(main, PlayerId::HOST);
}

// Move only the campaign driver and its unfinished work. Entities, room
// schedules and the collision cache always stay in their original World.
fn move_driver(main: &mut World, next: &mut World, mut receipts: MessageCursor<ItemTaken>) {
    // Experience is consumed by draining. Pickup readers also retain last
    // step's messages, so forward only the new receipts from exit settlement.
    relay::<Experience>(main, next);
    next.write_message_batch(
        receipts
            .read(main.resource())
            .filter(|p| p.owner == PlayerId::HOST)
            .cloned(),
    );
    move_resource::<CampaignStep>(main, next);
    script::relay(main, next);
    relay::<LevelUp>(main, next);
    sync_clock(main, next);
    next.insert_resource(std::mem::take(&mut *main.resource_mut::<StoryState>()));
    std::mem::swap(
        &mut *main.resource_mut::<bevy::time::TimeUpdateStrategy>(),
        &mut *next.resource_mut::<bevy::time::TimeUpdateStrategy>(),
    );
    #[cfg(feature = "client")]
    move_resource::<crate::play::save::Storage>(main, next);
    move_resource::<crate::options::GameOptions>(main, next);
    next.insert_resource(*main.resource::<Time<Virtual>>());
}

// Both a camp and the expedition can move their map clock to another room.
fn rotate(main: &mut World, next: &mut World) {
    select_room(main, next);
    std::mem::swap(main, next);
}

pub(in crate::play) fn retire_empty(world: &mut World) {
    world.resource_scope(|main, mut rooms: Mut<Rooms>| {
        rooms.sleep_vacant(main);
        #[cfg(feature = "client")]
        travel::close_empty(main, &mut rooms);
    });
}

fn occupied(world: &World) -> bool {
    world
        .resource::<coop::Session>()
        .seats
        .iter()
        .any(Option::is_some)
}

// A vacant room's in-flight projectiles stay on the map's simulation clock.
fn retire_room(main: &mut World, other: &mut World) {
    let shots = other.resource_scope(|world, mut scene: Mut<RoomState>| {
        let land = &mut main.resource_mut::<Journey>().land;
        let room = land.region.rooms.remove(&scene.at).unwrap();
        world.insert_resource(room);
        let shots = crate::creature::CrossingProjectile::drain(world);
        park_room(world, land, &mut scene);
        shots
    });
    for shot in shots {
        shot.spawn(&mut main.commands());
    }
}

impl Rooms {
    fn sleep_vacant(&mut self, main: &mut World) {
        self.live.retain(|&key, other| {
            if occupied(other) {
                return true;
            }
            main.resource_mut::<Journey>().set_occupied(key, false);
            retire_room(main, other);
            false
        });
    }
}

// Only portable components cross a World boundary. Contact handles, click
// targets and physics caches belong to the room that created them.
#[derive(Bundle)]
pub(in crate::play) struct PlayerBundle {
    id: PlayerId,
    pub(in crate::play) actor: Player,
    pub(in crate::play) stats: Vitals,
    pub(in crate::play) bag: Inventory,
    input: Controls,
    focus: Focus,
    aim: ranged::Aim,
    swing: swing::Swing,
    pub(in crate::play) sats: sats::Sats,
    pub(in crate::play) vision: vision::Vision,
    pub(in crate::play) inbox: coop::Inbox,
    quick: crate::inventory::quick::QuickSlot,
}

pub(in crate::play) struct PassengerBody {
    pub(in crate::play) player: PlayerBundle,
    client: Option<coop::Client>,
    combat: f32,
    pet: Option<(summon::pet::Pet, summon::Shield)>,
    #[cfg(feature = "client")]
    save: Option<crate::play::save::GuestSave>,
    trade: Option<coop::Trade>,
}

impl PassengerBody {
    pub(in crate::play) fn release_scene(&mut self) {
        self.player.focus = default();
        self.player.aim = default();
        self.player.swing = default();
        self.player.sats.clear();
        self.player.input = default();
        self.detach();
    }

    fn detach(&mut self) {
        // Vitals retain the companion, but orders and perches reference
        // entities in the old world. pet::sync recreates the body.
        self.pet = None;
        self.trade = None;
    }

    pub(in crate::play) fn take(world: &mut World, id: PlayerId) -> Self {
        let seat = world.resource_mut::<coop::Session>().seats[id.0 as usize]
            .take()
            .unwrap();
        let pet = world
            .query_filtered::<(Entity, &summon::Shield), With<summon::pet::Pet>>()
            .iter(world)
            .find(|(_, shield)| shield.owner == id)
            .map(|p| p.0);
        let pet = pet.map(|entity| {
            let mut e = world.entity_mut(entity);
            let parts = e.take().unwrap();
            e.despawn();
            parts
        });
        let combat = if let Some(mut local) = world.get_resource_mut::<RoomState>() {
            local.take_combat(id)
        } else {
            world.resource_mut::<Journey>().scene.take_combat(id)
        };
        let mut e = world.entity_mut(seat);
        let body = Self {
            player: e.take().unwrap(),
            combat,
            client: e.take(),
            pet,
            #[cfg(feature = "client")]
            save: e.take(),
            trade: e.take(),
        };
        e.despawn();
        body
    }

    pub(in crate::play) fn put(
        mut self,
        world: &mut World,
        crossing: Option<(RoomKey, Passage)>,
    ) -> Entity {
        let id = self.player.id;
        world
            .resource_mut::<Journey>()
            .scene
            .resume_combat(id, self.combat);
        if crossing.is_some() {
            self.player.inbox.cross_room();
        }
        let physics = player_physics(world.resource(), &self.player.actor);
        let mut entity = if id == PlayerId::HOST {
            world.spawn((self.player, physics))
        } else {
            world.spawn((self.player, physics, crate::RemotePlayer))
        };
        if let Some(client) = self.client {
            entity.insert(client);
        }
        #[cfg(feature = "client")]
        if let Some(save) = self.save {
            entity.insert(save);
        }
        if crossing.is_none()
            && let Some(trade) = self.trade
        {
            entity.insert(trade);
        }
        let entity = entity.id();
        if let Some(pet) = self.pet {
            world.spawn(pet);
        }
        world.resource_mut::<coop::Session>().seats[id.0 as usize] = Some(entity);
        if let Some((from, passage)) = crossing {
            world
                .run_system_cached_with(arrive, (entity, from, passage))
                .unwrap();
        }
        // Secondary rooms have finished FixedLast. Refresh the local pose
        // and input visit before the first frame or click in this room.
        if id != PlayerId::HOST && !world.contains_resource::<CampaignStep>() {
            coop::acknowledge_arrival(world, id);
        }
        entity
    }
}

fn arrive(
    In((entity, from, passage)): In<(Entity, RoomKey, Passage)>,
    mut players: Query<(Passenger, &mut vision::Vision)>,
    mut room: ResMut<Room>,
    journey: Res<Journey>,
    catalog: Res<Catalog>,
    pip: Res<PipData>,
    mut commands: Commands,
) {
    let (mut player, mut vision) = players.get_mut(entity).unwrap();
    player.clear_input();
    if *player.id == PlayerId::HOST {
        room.prepare_deliveries(&journey, &player.inventory, &catalog, &pip);
    }
    player.arrive(
        from,
        passage,
        &room,
        &journey,
        (&catalog, &pip),
        &mut commands,
    );
    vision.enter(&room, passage.to, &player.actor);
}

fn take_guests(world: &mut World) -> Vec<PassengerBody> {
    let count = world.resource::<coop::Session>().seats.len();
    (1..count)
        .filter_map(|i| {
            world.resource::<coop::Session>().seats[i]?;
            Some(PassengerBody::take(world, PlayerId(i as u32)))
        })
        .collect()
}

impl Rooms {
    fn transfer(&mut self, main: &mut World, t: Transit) {
        let here = main.resource::<Journey>().scene.at;
        let to = t.passage.to;
        let body = PassengerBody::take(
            if t.from == here {
                main
            } else {
                self.live.get_mut(&t.from).unwrap()
            },
            t.id,
        );
        self.visit(main, to, |world| body.put(world, Some((t.from, t.passage))));
    }

    fn visit<T>(&mut self, main: &mut World, to: RoomKey, run: impl FnOnce(&mut World) -> T) -> T {
        let here = main.resource::<Journey>().scene.at;
        if here == to {
            return run(main);
        }
        use std::collections::btree_map::Entry;
        let slot = match self.live.entry(to) {
            Entry::Occupied(room) => {
                return in_room(main, room.into_mut(), run);
            }
            Entry::Vacant(slot) => slot,
        };
        let mut journey = main.resource_mut::<Journey>();
        journey.set_occupied(here, true);
        journey.set_occupied(to, true);
        let other = slot.insert(simulate_room(main));
        other.insert_resource(RoomState {
            at: to,
            ..default()
        });
        let tick = coop::tick(main) + 1;
        in_room(main, other, |world| {
            world.run_system_cached_with(start, tick).unwrap();
            run(world)
        })
    }
}

impl PassengerItem<'_, '_> {
    fn clear_input(&mut self) {
        self.input.retain_movement();
        *self.waiting = default();
        self.pointer.0 = None;
    }

    pub(super) fn recall(&mut self, room: &Room, land: &mut Journey, to: RoomKey, feet: Vec2) {
        self.clear_input();
        if to == land.scene.at {
            self.enter(room, feet, Arrival::Recall, None);
        } else {
            land.queue_crossing(
                *self.id,
                Passage {
                    to,
                    feet,
                    arrival: Arrival::Recall,
                },
            );
        }
    }

    pub(super) fn begin_recall(
        &mut self,
        journey: &mut Journey,
        residents: &mut Residents,
        fall: bool,
    ) {
        self.leave_combat(journey, residents, !fall);
        self.actor.release_anchors();
        self.actor.velocity = Vec2::ZERO;
        self.actor.outward = Vec2::ZERO;
        self.stats.downed = Some(Downed { fall, ..default() });
    }

    pub(super) fn advance_defeat(
        &mut self,
        room: &Room,
        journey: &mut Journey,
        residents: &mut Residents,
        _story: &mut StoryState,
        dt: f32,
        commands: &mut Commands,
        sounds: &mut MessageWriter<Cue>,
    ) {
        if self.stats.downed.is_none() {
            if self.stats.alicorn {
                self.leave_combat(journey, residents, true);
                self.actor.release_anchors();
                let id = *self.id;
                commands.queue(move |world: &mut World| coop::watch_finale(world, id));
                return;
            }
            self.begin_recall(journey, residents, false);
        }
        let mut clock = self.stats.downed.unwrap();
        let transfer = self.advance_clock(&mut clock, dt, commands, &residents.pip, sounds);
        self.stats.downed = (clock.elapsed < Downed::END).then_some(clock);
        if !transfer {
            return;
        }
        #[cfg(feature = "client")]
        if !clock.fall
            && self.stats.emergency()
            && let Some(base) = journey.emergency_base(room, residents.atlas.as_deref())
        {
            journey.depart(*self.id, base, LandEntry::Transfer(None), _story);
            return;
        }
        let (to, feet) = journey
            .recall_point(room)
            .unwrap_or((journey.scene.at, self.actor.feet));
        self.recall(room, journey, to, feet);
    }
}

pub(in crate::play) fn position_party(world: &mut World) -> Result<usize, String> {
    let seats = &world.resource::<coop::Session>().seats;
    let n = seats.len();
    let from = world.resource::<Journey>().scene.at;
    let size = world
        .get::<Player>(seats[0].unwrap())
        .unwrap()
        .standing_size(world.resource());
    let mut targets = world
        .resource::<Journey>()
        .land
        .region
        .rooms
        .iter()
        .filter(|(_, room)| {
            !room.guarded_entry()
                && !room.base
                && room
                    .objects
                    .iter()
                    .any(|obj| obj.enabled && (obj.kind == Kind::Creature || obj.is_turret()))
        })
        .filter_map(|(&to, room)| room.test_entry(to, size))
        .take(n - 1)
        .collect::<Vec<_>>();
    if targets.len() + 1 != n {
        return Err("not enough ordinary rooms".into());
    }
    world.resource_scope(|main, mut rooms: Mut<Rooms>| {
        for (i, passage) in targets.drain(..).enumerate() {
            rooms.transfer(
                main,
                Transit {
                    from,
                    id: PlayerId(i as u32 + 1),
                    passage,
                },
            );
        }
    });
    Ok(n)
}
