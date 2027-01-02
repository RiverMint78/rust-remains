//! Crossings commit after every scheduled room has had its turn. A placement
//! has one owner; a visit to another room never consumes its original slot.
use super::*;
use crate::creature::Departing;

pub(super) type Slot = (RoomKey, usize);

#[derive(Default)]
pub(super) struct Traffic {
    departing: Vec<Departing>,
    incoming: std::collections::VecDeque<(RoomKey, Cargo)>,
    // Foreign slots are reused on subsequent visits. Indices in scripts
    // and ECS components must not shift when an object leaves a room.
    pub(super) origins: BTreeMap<Slot, Slot>,
}

enum Cargo {
    Shot(Box<ranged::IncomingShot>),
    Toss(Box<ParkedToss>),
    Resident(Box<Traveler>),
    Projectile(Box<crate::creature::CrossingProjectile>),
}

struct Traveler {
    origin: Slot,
    object: Object,
    unit: SleepingCreature,
    remains: Option<Remains>,
}

impl Traffic {
    #[cfg(feature = "client")]
    pub(super) fn rescale(&mut self, campaign: i8, data: &crate::creature::CreatureData) {
        for (_, cargo) in &mut self.incoming {
            if let Cargo::Resident(actor) = cargo
                && let Some(scale) = actor.object.change_difficulty(campaign)
            {
                actor.unit.rescale(&actor.object, scale, data);
            }
        }
    }

    pub(super) fn pending(&self) -> bool {
        !self.incoming.is_empty()
    }

    pub(super) fn send(
        &mut self,
        room: &mut Room,
        source: Slot,
        to: RoomKey,
        center: Vec2,
        unit: SleepingCreature,
        remains: Option<Remains>,
    ) {
        let obj = &mut room.objects[source.1];
        let mut moved = obj.clone();
        moved.placement = BodyPlacement::Moved {
            origin: center.to_array(),
        };
        moved.center = center.to_array();
        moved.raised_rank = None;
        let origin = self.origins.get(&source).copied().unwrap_or(source);
        obj.placement = BodyPlacement::Fallen;
        obj.raised_rank = None;
        obj.enabled = false;
        let actor = Traveler {
            origin,
            object: moved,
            unit,
            remains,
        };
        self.incoming
            .push_back((to, Cargo::Resident(Box::new(actor))));
    }

    pub(super) fn install(
        &mut self,
        dest: &mut Room,
        to: RoomKey,
        origin: Slot,
        mut obj: Object,
    ) -> usize {
        if to == origin.0 {
            let slot = &mut dest.objects[origin.1];
            obj.code.clone_from(&slot.code);
            *slot = obj;
            return origin.1;
        }
        let index = self
            .origins
            .range((to, 0)..=(to, usize::MAX))
            .find_map(|(&(_, i), &src)| (src == origin).then_some(i))
            .unwrap_or(dest.objects.len());
        let ([x, y, z], id) = origin;
        obj.code = format!("~{x}:{y}:{z}:{id}");
        if index == dest.objects.len() {
            self.origins.insert((to, index), origin);
            dest.objects.push(obj);
        } else {
            dest.objects[index] = obj;
        }
        index
    }
}

pub(crate) fn depart_creature(commands: &mut Commands, request: Departing) {
    commands.queue(move |world: &mut World| {
        world
            .resource_mut::<Journey>()
            .land
            .traffic
            .departing
            .push(request);
    });
}

pub(in crate::play) fn has_departures(journey: Res<Journey>) -> bool {
    !journey.land.traffic.departing.is_empty()
}

pub(in crate::play) fn creatures(
    mut commands: Commands,
    mut journey: ResMut<Journey>,
    mut room: ResMut<Room>,
    mut players: Query<&mut Focus, With<Player>>,
    mut actors: Query<(&Prop, &Health, &Position, Option<&Remains>, Controller)>,
) {
    let from = journey.scene.at;
    let mut requests = std::mem::take(&mut journey.land.traffic.departing);
    requests.sort_unstable_by_key(|r| actors.get(r.entity).map(|t| t.0.0).unwrap_or(usize::MAX));
    for Departing {
        entity,
        to,
        center,
        corpse,
    } in requests.drain(..)
    {
        let Ok((prop, hp, position, remains, controller)) = actors.get_mut(entity) else {
            continue;
        };
        // Don't commit a crossing measured for another pose after death or revival.
        let ready = if corpse {
            remains.is_some_and(Remains::intact)
        } else {
            hp.alive()
        };
        if !room.objects[prop.0].enabled || !ready {
            continue;
        }
        journey.land.traffic.send(
            &mut room,
            (from, prop.0),
            to,
            center,
            controller.retire(*position, *hp),
            remains.copied(),
        );
        for mut focus in &mut players {
            focus.forget(entity);
        }
        commands.entity(entity).despawn();
    }
    journey.land.traffic.departing = requests;
}

