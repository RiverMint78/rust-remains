//! Offscreen updates operate on the same room and objects used for re-entry.
//! Only unsettled items and moving or displaced actors need motion steps.
use super::*;

// Reservations last one dispatch batch. Arrivals aren't installed until
// every room has stepped, so include earlier accepted crossings this tick.
#[derive(Default)]
pub(super) struct Pursuers(BTreeMap<RoomKey, usize>);

impl Pursuers {
    fn allows(
        &mut self,
        brain: &mut Brain,
        exit: Boundary,
        journey: &Journey,
        has_player: bool,
        live: &Query<(&Brain, &Health)>,
    ) -> bool {
        let Some(trail) = brain.following() else {
            return true;
        };
        if !matches!(exit, Boundary::Passage(to, _) if to == trail.to) {
            brain.stop_following();
            return true;
        }
        brain.home() == Some(trail.to)
            || self.admit(trail.to, || {
                if has_player && trail.to == journey.scene.at {
                    live.iter()
                        .filter(|(brain, hp)| hp.alive() && brain.pursuer())
                        .count()
                } else {
                    journey.land.rooms.get(&trail.to).map_or(0, |room| {
                        room.creatures
                            .values()
                            .filter(|u| u.health.alive() && u.brain.pursuer())
                            .count()
                    })
                }
            })
    }

    fn admit(&mut self, to: RoomKey, present: impl FnOnce() -> usize) -> bool {
        let count = self.0.entry(to).or_insert_with(present);
        if *count >= 64 {
            return false;
        }
        *count += 1;
        true
    }
}

pub(super) struct Step<'a, 'w, 's> {
    pub dt: f32,
    pub active: Option<&'a mut Room>,
    pub ear_mult: f32,
    pub hardcore: bool,
    pub listener: (RoomKey, Vec2),
    pub effects: &'a mut offscreen::Effects<'w, 's>,
    pub sounds: &'a mut Vec<SpatialCue>,
    pub mines: &'a mut offscreen::MineSamples,
}

