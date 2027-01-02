//! A security device reports its own position. Only an actual crossing
//! transfers an existing resident, never a reservation at a spawn gate.
use super::*;
use crate::creature::CreatureData;

impl SleepingCreature {
    pub(super) fn new(room: &Room, obj: &Object, species: &CreatureData, hardcore: bool) -> Self {
        let mut position = Position(obj.center.into());
        let health = Health(obj.hp);
        let (brain, resistance) = species.resident(room, obj, &mut position, health, hardcore);
        Self {
            position,
            health,
            brain,
            resistance,
            exposure: species.entries[&obj.id]
                .stats
                .susceptible(obj)
                .then(default),
        }
    }
}

impl Journey {
    pub(in crate::play) fn rally_neighbours(
        &mut self,
        active: &Room,
        target: RoomKey,
        origin: Vec2,
        data: &CreatureData,
        hardcore: bool,
        pacified: impl Fn(Option<&Brain>) -> bool,
    ) {
        let source = if target == self.scene.at {
            active
        } else {
            &self.land.region.rooms[&target]
        };
        if source.player_only_exits() || source.trial.is_some() || source.open_sky {
            return;
        }
        let [x, y, z] = target;
        for dir in [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y] {
            let from = [x - dir.x, y + dir.y, z];
            // A neighbouring active room hears the projected siren in
            // its own ECS world. Never create a second simulation for it.
            if self.occupied(from) {
                continue;
            }
            let Some(room) = self.land.region.rooms.get(&from) else {
                continue;
            };
            if room.base
                || room.player_only_exits()
                || room.trial.is_some()
                || room.open_sky
                || room.has_live_boss()
            {
                continue;
            }
            // An empty or sealed room need not consume a simulation slot.
            let mut routes = Vec::new();
            let resting = self.land.rooms.get(&from);
            for (index, obj) in room.objects.iter().enumerate() {
                if obj.kind != Kind::Creature
                    || !obj.spawns_entity()
                    || obj.starts_dead()
                    || !obj.combat_target()
                    || obj.actor.as_ref().is_some_and(|actor| actor.unres)
                    || !Group::of(obj).is_some_and(|g| g.rival(Group::Player))
                    || !obj.condition.is_empty()
                        && !self.campaign.read().triggers.contains(&obj.condition)
                    || data.entries.get(&obj.id).is_none_or(|s| s.stats.fixed)
                {
                    continue;
                }
                let known = resting.and_then(|r| r.creatures.get(&index));
                if known.is_some_and(|unit| !unit.health.alive())
                    || !obj.is_boss() && pacified(known.map(|unit| &unit.brain))
                {
                    continue;
                }
                let at = known.map_or_else(|| Vec2::from(obj.center), |unit| unit.position.0);
                if let Some(exit) = self.alarm_exit(active, from, dir, at, obj.size.into(), origin)
                {
                    routes.push((index, Pursuit::through(target, exit)));
                }
            }
            if routes.is_empty() {
                continue;
            }
            let (room, cache) = self.land.wake_room(from);
            for (index, route) in routes {
                let obj = &room.objects[index];
                let unit = cache
                    .creatures
                    .entry(index)
                    .or_insert_with(|| SleepingCreature::new(room, obj, data, hardcore));
                unit.brain.respond_to_siren(
                    obj,
                    route,
                    crate::creature::Alarm::approximate(origin),
                );
            }
        }
    }

