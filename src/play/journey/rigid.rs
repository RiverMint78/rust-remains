//! A background room with moving bodies gets a private Avian contact graph.
//! Only the player's world owns input, damage, AI, room transfers and drawing.
//! Room and motion are moved into the solver for one step, never cloned.
use super::*;
use bevy::ecs::schedule::ScheduleLabel;
use std::time::Duration;

pub(super) struct Scene {
    world: World,
    walls: crate::breakable::Walls,
    revision: Option<u32>,
    slots: BTreeMap<usize, (Entity, Form)>,
    drops: Vec<Entity>,
    charges: Vec<Entity>,
    profiles: loot::Profiles,
}

// A placement can keep its room index while changing its collision shape.
// Reuse the solver island only as long as the same body can represent it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Fixed,
    Moving,
    SprungSnare,
}

impl Form {
    fn of(obj: &Object) -> Option<Self> {
        if !obj.spawns_entity() {
            return None;
        }
        if obj.has_body() {
            return Some(if obj.kind == Kind::Snare && obj.opened {
                Self::SprungSnare
            } else {
                Self::Moving
            });
        }
        (obj.anchored_storage()
            || obj.anchored_turret()
            || matches!(obj.kind, Kind::Training | Kind::Door)
            || obj.kind == Kind::Platform && obj.enabled)
            .then_some(Self::Fixed)
    }
}

impl RoomMotion {
    // A removed collider can leave a resting stack without an impulse.
    // Let Avian recheck the remaining contacts once, even in a quiet room.
    pub(super) fn remove_body(&mut self, index: usize) {
        self.resting.remove(&index);
        self.boxes.remove(&index);
        self.support_lost = true;
    }

    pub(super) fn terrain_changed(&self, room: &Room) -> bool {
        self.revision.is_some_and(|rev| rev != room.sight.revision)
    }

    fn bodies_changed(&self, room: &Room) -> bool {
        self.support_lost
            || !self.boxes.is_empty()
            || self.projectiles.iter().any(|p| p.item.needs_solver())
            || self.terrain_changed(room)
            || room.water_in_motion()
    }

    // Endpoint waits and pickup delays keep time without owning a contact graph.
    pub(super) fn needs_step(&self, room: &Room, items: &[Drop]) -> bool {
        self.bodies_changed(room)
            || self
                .tracks
                .iter()
                .any(|(&i, (_, track))| track.active() && room.objects[i].path.is_some())
            || items.iter().any(Drop::needs_offscreen_step)
    }

    pub(super) fn needs_solver(&self, room: &Room, items: &[Drop], dt: f32) -> bool {
        self.bodies_changed(room)
            || self.tracks.iter().any(|(&i, (_, track))| {
                let obj = &room.objects[i];
                obj.kind == Kind::Platform
                    && track.moves_this_step(dt)
                    && obj.path.is_some_and(|path| path.delta != [0., 0.])
                    && Form::of(obj).is_some()
            })
            || items.iter().any(Drop::in_motion)
    }

    fn advance_tracks(&mut self, room: &mut Room, dt: f32, mut scene: Option<&mut Scene>) {
        for (&i, (destination, track)) in &mut self.tracks {
            track.advance(room, i, destination, dt);
            if room.objects[i].kind == Kind::Platform
                && let Some(scene) = scene.as_deref_mut()
                && let Some(&(deck, _)) = scene.slots.get(&i)
            {
                let mut entity = scene.world.entity_mut(deck);
                let delta = *destination - entity.get::<Position>().unwrap().0;
                entity
                    .get_mut::<LinearVelocity>()
                    .unwrap()
                    .set_if_neq(LinearVelocity(delta / dt));
            }
        }
    }

    pub(super) fn recycle(&mut self, journey: &mut Journey) {
        let Some(mut scene) = self.scene.take() else {
            return;
        };
        if journey.land.idle_physics.is_none() {
            scene.clear();
            journey.land.idle_physics = Some(scene);
        }
    }
}

impl Scene {
    pub(super) fn collider(&self, index: usize, obj: &Object) -> Option<&Collider> {
        let &(entity, form) = self.slots.get(&index)?;
        if Form::of(obj)? != form {
            return None;
        }
        self.world.get::<Collider>(entity)
    }