impl Step<'_, '_, '_> {
    pub(super) fn advance(
        &mut self,
        journey: &mut Journey,
        source: offscreen::ScheduledRoom,
        residents: &mut ResidentsAtRest,
        pursuers: &mut Pursuers,
        live: &Query<(&Brain, &Health)>,
    ) {
        let offscreen::ScheduledRoom { key, earshot } = source;
        let motion = &mut residents.motion;
        // The solver consumes this revision. Recheck support in the same
        // pass even for residents that had already come to rest.
        let terrain_changed = motion.terrain_changed(&journey.land.region.rooms[&key]);
        rigid::advance(
            journey,
            key,
            motion,
            self.dt,
            earshot,
            self.sounds,
            &self.effects.data,
        );
        self.confine_loot(journey, key, motion);
        // The solver can move a severed gun after departure. Targeting and
        // re-entry both read the controller's cached position.
        for (&i, gun) in &mut residents.turrets {
            let obj = &journey.land.region.rooms[&key].objects[i];
            if obj.severed() {
                gun.position.0 = obj.center.into();
            }
        }
        let data = &self.effects.species;
        let frames = self.dt * REFERENCE_HZ;
        let mut departures = Vec::new();
        let mut bodies = Vec::new();
        let mut impacts = Vec::new();
        // Keep the same deterministic order as re-entry. A body has a
        // different hull and no AI, but shares all terrain and seam rules.
        let support_changed = terrain_changed || motion.scene.is_some();
        if !residents.creatures.is_empty() || !motion.corpses.is_empty() {
            offscreen::sample_boards(
                &mut self.mines.boards,
                &journey.land.region.rooms[&key],
                &motion.tracks,
                None,
            );
        }
        let mut shelves = offscreen::ParkedShelves {
            boards: &self.mines.boards,
            boxes: &mut motion.boxes,
        };
        let living = residents
            .creatures
            .iter_mut()
            .map(|(&i, unit)| (i, unit, None));
        let corpses = motion
            .corpses
            .iter_mut()
            .enumerate()
            .map(|(slot, (prop, unit, body))| (prop.0, unit, Some((slot, &*body))));
        for (index, unit, body) in living.chain(corpses) {
            if terrain_changed {
                let room = &journey.land.region.rooms[&key];
                let size = body.map_or_else(|| room.objects[index].size.into(), |(_, b)| b.size);
                unit.brain
                    .refresh_support(room, unit.position.0, size, &mut unit.resistance);
            }
            if !unit.brain.needs_offscreen_step(support_changed)
                || body.is_none() && residents.arrivals.contains_key(&index)
            {
                continue;
            }
            let room = &journey.land.region.rooms[&key];
            let obj = &room.objects[index];
            let (step, size) = if let Some((_, remains)) = body {
                (
                    unit.brain.step_displaced_body(
                        room,
                        obj,
                        &mut unit.position,
                        remains,
                        frames,
                        data,
                        &mut shelves,
                    ),
                    remains.size,
                )
            } else {
                (
                    unit.brain.step_displaced(
                        room,
                        obj,
                        &mut unit.position,
                        &mut unit.resistance,
                        key,
                        frames,
                        data,
                        &mut shelves,
                    ),
                    obj.size.into(),
                )
            };
            // Hitting the synthetic rim is only an attempt to leave. Resolve
            // other contacts here unless the move actually transfers ownership.
            if let Some(attempt) = step.exit
                && let Some(exit) = attempt.destination(obj, |dir| {
                    journey.passage_at(self.active.as_deref(), key, unit.position.0, size, dir)
                })
                && (body.is_some()
                    || pursuers.allows(&mut unit.brain, exit, journey, self.active.is_some(), live))
            {
                if let Some((slot, _)) = body {
                    bodies.push((slot, exit));
                } else {
                    departures.push((index, exit));
                }
                if matches!(exit, Boundary::Passage(..)) {
                    attempt.commit(&mut unit.brain);
                }
                continue;
            }
            if let Some(wall) = step.wall {
                if let Some(listener) = earshot
                    && let Some(sample) = wall.sound(&data.entries[&obj.id].stats)
                {
                    listener.play(self.sounds, unit.position.0, sample, 1.);
                }
                impacts.push((index, wall));
            }
            let room = journey.land.region.rooms.get_mut(&key).unwrap();
            if let Some(contact) = step.door
                && let Some(door) = contact.apply_at_rest(room, |name, gain| {
                    if let Some(listener) = earshot {
                        listener.play(self.sounds, unit.position.0, name, gain);
                    }
                })
            {
                motion.pending.push(Trigger::Destroy(door, PlayerId::HOST));
            }
        }
        for (index, exit) in departures {
            let unit = residents.creatures.remove(&index).unwrap();
            self.depart(journey, motion, (key, index), exit, unit, None);
        }
        for (slot, exit) in bodies.into_iter().rev() {
            let (prop, unit, body) = motion.corpses.swap_remove(slot);
            self.depart(journey, motion, (key, prop.0), exit, unit, Some(body));
        }
        if !impacts.is_empty() {
            offscreen::wall_hits(journey, source, residents, self, impacts);
        }
    }

    fn depart(
        &mut self,
        journey: &mut Journey,
        motion: &mut RoomMotion,
        (key, index): transfer::Slot,
        exit: Boundary,
        unit: SleepingCreature,
        remains: Option<Remains>,
    ) {
        let room = journey.land.region.rooms.get_mut(&key).unwrap();
        match exit {
            Boundary::Passage(to, center) => {
                journey
                    .land
                    .traffic
                    .send(room, (key, index), to, center, unit, remains);
            }
            // A downed ghoul still has one defeat outstanding.
            Boundary::Fall if remains.is_some_and(|body| !body.reforming()) => {
                room.objects[index].remember_health(0.);
            }
            Boundary::Fall => self.lose_resident(journey, key, motion, index, &unit),
        }
    }

    fn confine_loot(&mut self, journey: &mut Journey, key: RoomKey, motion: &mut RoomMotion) {
        let room = journey.land.region.rooms.get_mut(&key).unwrap();
        let mut fallen = Vec::new();
        for (&index, state) in &mut motion.boxes {
            let obj = &room.objects[index];
            let bounds = obj.body_bounds(Rotation::radians(obj.angle));
            let mut pos = Vec2::from(obj.center);
            if boxes::confine(
                room,
                &mut pos,
                &mut state.0.0,
                bounds,
                (!state.2.grounded).then_some(Layer::Movable),
            ) {
                fallen.push((index, state.2.lifter.and_then(Lifter::player)));
            } else if pos != Vec2::from(obj.center) {
                room.objects[index].remember_position(pos.into());
            }
        }
        let fx = &mut self.effects;
        if !fallen.is_empty() {
            let scale = (
                journey.difficulty_at(&journey.land.region.rooms[&key], key, &fx.data),
                journey.land.loot_limit(),
            );
            let room = journey.land.region.rooms.get_mut(&key).unwrap();
            for (index, owner) in fallen {
                motion.remove_body(index);
                motion.sensors.remove(&index);
                let (mut collector, recipient) = fx.players.recover_at(
                    None,
                    |id| owner == Some(id),
                    (&mut fx.rolls, &fx.data, &fx.catalog),
                );
                fx.receipts.lose_object(
                    room,
                    index,
                    scale,
                    &mut journey.campaign.write().book_drops,
                    &mut collector,
                    recipient,
                );
            }
        }
        if let Some(items) = journey.land.drops.get_mut(&key) {
            let room = &journey.land.region.rooms[&key];
            items.retain_mut(|drop| {
                drop.advance_pickup_wait(self.dt);
                if !drop.limit_to_room(room, true) {
                    return true;
                }
                let (mut collector, recipient) = fx.players.recover_at(
                    None,
                    |id| drop.requested(id),
                    (&mut fx.rolls, &fx.data, &fx.catalog),
                );
                fx.receipts.recover_drop(drop, &mut collector, recipient);
                false
            });
        }
    }

    fn lose_resident(
        &mut self,
        journey: &mut Journey,
        key: RoomKey,
        motion: &mut RoomMotion,
        index: usize,
        unit: &SleepingCreature,
    ) {
        let fx = &mut self.effects;
        let owner = unit.brain.fall_owner(unit.health);
        let (at, player) = fx.players.participant(owner);
        let scale = (
            journey.difficulty_at(&journey.land.region.rooms[&key], key, &fx.data),
            journey.land.loot_limit(),
        );
        let room = journey.land.region.rooms.get_mut(&key).unwrap();
        let obj = &mut room.objects[index];
        obj.remember_health(0.);
        motion.pending.push(Trigger::award_defeat(
            &mut fx.commands,
            index,
            obj,
            owner,
            None,
            None,
        ));
        let mut drops = Vec::new();
        loot::offscreen_loot(
            room,
            index,
            unit.position.0,
            scale,
            &mut journey.campaign.write().book_drops,
            &mut fx.rolls,
            &fx.data,
            loot::Opener {
                stats: player.stats,
                bag: player.bag,
                catalog: &fx.catalog,
            },
            &mut drops,
        );
        for item in &mut drops {
            item.feet = player.actor.feet;
        }
        if let Some(room) = fx.players.remote(at) {
            room.spawn_batch(drops);
        } else {
            fx.commands.spawn_batch(drops);
        }
    }
}