    // Search the common edge once, at alarm time. The actual crossing still
    // has to pass the ordinary terrain/footprint check when the body arrives.
    fn alarm_exit(
        &self,
        active: &Room,
        from: RoomKey,
        dir: IVec2,
        center: Vec2,
        size: Vec2,
        origin: Vec2,
    ) -> Option<Vec2> {
        let room = &self.land.region.rooms[&from];
        let dims = ivec2(room.columns, room.rows);
        let along = usize::from(dir.x != 0);
        let normal = 1 - along;
        let boundary = if dir[normal] > 0 {
            dims[normal] as f32
        } else {
            0.
        };
        let max = dims[along] as f32 - size[along];
        if max < 0. {
            return None;
        }
        let half = size[along] * 0.5;
        let candidates = std::iter::once(center[along].clamp(half, max + half))
            .chain((0..=(2. * max).floor() as i32).map(|i| half + 0.5 * i as f32));
        candidates
            .filter_map(|t| {
                let mut exit = center;
                exit[along] = t;
                exit[normal] = boundary;
                let Boundary::Passage(_, entry) =
                    self.passage_at(Some(active), from, exit, size, dir)?
                else {
                    return None;
                };
                Some((exit.distance(center) + entry.distance(origin), exit))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, exit)| exit)
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled creature tables"]
fn a_siren_moves_a_real_neighbour_through_a_door_without_granting_sight() {
    use crate::creature::tests::arena;
    let (mut world, _, target, _) = strike::mortal_target();
    world.despawn(target);
    let mut rat = world.resource::<Room>().objects[0].clone();
    rat.enabled = true;
    rat.hp = 10.;
    rat.size = [1., 1.];
    rat.center = [3.5, 1.5];
    let mut gate = rat.clone();
    gate.kind = Kind::Door;
    gate.actor = None;
    gate.lock.level = 1;
    gate.lock.kind = 1;
    gate.center = [5.5, 3.];
    gate.size = [1., 4.];
    gate.mat = 3;
    gate.hp = 1.;
    gate.threshold = 0.;
    let mut left = arena();
    left.objects = vec![rat.clone(), gate];
    left.set_door(1, false);
    let mut protected = arena();
    protected.objects.push(rat.clone());
    protected.train = true;
    let mut panel = rat;
    panel.kind = Kind::Container;
    panel.actor = None;
    panel.all_action = "alarm".into();
    panel.interactive = true;
    let mut alarm = crate::room::Trap::mine(1);
    alarm.alarm = true;
    panel.trap = Some(alarm);
    let mut here = arena();
    here.objects.push(panel);
    let from = [-1, 0, 0];
    let mut journey = Journey::default();
    journey.scene.at = [0; 3];
    journey.land.region.rooms.insert(from, left);
    journey.land.region.rooms.insert([1, 0, 0], protected);
    world.insert_resource(here);
    world.insert_resource(journey);
    world.init_resource::<Messages<ItemTaken>>();
    world.init_resource::<Messages<CameraImpulse>>();
    world.init_resource::<Messages<burst::Burst>>();
    world.init_resource::<Messages<TrapEffect>>();
    world.init_resource::<Messages<TrapTriggered>>();
    world.write_message(TrapTriggered {
        index: 0,
        center: vec2(6., 1.5),
    });
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs(1) / crate::SIMULATION_HZ);
    let mut schedule = Schedule::default();
    schedule.add_systems((traps::resolve, offscreen::step.run_if(offscreen::active)).chain());
    schedule.run(&mut world);
    let j = world.resource::<Journey>();
    assert!(j.scene.alert.active() && !j.land.rooms.contains_key(&[1, 0, 0]));
    assert_eq!(world.resource::<Room>().objects.len(), 1);
    // A siren gives a direction, not a confirmed target or a way past a lock.
    assert!(
        j.land.rooms[&from].creatures[&0]
            .brain
            .following()
            .is_none()
    );
    assert!(!j.land.region.rooms[&from].objects[1].broken);
    world.resource_scope(|world, mut journey: Mut<Journey>| {
        let room = journey.land.region.rooms.get_mut(&from).unwrap();
        room.objects[1].lock.level = 0;
        room.set_door(1, true);
        journey.rally_neighbours(
            world.resource::<Room>(),
            [0; 3],
            vec2(6., 1.5),
            world.resource::<CreatureData>(),
            false,
            |_| false,
        );
    });
    assert!(
        world.resource::<Journey>().land.rooms[&from].creatures[&0]
            .brain
            .following()
            .is_some()
    );
    for _ in 0..8 * crate::SIMULATION_HZ {
        schedule.run(&mut world);
        if world.resource::<Room>().objects.len() > 1 {
            break;
        }
    }
    let j = world.resource::<Journey>();
    assert!(!j.land.region.rooms[&from].objects[1].broken);
    assert!(j.land.rooms[&from].creatures.is_empty());
    assert_eq!(world.resource::<Room>().objects.len(), 2);
    assert_eq!(j.original_room(1), Some(from));
    assert!(!j.discovered("") && !j.in_battle());
    assert!(
        !world
            .resource::<Messages<SpatialCue>>()
            .iter_current_update_messages()
            .any(|SpatialCue(Cue(key, _), at)| key == "hit_wood" && at.x < 0.)
    );
}