    fn clear(&mut self) {
        let world = &mut self.world;
        // Despawn through hooks so Avian retires its broad-phase proxies,
        // constraints and contact graph before this schedule is borrowed again.
        let mut query = world
            .query_filtered::<Entity, (Or<(With<RigidBody>, With<toss::Toss>)>, Without<BarrelOf>)>(
            );
        let ids: Vec<_> = query.iter(world).collect();
        for id in ids {
            world.despawn(id);
        }
        world.flush();
        self.slots.clear();
        self.drops.clear();
        self.charges.clear();
        self.revision = None;
        self.walls = default();
    }

    fn new() -> Self {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin, crate::BodyPhysics))
            .insert_resource(Time::<Fixed>::from_hz(f64::from(crate::SIMULATION_HZ)))
            .insert_resource(Gravity(Vec2::NEG_Y * GRAVITY))
            .init_resource::<Messages<SpatialCue>>()
            .init_resource::<Messages<crate::breakable::WallHit>>()
            .add_systems(
                FixedUpdate,
                (
                    boxes::move_free,
                    loot::prepare_free,
                    toss::rigid::prepare,
                    overlap::reconcile,
                )
                    .chain(),
            )
            .add_systems(
                FixedPostUpdate,
                (
                    boxes::capture.before(PhysicsSystems::First),
                    (
                        boxes::contacts_free,
                        loot::finish_free,
                        toss::rigid::finish,
                        snapshot,
                    )
                        .chain()
                        .after(PhysicsSystems::Last),
                ),
            );
        boxes::install(&mut app);
        for label in [FixedUpdate.intern(), FixedPostUpdate.intern()] {
            app.edit_schedule(label, crate::serial_executor);
        }
        app.finish();
        app.cleanup();
        Self {
            world: std::mem::take(app.world_mut()),
            walls: default(),
            revision: None,
            slots: default(),
            drops: default(),
            charges: default(),
            profiles: default(),
        }
    }

    fn sync(
        &mut self,
        room: &Room,
        motion: &mut RoomMotion,
        drops: &mut [Drop],
        data: &crate::pip_data::PipData,
    ) {
        let world = &mut self.world;
        let first = self.revision.is_none();
        if first {
            spawn_static_terrain(&mut world.commands(), room);
        }
        if self.revision != Some(room.sight.revision) {
            self.walls.rebuild(room, &mut world.commands());
            self.revision = Some(room.sight.revision);
        }
        let mut positions = None;
        for (i, obj) in room.objects.iter().enumerate() {
            let form = Form::of(obj);
            if let Some(&(e, cached)) = self.slots.get(&i)
                && Some(cached) == form
            {
                let mut entity = world.entity_mut(e);
                if obj.kind == Kind::Door {
                    if obj.opened {
                        entity.insert_if_new(ColliderDisabled);
                    } else if entity.contains::<ColliderDisabled>() {
                        entity.remove::<ColliderDisabled>();
                    }
                } else if let Some((v, w, fall)) = motion.boxes.remove(&i) {
                    // A blast or collision with an actor can change velocity between steps.
                    entity
                        .get_mut::<Position>()
                        .unwrap()
                        .set_if_neq(Position(obj.center.into()));
                    entity.get_mut::<LinearVelocity>().unwrap().set_if_neq(v);
                    entity.get_mut::<AngularVelocity>().unwrap().set_if_neq(w);
                    *entity.get_mut::<Falling>().unwrap() = fall;
                }
                continue;
            }
            if let Some((e, _)) = self.slots.remove(&i) {
                world.despawn(e);
            }
            let Some(form) = form else { continue };
            let center = positions.get_or_insert_with(|| boxes::rest_positions(room, motion))[i];
            let mut commands = world.commands();
            let mut entity = commands.spawn((Prop(i), Position(center)));
            if obj.kind == Kind::Platform {
                entity.insert(Layer::moving_ledge(Collider::rectangle(
                    obj.size[0],
                    obj.size[1],
                )));
            } else {
                attach_body(&mut entity, room, i, center, motion);
            }
            self.slots.insert(i, (entity.id(), form));
        }
        if positions.is_some() {
            // A replaced collider may still overlap a cached body.
            if !first {
                for (&i, &(id, _)) in &self.slots {
                    motion.contacts.register(i, id);
                }
            }
            motion.contacts.restore(&mut world.commands());
        }
        motion.boxes.clear();
        // Only placed charges participate in contacts. Keep their solver
        // entities across steps even when other projectiles leave the list.
        let mut count = 0;
        for shot in motion.projectiles.iter().filter(|p| p.item.placed()) {
            if let Some(slot) = self.charges.get_mut(count) {
                let mut cached = world.get_mut::<toss::Toss>(*slot).unwrap();
                if cached.id == shot.item.id {
                    cached.clone_from(&shot.item);
                } else {
                    world.despawn(*slot);
                    *slot = world.spawn(shot.item.clone()).id();
                }
            } else {
                self.charges.push(world.spawn(shot.item.clone()).id());
            }
            count += 1;
        }
        for entity in self.charges.drain(count..) {
            world.despawn(entity);
        }
        for e in self.drops.drain(drops.len().min(self.drops.len())..) {
            world.despawn(e);
        }
        for (i, item) in drops.iter_mut().enumerate() {
            if let Some(&e) = self.drops.get(i) {
                let mut old = world.get_mut::<Drop>(e).unwrap();
                if old.stack == item.stack
                    && old.id == item.id
                    && old.variant == item.variant
                    && old.feet == item.feet
                    && old.rotation == item.rotation
                {
                    if old.velocity == item.velocity
                        && old.angular_velocity == item.angular_velocity
                        && old.grounded == item.grounded
                    {
                        continue;
                    }
                    // A blast can change the approach and lift the pickup
                    // before this step's drag and landing sound are sampled.
                    old.read_motion(item);
                    world
                        .get_mut::<LinearVelocity>(e)
                        .unwrap()
                        .set_if_neq(LinearVelocity(item.velocity));
                    world
                        .get_mut::<AngularVelocity>(e)
                        .unwrap()
                        .set_if_neq(AngularVelocity(item.angular_velocity));
                    continue;
                }
                world.despawn(e);
            }
            if item.stack == 0 {
                item.prepare_body(&mut self.profiles, Some(data), Some(room));
            }
            let body = (loot::body(item), item.clone());
            let id = if item.in_motion() {
                world.spawn(body)
            } else {
                world.spawn((body, item.rest_pose()))
            }
            .id();
            if i == self.drops.len() {
                self.drops.push(id)
            } else {
                self.drops[i] = id
            }
        }
        world.flush();
    }
}