#[cfg(test)]
fn offscreen_walker(at: RoomKey) -> (World, Journey, Object) {
    let (mut world, _, target, _) = strike::mortal_target();
    world.despawn(target);
    let mut obj = world.resource::<Room>().objects[0].clone();
    obj.enabled = true;
    obj.size = [1., 1.];
    let mut journey = Journey::default();
    journey.scene.at = [1, 0, 0];
    journey.land.schedule.enter(at, journey.scene.at);
    let mut room = crate::creature::tests::arena();
    room.region = "random_plant".into();
    journey.land.region.rooms.insert(at, room);
    (world, journey, obj)
}

#[test]
#[ignore = "requires the compiled creature tables"]
fn offscreen_fall_hits_spikes_once_without_a_throw() {
    use crate::creature::{CreatureData, tests::alerted_walker};
    let a = [0, 0, 0];
    let (mut world, mut journey, mut obj) = offscreen_walker(a);
    let room = journey.land.region.rooms.get_mut(&a).unwrap();
    obj.center = [3.5, 1.8];
    let (mut brain, resistance) =
        alerted_walker(&world.resource::<CreatureData>().entries[&obj.id].stats);
    brain.direct_hit(0., -Vec2::Y * (14. * crate::play::SPEED_UNIT));
    let region = crate::content::test_land("surf");
    let mut spike = region
        .rooms
        .values()
        .flat_map(|r| &r.objects)
        .find(|o| {
            o.enabled
                && o.kind == crate::room::Kind::Spikes
                && o.hazard.as_ref().is_some_and(|h| h.side == 1)
        })
        .unwrap()
        .clone();
    spike.center = [3.5, 1.25];
    spike.size = [1., 0.5];
    room.objects.push(obj.clone());
    room.objects.push(spike);
    journey.land.rooms.entry(a).or_default().creatures.insert(
        0,
        SleepingCreature {
            position: Position(obj.center.into()),
            health: Health(100.),
            brain,
            resistance,
            exposure: None,
        },
    );
    let mut schedule = offscreen::arena_schedule(&mut world, journey);
    schedule.run(&mut world);
    let hp = world.resource::<Journey>().land.rooms[&a].creatures[&0]
        .health
        .0;
    assert!(hp > 0. && hp < 100., "hp={hp}");
    schedule.run(&mut world);
    let cache = &world.resource::<Journey>().land.rooms[&a];
    assert_eq!(cache.creatures[&0].health.0, hp);
}