pub(in crate::play) fn collect_exits(
    mut journey: ResMut<Journey>,
    mut flights: ResMut<ranged::Flights>,
) {
    for (to, shot) in flights.drain_exits() {
        journey.land.move_shot(to, shot);
    }
}

impl Journey {
    pub(crate) fn original_room(&self, index: usize) -> Option<RoomKey> {
        self.land
            .traffic
            .origins
            .get(&(self.scene.at, index))
            .map(|&(key, _)| key)
    }
    pub(crate) fn passage(
        &self,
        room: &Room,
        center: Vec2,
        size: Vec2,
        outward: IVec2,
    ) -> Option<Boundary> {
        self.passage_at(Some(room), self.scene.at, center, size, outward)
    }

    pub(crate) fn projectile_passage(
        &self,
        active: Option<&Room>,
        from: RoomKey,
        edge: Vec2,
        direction: IVec2,
    ) -> Option<(RoomKey, Vec2)> {
        match self.passage_at(active, from, edge, Vec2::splat(1. / TILE), direction) {
            Some(Boundary::Passage(to, entry)) => Some((to, entry)),
            _ => None,
        }
    }

    pub(crate) fn occupied(&self, key: RoomKey) -> bool {
        self.scene.at == key || self.land.schedule.occupied(key)
    }

    #[cfg(any(test, feature = "coop"))]
    pub(crate) fn set_occupied(&mut self, key: RoomKey, live: bool) {
        self.land.schedule.set_occupied(key, live);
    }

    pub(crate) fn simulating(&self, key: RoomKey) -> bool {
        self.occupied(key) || self.land.schedule.contains(key)
    }

    pub(in crate::play) fn passage_at(
        &self,
        active: Option<&Room>,
        from: RoomKey,
        center: Vec2,
        size: Vec2,
        outward: IVec2,
    ) -> Option<Boundary> {
        let lookup = |key| {
            if key == self.scene.at && active.is_some() {
                active
            } else {
                self.land.region.rooms.get(&key)
            }
        };
        let room = lookup(from)?;
        if room.open_sky || room.player_only_exits() || !size.is_finite() || !center.is_finite() {
            return None;
        }
        for dir in [IVec2::X * outward.x.signum(), IVec2::Y * outward.y.signum()] {
            if dir == IVec2::ZERO || !boxes::opening(room, center, size, dir) {
                continue;
            }
            let [x, y, z] = from;
            let to = [x + dir.x, y - dir.y, z];
            let Some(next) = lookup(to).filter(|_| room.trial.is_none()) else {
                if dir == IVec2::NEG_Y && boxes::above_pit(room, center, size) {
                    return Some(Boundary::Fall);
                }
                continue;
            };
            if next.player_only_exits() || next.trial.is_some() || next.open_sky {
                continue;
            }
            let half = size * 0.5;
            let mut entry = center;
            let pad = 1. / TILE;
            if dir.x != 0 {
                entry.x = if dir.x > 0 {
                    half.x + pad
                } else {
                    next.columns as f32 - half.x - pad
                };
            } else {
                entry.y = if dir.y > 0 {
                    half.y + pad
                } else {
                    next.rows as f32 - half.y - pad
                };
            }
            // A blocked landing is a wall, never a pit. Allow the contact
            // slop from the rigid body solver at the sides of the doorway.
            let probe = (size - Vec2::splat(pad)).max(size * 0.95);
            if boxes::opening(next, entry, size, -dir)
                && next.clear_for(entry - Vec2::Y * probe.y * 0.5, probe)
            {
                return Some(Boundary::Passage(to, entry));
            }
        }
        None
    }

    pub(crate) fn deliver(&mut self, mut active: Option<&mut Room>, commands: &mut Commands) {
        // During evacuation even the former player room is a cached room.
        let here = active.as_ref().map(|_| self.scene.at);
        for _ in 0..self.land.traffic.incoming.len() {
            let (to, cargo) = self.land.traffic.incoming.pop_front().unwrap();
            if let Some(room) = active.as_deref_mut().filter(|_| here == Some(to)) {
                if let Some(id) = self.land.traffic.receive(to, room, cargo, commands) {
                    self.scene.engage(id, None);
                }
                continue;
            }
            if self.land.schedule.occupied(to) {
                // All occupied rooms finish their step before these arrivals.
                self.land.traffic.incoming.push_back((to, cargo));
                continue;
            }
            let connected = |key| here.is_some() && self.occupied(key);
            match cargo {
                Cargo::Projectile(shot) => shot.spawn(commands),
                Cargo::Shot(mut shot) => {
                    let entrance = shot.entrance().filter(|route| connected(route.to));
                    let after = &mut self.land.wake_room(to).1.after;
                    shot.set_entrance(entrance);
                    if let Some(route) = entrance
                        && shot.noise > 0.
                    {
                        after.report_shot(route, shot.noise);
                    }
                    after.shots.push(*shot);
                }
                Cargo::Toss(mut toss) => {
                    toss.entrance = toss.entrance.filter(|r| connected(r.to));
                    self.land.wake_room(to).1.motion.projectiles.push(*toss);
                }
                Cargo::Resident(actor) => {
                    let room = self
                        .land
                        .region
                        .rooms
                        .get_mut(&to)
                        .expect("checked adjacent room");
                    let (prop, unit, remains) = actor.arrive(&mut self.land.traffic, room, to);
                    let cache = self.land.wake_room(to).1;
                    if let Some(body) = remains {
                        cache.motion.corpses.push((prop, unit, body));
                    } else {
                        cache.creatures.insert(prop.0, unit);
                    }
                }
            }
        }
    }
}