#[derive(QueryData)]
#[query_data(mutable)]
pub(super) struct Body {
    rotation: &'static Rotation,
    velocity: &'static LinearVelocity,
    spin: &'static AngularVelocity,
    fall: &'static mut Falling,
    sleeping: Has<Sleeping>,
    contacts: overlap::ContactState<'static>,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Contacts<'w, 's> {
    supports: boxes::rest::Surfaces<'w, 's>,
    pub(super) props: Query<'w, 's, &'static Prop>,
}

pub(super) struct Departure {
    pub held: bool,
    pub impulse: bool,
}

impl Contacts<'_, '_> {
    pub(super) fn capture(
        &self,
        motion: &mut RoomMotion,
        obj: &Object,
        active: &ActivePropItem,
        body: BodyItem,
        departure: Option<Departure>,
    ) {
        let i = active.prop.0;
        let fall = body.fall.into_inner();
        let mut spin = *body.spin;
        let (released, wake) = if let Some(Departure { held, impulse }) = departure {
            // Rider loads, a telekinetic turn and pre-contact samples
            // belong to the old world. Keep the throw and impact timers.
            if fall.turning {
                spin = default();
                fall.turning = false;
            }
            fall.grounded &= !held;
            fall.placing &= !held;
            fall.riders = default();
            fall.touching_players.clear();
            fall.approach = Vec2::ZERO;
            fall.approach_spin = 0.;
            (held, held || impulse)
        } else {
            (false, false)
        };
        motion
            .contacts
            .capture(i, body.contacts, fall, released, |peer| {
                self.props.get(peer).ok().map(|other| other.0)
            });
        // A stationary lift must fall on release. A last-moment fracture
        // can also kick a body before the solver has removed Sleeping.
        if wake || !settled(fall, body.sleeping, obj, body.velocity.0, spin.0) {
            motion.resting.remove(&i);
            motion
                .boxes
                .insert(i, (*body.velocity, spin, std::mem::take(fall)));
        } else if !body.sleeping || !motion.resting.contains_key(&i) {
            let pose = boxes::rest::Pose(*active.position, *body.rotation);
            motion
                .resting
                .insert(i, (pose, self.supports.loaded(active.entity)));
        }
    }
}