#[test]
#[ignore = "requires the compiled creature tables"]
fn offscreen_throw_resolves_damage_and_defeat_once() {
    use crate::creature::{CreatureData, tests::alerted_walker};
    let a = [0, 0, 0];
    let (mut world, mut journey, mut obj) = offscreen_walker(a);
    let room = journey.land.region.rooms.get_mut(&a).unwrap();
    let (mut brain, resistance) =
        alerted_walker(&world.resource::<CreatureData>().entries[&obj.id].stats);
    // The first impact also touches the left rim. With no exit there,
    // the physical floor must inflict its usual impact damage.
    for (index, (x, hp, speed)) in [(0.54, 100., vec2(-16., -20.)), (5.5, 0.1, vec2(0., -25.))]
        .into_iter()
        .enumerate()
    {
        obj.center = [x, 1.54];
        brain.telekinetic_blast(speed * crate::play::SPEED_UNIT, 0, Some(PlayerId::HOST));
        room.objects.push(obj.clone());
        journey.land.rooms.entry(a).or_default().creatures.insert(
            index,
            SleepingCreature {
                position: Position(obj.center.into()),
                health: Health(hp),
                brain: brain.clone(),
                resistance: resistance.clone(),
                exposure: None,
            },
        );
    }
    // Only a body that could still rise has a defeat reward outstanding.
    let fragile = 2. * obj.full_health() - 0.01;
    for (i, (id, loss)) in [
        (obj.id.as_str(), fragile),
        (obj.id.as_str(), 0.),
        ("zombie7", fragile),
    ]
    .into_iter()
    .enumerate()
    {
        let species = &world.resource::<CreatureData>().entries[id];
        let (mut dead, _) = alerted_walker(&species.stats);
        let (body, pos, resistance) = crate::creature::Death::Physical
            .body_parts(vec2(1.5 + i as f32, 1.04), species, &mut dead, loss)
            .unwrap();
        dead.telekinetic_blast(
            -Vec2::Y * (25. * crate::play::SPEED_UNIT),
            0,
            Some(PlayerId::HOST),
        );
        let mut corpse = obj.clone();
        corpse.id = id.into();
        corpse.center = pos.0.into();
        corpse.remember_corpse();
        journey.land.rooms.get_mut(&a).unwrap().motion.keep_body(
            Prop(2 + i),
            pos,
            dead,
            resistance,
            body,
        );
        room.objects.push(corpse);
    }
    // The last emergence tick still suppresses movement, just as in the live room.
    let mut fade = Emergence::default();
    fade.finished(1. - 0.5 / crate::SIMULATION_HZ as f32);
    journey
        .land
        .rooms
        .get_mut(&a)
        .unwrap()
        .arrivals
        .insert(0, fade);
    let mut schedule = offscreen::arena_schedule(&mut world, journey);
    schedule.run(&mut world);
    let residents = &world.resource::<Journey>().land.rooms[&a];
    assert!(residents.arrivals.is_empty());
    assert_eq!(residents.creatures[&0].health.0, 100.);
    schedule.run(&mut world);
    let hp = world.resource::<Journey>().land.rooms[&a].creatures[&0]
        .health
        .0;
    assert!(hp > 0. && hp < 100., "hp={hp}");
    schedule.run(&mut world);
    let cache = &world.resource::<Journey>().land.rooms[&a];
    assert_eq!(cache.creatures[&0].health.0, hp);
    assert!(!cache.creatures.contains_key(&1));
    let intact = |id| cache.motion.corpses.iter().any(|(prop, _, _)| prop.0 == id);
    assert!(!intact(2) && intact(3) && !intact(4));
    assert_eq!(world.resource::<Messages<Experience>>().len(), 2);
}