impl LandState {
    pub(crate) fn queue_projectile(
        &mut self,
        to: RoomKey,
        shot: crate::creature::CrossingProjectile,
    ) {
        self.traffic
            .incoming
            .push_back((to, Cargo::Projectile(Box::new(shot))));
    }

    pub(crate) fn accept_round(&mut self, key: RoomKey) {
        // During evacuation even the former player room is cached here.
        if self.region.rooms.contains_key(&key) && !self.schedule.occupied(key) {
            self.wake_room(key);
        }
    }

    pub(super) fn move_shot(&mut self, to: RoomKey, shot: ranged::IncomingShot) {
        self.traffic
            .incoming
            .push_back((to, Cargo::Shot(Box::new(shot))));
    }

    pub(in crate::play) fn move_toss(
        &mut self,
        to: RoomKey,
        item: toss::Toss,
        hp: Option<Health>,
        entrance: Option<Pursuit>,
    ) {
        let toss = ParkedToss { item, hp, entrance };
        self.traffic
            .incoming
            .push_back((to, Cargo::Toss(Box::new(toss))));
    }

    pub(super) fn wake_room(&mut self, to: RoomKey) -> (&Room, &mut ResidentsAtRest) {
        self.schedule.touch(to);
        (&self.region.rooms[&to], self.rooms.entry(to).or_default())
    }

    #[cfg(feature = "coop")]
    pub(super) fn deliver_occupied(&mut self, rooms: &mut active::Rooms) {
        // Only the destination's entities and local combat timer change.
        // The map owns both the geometry and the origin slots throughout.
        for _ in 0..self.traffic.incoming.len() {
            let (to, cargo) = self.traffic.incoming.pop_front().unwrap();
            let Some(world) = rooms.live.get_mut(&to) else {
                self.traffic.incoming.push_back((to, cargo));
                continue;
            };
            let room = self.region.rooms.get_mut(&to).unwrap();
            if let Some(id) = self.traffic.receive(to, room, cargo, &mut world.commands()) {
                world.resource_mut::<RoomState>().engage(id, None);
            }
            world.flush();
        }
    }
}

impl Traffic {
    // A pursuer can keep combat alive, but must acquire its target again.
    fn receive(
        &mut self,
        to: RoomKey,
        room: &mut Room,
        cargo: Cargo,
        commands: &mut Commands,
    ) -> Option<PlayerId> {
        match cargo {
            Cargo::Projectile(shot) => shot.spawn(commands),
            Cargo::Shot(shot) => commands.queue(move |world: &mut World| {
                world.resource_mut::<ranged::Flights>().resume(*shot)
            }),
            Cargo::Toss(toss) => {
                if let Some(hp) = toss.hp {
                    commands.spawn((Terrain, toss.item, hp));
                } else {
                    commands.spawn((Terrain, toss.item));
                }
            }
            Cargo::Resident(actor) => {
                // Arrival consumes the trail, including the identity of its target.
                let pursuit = actor.unit.brain.pursuing_player();
                let (prop, unit, remains) = actor.arrive(self, room, to);
                if let Some(body) = remains {
                    commands.spawn((prop, unit.components(), body));
                } else {
                    unit.spawn(commands, prop);
                    return pursuit;
                }
            }
        }
        None
    }
}

impl Traveler {
    fn arrive(
        self,
        traffic: &mut Traffic,
        room: &mut Room,
        to: RoomKey,
    ) -> (Prop, SleepingCreature, Option<Remains>) {
        let Self {
            origin,
            mut object,
            mut unit,
            remains,
        } = self;
        let center = Vec2::from(object.center);
        if remains.is_some() {
            object.remember_corpse();
        } else {
            object.remember_health(unit.health.0);
        }
        let index = traffic.install(room, to, origin, object);
        unit.brain.move_with_weapon(unit.position.0, center);
        unit.position.0 = center;
        unit.brain.displaced(origin.0, to);
        (Prop(index), unit, remains)
    }
}