fn snapshot(
    mut room: ResMut<Room>,
    mut motion: ResMut<RoomMotion>,
    contacts: Contacts,
    mut bodies: Query<(ActiveProp, Body)>,
) {
    motion.contacts.clear();
    for (active, body) in &mut bodies {
        let obj = &mut room.objects[active.prop.0];
        obj.remember_position(active.position.0.into());
        obj.angle = body.rotation.as_radians();
        obj.raised_rank = active.depth.map(|d| d.0);
        contacts.capture(&mut motion, obj, &active, body, None);
    }
}

pub(super) fn advance(
    journey: &mut Journey,
    key: RoomKey,
    motion: &mut RoomMotion,
    dt: f32,
    ear: Option<&offscreen::Earshot>,
    sounds: &mut Vec<SpatialCue>,
    data: &crate::pip_data::PipData,
) {
    if dt <= 0. {
        return;
    }
    let room = journey.land.region.rooms.get_mut(&key).unwrap();
    let items = journey
        .land
        .drops
        .get_mut(&key)
        .map_or(&mut [][..], Vec::as_mut_slice);
    let simulate = motion.needs_solver(room, items, dt);
    motion.support_lost = false;
    motion.revision = Some(room.sight.revision);
    let mut scene = simulate.then(|| {
        let mut scene = motion.scene.take().unwrap_or_else(|| {
            let mut scene = journey
                .land
                .idle_physics
                .take()
                .unwrap_or_else(|| Box::new(Scene::new()));
            boxes::boundaries(&mut scene.world.commands(), room);
            scene
        });
        // Rebuild at the old endpoints so even the first tick after a wait
        // drives the deck and its cargo through the same step as a live room.
        scene.sync(room, motion, items, data);
        scene
    });
    motion.advance_tracks(room, dt, scene.as_deref_mut());
    let Some(mut scene) = scene else {
        motion.recycle(journey);
        return;
    };
    let world = &mut scene.world;
    let delta = Duration::from_secs_f32(dt);
    world.resource_mut::<Time>().advance_by(delta);
    world.resource_mut::<Time<Fixed>>().advance_by(delta);
    world.insert_resource(journey.land.region.rooms.remove(&key).unwrap());
    world.insert_resource(std::mem::take(motion));
    world.run_schedule(FixedUpdate);
    world.run_schedule(FixedPostUpdate);
    *motion = world.remove_resource::<RoomMotion>().unwrap();
    let mut room = world.remove_resource::<Room>().unwrap();
    for hit in world
        .resource_mut::<Messages<crate::breakable::WallHit>>()
        .drain()
    {
        motion.hit_wall(&mut room, &hit);
    }
    journey.land.region.rooms.insert(key, room);
    for (shot, &entity) in motion
        .projectiles
        .iter_mut()
        .filter(|p| p.item.placed())
        .zip(&scene.charges)
    {
        if shot.item.rigid() {
            shot.item
                .clone_from(world.get::<toss::Toss>(entity).unwrap());
        }
    }
    for (item, &entity) in items.iter_mut().zip(&scene.drops) {
        item.read_motion(world.get::<Drop>(entity).unwrap());
    }
    for SpatialCue(Cue(id, gain), point) in world.resource_mut::<Messages<SpatialCue>>().drain() {
        if let Some(listener) = ear {
            listener.play(sounds, point, &id, gain);
        }
    }
    world.clear_trackers();
    motion.scene = Some(scene);
}
// Ignore solver drift below one source pixel per second only on a dry
// support. Even slow motion matters for falling and floating objects.
const DRIFT: f32 = 1. / TILE;

fn settled(
    fall: &Falling,
    sleeping: bool,
    obj: &crate::room::Object,
    velocity: Vec2,
    spin: f32,
) -> bool {
    !fall.launched
        && fall.through_ledges <= 0.
        && (sleeping
            || fall.grounded
                && !fall.wet
                && velocity.length_squared() <= DRIFT * DRIFT
                && spin.abs() * Vec2::from(obj.size).max_element() <= DRIFT
                && (!obj.severed()
                    || obj.actor.as_ref().unwrap().mount.unwrap().barrel_spin.abs() <= DRIFT))
}