#[test]
#[ignore = "requires the compiled creature tables"]
fn a_corpse_falls_through_two_rooms_then_returns_without_another_defeat() {
    use crate::creature::{CreatureData, Death, Departing, tests::arena};

    let (mut world, _, entity, _) = strike::mortal_target();
    world.despawn(entity);
    let mut obj = world.resource::<Room>().objects[0].clone();
    obj.enabled = true;
    obj.code = "original".into();
    let full = obj.full_health();
    let species = &world.resource::<CreatureData>().entries[&obj.id];
    let mut brain = Brain::default();
    let (body, pos, resistance) = Death::Physical
        .body_parts(vec2(4., 0.05), species, &mut brain, 0.)
        .unwrap();
    assert!(!body.reforming() && obj.may_cross_rooms());
    brain.telekinetic_blast(-Vec2::Y * (20. * SPEED_UNIT), 0, Some(PlayerId::HOST));
    let (top, mid, here) = ([0, 0, 0], [0, 1, 0], [0, 2, 0]);
    let mut journey = Journey::default();
    journey.scene.at = here;
    let mut open = arena();
    open.tiles[..8].fill(default());
    journey.land.region.rooms.insert(mid, open.clone());
    obj.remember_corpse();
    journey.land.rooms.entry(top).or_default().motion.keep_body(
        Prop(0),
        pos,
        brain,
        resistance,
        body,
    );
    open.objects.push(obj);
    journey.land.region.rooms.insert(top, open);
    journey.land.schedule.touch(top);
    world.insert_resource(journey);
    world.insert_resource(arena());
    world.init_resource::<Messages<ItemTaken>>();
    world.init_resource::<Messages<CameraImpulse>>();
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs(1) / crate::SIMULATION_HZ);
    let mut schedule = Schedule::default();
    schedule.add_systems(
        (
            transfer::creatures.run_if(transfer::has_departures),
            offscreen::step.run_if(offscreen::active),
        )
            .chain(),
    );
    schedule.run(&mut world);
    let journey = world.resource::<Journey>();
    assert!(journey.land.rooms[&top].motion.corpses.is_empty());
    let first_entry = 5. - body.size.y * 0.5 - 1. / TILE;
    let (_, unit, _) = &journey.land.rooms[&mid].motion.corpses[0];
    assert_eq!(unit.position.0.y, first_entry, "no second step on arrival");
    assert!(unit.brain.velocity().y < 0.);
    let mut bodies = world.query::<(Entity, &Prop, &Position, &Health, &Remains, &Brain)>();
    for _ in 0..crate::SIMULATION_HZ {
        schedule.run(&mut world);
        if bodies.iter(&world).next().is_some() {
            break;
        }
    }
    let (entity, prop, at, health, remains, brain) = bodies.single(&world).unwrap();
    assert_eq!(at.0.y, first_entry);
    assert!(!health.alive() && !brain.pursuer());
    assert_eq!(remains.size, body.size);
    let journey = world.resource::<Journey>();
    assert_eq!(journey.original_room(prop.0), Some(top));
    assert_eq!(world.resource::<Room>().objects[prop.0].full_health(), full);
    assert!(!journey.in_battle() && journey.land.rooms[&mid].motion.corpses.is_empty());

    // Throw it back up. Both dormant slots should be reused on the return trip.
    let Some(Boundary::Passage(to, center)) =
        journey.passage(world.resource::<Room>(), at.0, body.size, IVec2::Y)
    else {
        panic!("open shaft");
    };
    assert_eq!(to, mid);
    world.get_mut::<Brain>(entity).unwrap().telekinetic_blast(
        Vec2::Y * (40. * SPEED_UNIT),
        0,
        Some(PlayerId::HOST),
    );
    depart_creature(
        &mut world.commands(),
        Departing {
            entity,
            to,
            center,
            corpse: true,
        },
    );
    world.flush();
    for _ in 0..crate::SIMULATION_HZ {
        schedule.run(&mut world);
        if !world.resource::<Journey>().land.rooms[&top]
            .motion
            .corpses
            .is_empty()
        {
            break;
        }
    }
    let journey = world.resource::<Journey>();
    assert!(bodies.iter(&world).next().is_none());
    assert_eq!(journey.land.rooms[&top].motion.corpses.len(), 1);
    assert_eq!(journey.land.region.rooms[&top].objects[0].code, "original");
    assert_eq!(journey.land.region.rooms[&mid].objects.len(), 1);
    assert!(journey.land.rooms[&mid].motion.corpses.is_empty());
    assert_eq!(world.resource::<Room>().objects.len(), 1);
    assert!(world.resource::<Messages<Experience>>().is_empty());
    assert!(world.resource::<Messages<Trigger>>().is_empty());
}