#[test]
fn a_cached_pickup_uses_the_new_impulse_for_its_landing_sound() {
    use crate::room::LootSpec;
    let mut journey = Journey::default();
    let room = crate::creature::tests::arena();
    let data = crate::pip_data::PipData::default();
    let mut motion = RoomMotion::default();
    let mut scene = Box::new(Scene::new());
    let mut drop = Drop::spill(
        LootSpec {
            fall_sound: "fall_paper".into(),
            ..LootSpec::test_item("book", [0.5, 0.5])
        },
        vec2(2., 1.),
        &mut fastrand::Rng::with_seed(1),
    );
    drop.stack = 1;
    drop.grounded = true;
    drop.velocity = Vec2::ZERO;
    drop.angular_velocity = 0.;
    scene.sync(&room, &mut motion, std::slice::from_mut(&mut drop), &data);
    motion.scene = Some(scene);

    // A blast drives the stationary pickup into its support in one step.
    drop.grounded = false;
    drop.velocity = Vec2::NEG_Y * (10. * SPEED_UNIT);
    let key = [1, 0, 0];
    journey.land.region.rooms.insert(key, room);
    journey.land.drops.insert(key, vec![drop]);
    let active = crate::creature::tests::arena();
    let ear =
        offscreen::Earshot::between(&journey, Some(&active), key, (journey.scene.at, Vec2::ZERO));
    let mut sounds = Vec::new();
    let dt = 1. / crate::SIMULATION_HZ as f32;
    advance(
        &mut journey,
        key,
        &mut motion,
        dt,
        ear.as_ref(),
        &mut sounds,
        &data,
    );
    assert!(
        sounds
            .iter()
            .any(|SpatialCue(Cue(id, _), _)| id == "fall_paper")
    );
}

#[cfg(all(test, feature = "client"))]
fn woodbox(region: &Region) -> &Object {
    region
        .rooms
        .values()
        .flat_map(|r| &r.objects)
        .find(|obj| obj.id == "woodbox" && obj.has_body())
        .unwrap()
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled furniture"]
fn offscreen_throw_keeps_its_release_check_and_depth_across_solver_rebuilds() {
    use bevy::ecs::system::RunSystemOnce;

    let region: Region = crate::content::test_game().decode("region").unwrap();
    let wood = woodbox(&region);
    let mut room = crate::creature::tests::arena();
    for x in [3., 3.2] {
        let mut obj = wood.clone();
        obj.remember_position([x, 3.]);
        room.objects.push(obj);
    }
    let data = crate::pip_data::PipData::default();
    let mut motion = RoomMotion::default();
    let mut scene = Box::new(Scene::new());
    scene.sync(&room, &mut motion, &mut [], &data);
    // The throw ended in contacts_free. The next move_free would restore
    // normal collision layers, but the solver can be retired in between.
    for &(entity, _) in scene.slots.values() {
        scene
            .world
            .entity_mut(entity)
            .remove::<overlap::CheckOverlap>();
    }
    let thrown = scene.slots[&0].0;
    scene
        .world
        .entity_mut(thrown)
        .insert(Layer::prop(false, true));
    scene.world.insert_resource(room);
    scene.world.insert_resource(motion);
    scene.world.run_system_once(snapshot).unwrap();

    let mut journey = Journey::default();
    let key = [1, 0, 0];
    journey
        .land
        .region
        .rooms
        .insert(key, scene.world.remove_resource::<Room>().unwrap());
    let mut motion = scene.world.remove_resource::<RoomMotion>().unwrap();
    motion.scene = Some(scene);
    motion.recycle(&mut journey);
    advance(
        &mut journey,
        key,
        &mut motion,
        1. / crate::SIMULATION_HZ as f32,
        None,
        &mut Vec::new(),
        &data,
    );
    let scene = motion.scene.as_ref().unwrap();
    let thrown = scene.slots[&0].0;
    let pairs = scene
        .world
        .get::<crate::physics::Separating>(thrown)
        .unwrap();
    assert_eq!(pairs.0, [scene.slots[&1].0]);
    assert_eq!(
        journey.land.region.rooms[&key].objects[0].raised_rank,
        Some(0)
    );
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled furniture and trap profiles"]
fn breaking_a_snare_releases_its_resting_load_offscreen() {
    let region: Region = crate::content::test_game().decode("region").unwrap();
    let mut trap = region.encounters["mtrap"].clone();
    trap.enabled = true;
    trap.hp = 35.;
    trap.remember_position([2., 1.25]);
    let mut wood = woodbox(&region).clone();
    let floor = 1. + wood.size[1] * 0.5;
    wood.remember_position([2., floor + 5. / TILE]);
    let mut room = crate::creature::tests::arena();
    room.objects = vec![trap, wood];
    let key = [-1, 0, 0];
    let (mut world, ..) = strike::mortal_target();
    let mut journey = world.resource_mut::<Journey>();
    journey.land.region.rooms.insert(key, room);
    let (_, old) = journey.land.wake_room(key);
    old.motion.boxes.insert(1, Falling::placed());
    let mut schedule = offscreen::test_schedule(&mut world);
    for _ in 0..crate::SIMULATION_HZ {
        schedule.run(&mut world);
    }
    let mut journey = world.resource_mut::<Journey>();
    let y = journey.land.region.rooms[&key].objects[1].center[1];
    assert!(y > floor + 4. / TILE && journey.land.rooms[&key].motion.scene.is_none());

    // Neither recoil nor a second moving body can wake this room.
    let shot = crate::creature::ResidentRound {
        wound: None,
        damage: 200.,
        kind: 0,
        direction: Vec2::X,
        knock: 0.,
        effects: HitEffects::plain().rival(),
    };
    journey.land.resident_impact(key, 0, shot, None);
    schedule.run(&mut world);
    let objects = &world.resource::<Journey>().land.region.rooms[&key].objects;
    assert!(objects[0].broken);
    assert!(objects[1].center[1] < y);
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled trap and turret profiles"]
fn cached_shapes_follow_detachment_and_snare_recoil_without_reviving_broken_jaws() {
    use crate::{content::LIBRARIES, creature::CreatureData, pip_data::PipData};
    let mut room = crate::creature::tests::arena();
    let mut mount = LIBRARIES["random_plant"].encounters["turret0"].clone();
    mount.enabled = true;
    mount.center = [4., 4.];
    room.objects.push(mount);
    let (mut world, ..) = strike::mortal_target();
    let mut old = ResidentsAtRest::default();
    for (x, hp) in [(2., 70.), (6., 35.)] {
        let mut trap = LIBRARIES["random_sewer"].encounters["mtrap"].clone();
        trap.remember_position([x, 3.]);
        trap.enabled = true;
        trap.hp = hp;
        let index = room.objects.len();
        old.motion.sensors.entry(index).or_default();
        let mut victim = LIBRARIES["random_mbase"].encounters["raider9"].clone();
        victim.enabled = true;
        victim.hp = 200.;
        victim.center = trap.center;
        let mut unit =
            SleepingCreature::new(&room, &victim, world.resource::<CreatureData>(), false);
        unit.position = Position(trap.center.into());
        unit.brain = Brain::default();
        unit.brain.telekinetic_blast(Vec2::X * 3., 0, None);
        old.creatures.insert(index + 1, unit);
        room.objects.extend([trap, victim]);
    }
    let mut scene = Scene::new();
    let dt = 1. / crate::SIMULATION_HZ as f32;
    let data = world.resource::<PipData>();
    scene.sync(&room, &mut old.motion, &mut [], data);
    let fixed = scene.slots[&0].0;
    assert_eq!(
        scene.world.get::<RigidBody>(fixed),
        Some(&RigidBody::Static)
    );
    room.objects[0].detach_turret();
    scene.sync(&room, &mut old.motion, &mut [], data);
    assert!(scene.world.get_entity(fixed).is_err());
    assert!(scene.world.get::<Falling>(scene.slots[&0].0).is_some());
    old.motion.scene = Some(Box::new(scene));
    let key = [-1, 0, 0];
    let mut journey = world.resource_mut::<Journey>();
    journey.land.rooms.insert(key, old);
    journey.land.region.rooms.insert(key, room);
    journey.land.schedule.touch(key);
    world.init_resource::<Messages<ItemTaken>>();
    world.init_resource::<Messages<CameraImpulse>>();
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(Duration::from_secs_f32(dt));
    let mut schedule = Schedule::default();
    schedule.add_systems(offscreen::step);
    schedule.run(&mut world);
    let journey = world.resource::<Journey>();
    let motion = &journey.land.rooms[&key].motion;
    let scene = motion.scene.as_ref().unwrap();
    let jaws = &journey.land.region.rooms[&key].objects[1];
    assert!(jaws.opened && jaws.hp == 35.);
    let id = scene.slots[&1].0;
    assert!(scene.world.get::<LinearVelocity>(id).unwrap().x > 0.);
    assert_eq!(
        scene
            .world
            .get::<Collider>(id)
            .unwrap()
            .shape()
            .compute_local_aabb(),
        jaws.furniture_collider().shape().compute_local_aabb()
    );
    assert!(!scene.slots.contains_key(&3) && !motion.boxes.contains_key(&3));
}