#[cfg(test)]
fn pursuers(count: usize) -> (World, Journey) {
    use crate::creature::{CreatureData, tests::alerted_walker};
    let origin = [0, 0, 0];
    let (world, mut journey, mut obj) = offscreen_walker(origin);
    obj.center = [6.5, 1.5];
    let (mut brain, resistance) =
        alerted_walker(&world.resource::<CreatureData>().entries[&obj.id].stats);
    brain.follow_exit(
        &obj,
        Some(Pursuit::through(journey.scene.at, vec2(8., 1.5))),
    );
    let room = journey.land.region.rooms.get_mut(&origin).unwrap();
    let cache = journey.land.rooms.entry(origin).or_default();
    for index in 0..count {
        cache.creatures.insert(
            index,
            SleepingCreature {
                position: Position(obj.center.into()),
                health: Health(9.),
                brain: brain.clone(),
                resistance: resistance.clone(),
                exposure: None,
            },
        );
        room.objects.push(obj.clone());
    }
    (world, journey)
}

#[test]
#[ignore = "requires the compiled creature tables"]
fn pursuit_stops_in_unobserved_room() {
    let (mut world, mut journey) = pursuers(1);
    let middle = journey.scene.at;
    journey
        .land
        .region
        .rooms
        .insert(middle, crate::creature::tests::arena());
    journey.land.rooms.entry(middle).or_default();
    journey.scene.at = [2, 0, 0];
    journey.land.schedule.enter(middle, journey.scene.at);
    let mut schedule = offscreen::arena_schedule(&mut world, journey);
    for _ in 0..5 * crate::SIMULATION_HZ {
        schedule.run(&mut world);
    }
    let rooms = &world.resource::<Journey>().land.rooms;
    let mut units = rooms[&middle].creatures.values();
    assert!(units.next().unwrap().brain.following().is_none());
}

#[test]
#[ignore = "requires the compiled creature tables"]
fn pursuit_releases_capacity_on_death() {
    let (mut world, journey) = pursuers(65);
    let active_room = journey.scene.at;
    let mut schedule = offscreen::arena_schedule(&mut world, journey);
    let mut units = world.query::<(Entity, &Health, &Brain)>();
    let mut removed = false;
    for _ in 0..5 * crate::SIMULATION_HZ {
        schedule.run(&mut world);
        let mut active = units
            .iter(&world)
            .filter(|(_, hp, brain)| hp.alive() && brain.pursuer());
        let Some((first, ..)) = active.next() else {
            continue;
        };
        let count = 1 + active.count();
        assert!(count <= 64);
        if count < 64 {
            continue;
        }
        if !removed {
            world.get_mut::<Health>(first).unwrap().0 = 0.;
            removed = true;
            continue;
        }
        assert_eq!(world.resource::<Room>().objects.len(), 65);
        let mut journey = world.resource_mut::<Journey>();
        assert!(
            journey.in_battle()
                && !journey
                    .campaign
                    .read()
                    .triggers
                    .contains(&Journey::discovery_key("", active_room))
        );
        journey.spotted(PlayerId::HOST, None);
        assert!(journey.discovered(""));
        assert!(
            !journey
                .campaign
                .read()
                .triggers
                .contains(&Journey::discovery_key("", [0, 0, 0]))
        );
        return;
    }
    panic!("expected a new pursuer to replace the fallen one");
}
