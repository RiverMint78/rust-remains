//! Authored overlaps and carry releases protect only the intersecting
//! pairs, until their first separation. New contacts still collide.
use super::*;
use crate::physics::Separating;
use avian2d::collision::collider::contact_query::contact;

#[derive(Component, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum CheckOverlap {
    // Loading a room must never promote a trap or furniture over its neighbors.
    Placement,
    Release,
}

pub(super) type ContactState<'a> = (
    &'a CollisionLayers,
    Option<&'a CheckOverlap>,
    Option<&'a Separating>,
);

/// A return to a simulated room must not infer new pass-through pairs from
/// solver penetration. Keep only local slots while the room is dormant.
#[derive(Default)]
pub(super) struct RoomContacts {
    // None means the body has already passed its placement check.
    pending: Vec<Option<CheckOverlap>>,
    exceptions: Vec<(usize, usize)>,
    // Allocated only during re-entry, when there are exceptions to restore.
    spawned: Vec<Entity>,
}

impl RoomContacts {
    pub(super) fn clear(&mut self) {
        self.pending.clear();
        self.exceptions.clear();
        self.spawned.clear();
    }

    pub(super) fn capture(
        &mut self,
        index: usize,
        (layers, pending, pairs): ContactState<'_>,
        fall: &Falling,
        held: bool,
        slot: impl Fn(Entity) -> Option<usize>,
    ) {
        if let Some(pairs) = pairs {
            for &entity in &pairs.0 {
                if let Some(other) = slot(entity) {
                    self.exceptions.push((index, other));
                }
            }
        }
        // Impact ends a throw one step before the collision mask changes.
        // A rebuilt body already has the normal mask, so carry the check.
        let pending = if held || fall.resumes_collisions(layers) {
            Some(CheckOverlap::Release)
        } else {
            pending.copied()
        };
        if index >= self.pending.len() {
            if pending == Some(CheckOverlap::Placement) {
                return;
            }
            self.pending
                .resize(index + 1, Some(CheckOverlap::Placement));
        }
        self.pending[index] = pending;
    }

    pub(super) fn place(&mut self, index: usize, entity: &mut bevy::ecs::system::EntityCommands) {
        if let Some(check) = self
            .pending
            .get(index)
            .copied()
            .unwrap_or(Some(CheckOverlap::Placement))
        {
            entity.insert(check);
            return;
        }
        self.register(index, entity.id());
    }

    pub(super) fn register(&mut self, index: usize, entity: Entity) {
        if !self.exceptions.is_empty() {
            if self.spawned.len() <= index {
                self.spawned.resize(index + 1, Entity::PLACEHOLDER);
            }
            self.spawned[index] = entity;
        }
    }

    pub(super) fn restore(&self, commands: &mut Commands) {
        // Both snapshots visit one moving body and all its peers together.
        // Keep that body as owner even when a fixed peer spawns later.
        let resolve = |index: usize| {
            self.spawned
                .get(index)
                .copied()
                .filter(|&e| e != Entity::PLACEHOLDER)
        };
        for group in self.exceptions.chunk_by(|a, b| a.0 == b.0) {
            if let Some(owner) = resolve(group[0].0) {
                let pairs: Vec<_> = group
                    .iter()
                    .filter_map(|&(_, peer)| resolve(peer))
                    .collect();
                if !pairs.is_empty() {
                    commands.entity(owner).insert(Separating(pairs));
                }
            }
        }
    }
}

/// Draw and pick raised objects in the same order. Compact ranks bound
/// precision costs even if two objects trade places indefinitely.
#[derive(Component, Clone)]
pub(crate) struct Depth(pub usize);

type Pending = Or<(With<CheckOverlap>, With<Separating>)>;
pub(super) fn active(pending: Query<(), Pending>) -> bool {
    !pending.is_empty()
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Bodies<'w, 's> {
    shapes: Shapes<'w, 's>,
    boxes: Query<
        'w,
        's,
        (Entity, &'static Prop),
        Or<(With<Falling>, With<boxes::training::Anchored>)>,
    >,
    drops: Query<'w, 's, Entity, With<Drop>>,
    config: Res<'w, NarrowPhaseConfig>,
}

type Pose<'a> = (&'a Collider, &'a Position, &'a Rotation);

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Shapes<'w, 's> {
    poses: Query<'w, 's, (Pose<'static>, Option<&'static GunBarrel>), Without<ColliderDisabled>>,
}

impl Shapes<'_, '_> {
    // The exception belongs to the prop, even when only its barrel intersects.
    fn parts(&self, entity: Entity) -> Option<impl Iterator<Item = Pose<'_>> + Clone> {
        let (body, barrel) = self.poses.get(entity).ok()?;
        let barrel = barrel.map(|b| self.poses.get(b.entity()).unwrap().0);
        Some(std::iter::once(body).chain(barrel))
    }

    pub(super) fn contains_point(&self, entity: Entity, point: Vec2) -> Option<bool> {
        Some(
            self.parts(entity)?
                .any(|(shape, pos, rot)| shape.contains_point(pos.0, *rot, point)),
        )
    }

    fn bounds(&self, entity: Entity) -> Option<ColliderAabb> {
        // Avian's component can still describe the last physics step when
        // a carried body is released, or be uninitialized during room entry.
        self.parts(entity)?
            .map(|(shape, pos, rot)| shape.aabb(pos.0, *rot, 0.))
            .reduce(ColliderAabb::merged)
    }

    fn overlap(&self, a: Entity, b: Entity, depth: f32) -> bool {
        let (Some(mut a), Some(b)) = (self.parts(a), self.parts(b)) else {
            return false;
        };
        // Use the actual silhouettes, with no speculative contact margin.
        a.any(|(ca, pa, ra)| {
            b.clone().any(|(cb, pb, rb)| {
                contact(ca, pa.0, *ra, cb, pb.0, *rb, 0.)
                    .is_ok_and(|hit| hit.is_some_and(|c| c.penetration > depth))
            })
        })
    }
}

type BoxBounds = (Entity, ColliderAabb, Option<(CheckOverlap, usize)>);

#[derive(Default)]
pub(super) struct Scratch {
    queue: Vec<(CheckOverlap, Option<usize>, Entity)>,
    boxes: Vec<BoxBounds>,
    drops: Vec<(Entity, ColliderAabb)>,
    order: Vec<(usize, Entity)>,
}

pub(super) fn reconcile(
    mut commands: Commands,
    bodies: Bodies,
    pending: Query<(Entity, &CheckOverlap)>,
    mut separating: Query<(Entity, &mut Separating)>,
    depths: Query<(Entity, &Depth)>,
    mut scratch: Local<Scratch>,
) {
    let shapes = &bodies.shapes;
    for (entity, mut pairs) in &mut separating {
        pairs.0.retain(|&other| shapes.overlap(entity, other, 0.));
        if pairs.0.is_empty() {
            commands.entity(entity).remove::<Separating>();
        }
    }
    if pending.is_empty() {
        return;
    }
    // Room activation can restore several overlapping bodies together.
    // The later box owns the exception. An actual release takes precedence
    // over a placement, independent of the ECS table and command order.
    let Scratch {
        queue,
        boxes,
        drops,
        order,
    } = &mut *scratch;
    queue.clear();
    queue.extend(
        pending
            .iter()
            .map(|(e, &reason)| (reason, bodies.boxes.get(e).ok().map(|(_, p)| p.0), e)),
    );
    queue.sort_unstable();
    boxes.clear();
    boxes.extend(bodies.boxes.iter().filter_map(|(e, p)| {
        let rank = pending.get(e).ok().map(|(_, &reason)| (reason, p.0));
        Some((e, shapes.bounds(e)?, rank))
    }));
    // Pending drops own their box pairs. Only a box being placed or
    // released needs to visit the pickups that were already in the room.
    drops.clear();
    if boxes.iter().any(|(_, _, rank)| rank.is_some()) {
        drops.extend(
            bodies
                .drops
                .iter()
                .filter(|&e| !pending.contains(e))
                .filter_map(|e| Some((e, shapes.bounds(e)?))),
        );
    }
    order.clear();
    order.extend(depths.iter().map(|(e, d)| (d.0, e)));
    order.sort_unstable();
    // A restored resting stack can have a small positive penetration from
    // the solver. Exempting that pair makes the upper box fall through its
    // support. A deliberate release still protects every actual overlap.
    let tolerance = bodies.config.contact_tolerance;
    for &(reason, index, entity) in queue.iter() {
        let mut owner = commands.entity(entity);
        owner.remove::<CheckOverlap>();
        let Some(bounds) = shapes.bounds(entity) else {
            continue;
        };
        let depth = if reason == CheckOverlap::Placement {
            tolerance
        } else {
            0.
        };
        let mut pairs = Vec::new();
        for &(other, other_bounds, rank) in boxes.iter() {
            if other == entity
                || !bounds.intersects(&other_bounds)
                || index.is_some_and(|i| rank.is_some_and(|next| next > (reason, i)))
            {
                continue;
            }
            if shapes.overlap(entity, other, depth) {
                pairs.push(other);
            }
        }
        // Pickups have a separate draw order above crates. They only need
        // contact exceptions with boxes, never with other pickups.
        if let Some(index) = index {
            if reason == CheckOverlap::Release && !pairs.is_empty() {
                order.retain(|&(_, e)| e != entity);
                order.push((index, entity));
            }
            for &(other, other_bounds) in drops.iter() {
                if bounds.intersects(&other_bounds) && shapes.overlap(entity, other, depth) {
                    pairs.push(other);
                }
            }
        }
        if !pairs.is_empty() {
            owner.insert(Separating(pairs));
        }
    }
    for (i, &(_, e)) in order.iter().enumerate() {
        if !depths.get(e).is_ok_and(|(_, d)| d.0 == i) {
            commands.entity(e).insert(Depth(i));
        }
    }
}

#[test]
#[ignore = "uses the sewer workshop and its snare placement"]
fn overlap_placed_trap_keeps_its_layer_and_only_ignores_the_first_intersection() {
    use bevy::ecs::system::RunSystemOnce;

    let sewer = &crate::content::LIBRARIES["random_sewer"];
    let mut room = sewer
        .templates
        .iter()
        .find(|t| t.name == "двери")
        .unwrap()
        .room
        .clone();
    let station = room
        .objects
        .iter()
        .find(|o| o.kind == Kind::Station)
        .unwrap()
        .clone();
    // The second square of this two-tile station has a lov marker that
    // can become a snare. Both bodies have the same bottom plane.
    let mut trap = sewer.encounters["mtrap"].clone();
    trap.center = [
        station.center[0] + 0.5,
        station.center[1] + (trap.size[1] - station.size[1]) * 0.5,
    ];
    room.objects = vec![station, trap];
    let mut world = World::new();
    world.init_resource::<NarrowPhaseConfig>();
    spawn_environment(&mut world.commands(), &room, &Default::default(), default());
    world.flush();
    let mut entities = [Entity::PLACEHOLDER; 2];
    for (entity, prop) in world.query::<(Entity, &Prop)>().iter(&world) {
        entities[prop.0] = entity;
    }
    let [bench, snare] = entities;
    world.run_system_once(reconcile).unwrap();
    assert_eq!(world.get::<Separating>(snare).unwrap().0, [bench]);
    assert!(entities.iter().all(|&e| world.get::<Depth>(e).is_none()));
    let start = world.get::<Position>(snare).unwrap().0;
    world.get_mut::<Position>(snare).unwrap().x += 2.;
    world.run_system_once(reconcile).unwrap();
    world.get_mut::<Position>(snare).unwrap().0 = start;
    world.run_system_once(reconcile).unwrap();
    assert!(
        entities
            .iter()
            .all(|&e| world.get::<Separating>(e).is_none())
    );
}

#[test]
fn overlap_only_the_released_pair_can_pass_until_separation() {
    use bevy::ecs::system::RunSystemOnce;
    let mut app = crate::physics::test_app();
    app.insert_resource(Gravity(Vec2::ZERO));
    app.finish();
    app.cleanup();
    let world = app.world_mut();
    let [a, b, c] = [0, 1, 2].map(|i| {
        world
            .spawn((
                Prop(i),
                Position::from_xy([0., 0.2, 1.4][i], 0.),
                Rotation::default(),
                Layer::movable(Collider::rectangle(1., 1.)),
                Falling::default(),
            ))
            .id()
    });
    world.entity_mut(a).insert(CheckOverlap::Release);
    world.run_system_once(reconcile).unwrap();
    assert_eq!(world.get::<Separating>(a).unwrap().0, [b]);
    assert_eq!(world.get::<Depth>(a).unwrap().0, 0);
    assert!(world.get::<Depth>(b).is_none());
    for _ in 0..5 {
        app.update();
    }
    let world = app.world_mut();
    assert!(world.get::<Position>(a).unwrap().x.abs() < 1e-4);
    // No blanket exemption against a third crate.
    world.get_mut::<Position>(c).unwrap().x = -0.8;
    for _ in 0..5 {
        app.update();
    }
    let world = app.world_mut();
    assert!(world.get::<Position>(a).unwrap().x > 0.01);
    world.get_mut::<Position>(a).unwrap().x = -3.;
    world.run_system_once(reconcile).unwrap();
    assert!(world.get::<Separating>(a).is_none());
    world.entity_mut(a).insert(CheckOverlap::Release);
    world.run_system_once(reconcile).unwrap();
    assert_eq!(world.get::<Depth>(a).unwrap().0, 0);
    let world = app.world_mut();
    world.get_mut::<Position>(a).unwrap().x = 0.5;
    for _ in 0..5 {
        app.update();
    }
    assert!(app.world().get::<Position>(a).unwrap().x > 0.55);
}

#[test]
fn overlap_between_barrels_keeps_one_exception_on_the_mounts() {
    use bevy::ecs::system::RunSystemOnce;
    let mut app = crate::physics::test_app();
    app.insert_resource(Gravity(Vec2::ZERO));
    app.finish();
    app.cleanup();
    let world = app.world_mut();
    let [(a, tip), (b, _)] = [0, 1].map(|i| {
        let side = [-1., 1.][i];
        let part = |x| {
            (
                Position::from_xy(x, 0.),
                Rotation::IDENTITY,
                Layer::movable(Collider::rectangle(0.5, 0.5)),
            )
        };
        let mount = world.spawn((Prop(i), Falling::default(), part(side))).id();
        let barrel = world.spawn((BarrelOf(mount), part(side * 0.2))).id();
        (mount, barrel)
    });
    world.entity_mut(a).insert(CheckOverlap::Release);
    world.run_system_once(reconcile).unwrap();
    assert_eq!(world.get::<Separating>(a).unwrap().0, [b]);
    for _ in 0..5 {
        app.update();
    }
    let world = app.world_mut();
    assert!((world.get::<Position>(tip).unwrap().x + 0.2).abs() < 1e-4);
    world.get_mut::<Position>(tip).unwrap().y = 1.;
    world.run_system_once(reconcile).unwrap();
    assert!(world.get::<Separating>(a).is_none());
}

#[test]
fn room_reentry_preserves_exceptions_without_exempting_a_compressed_stack() {
    use bevy::ecs::system::RunSystemOnce;
    let mut world = World::new();
    world.init_resource::<NarrowPhaseConfig>();
    // The first three bodies have already had their placements resolved.
    // Only the third one was deliberately released inside the base.
    let mut contacts = RoomContacts {
        pending: vec![None; 3],
        exceptions: vec![(2, 0), (2, 4)],
        ..default()
    };
    let [base, top, released, fresh] = [0, 1, 2, 3].map(|index| {
        let id = world
            .spawn((
                Prop(index),
                Position::from_xy(0., [0., 0.95, -0.25, 0.][index]),
                Rotation::IDENTITY,
                Collider::rectangle(1., 1.),
                Falling::default(),
            ))
            .id();
        contacts.place(index, &mut world.commands().entity(id));
        id
    });
    let anchor = world
        .spawn((
            Position::default(),
            Rotation::IDENTITY,
            Collider::rectangle(1., 1.),
        ))
        .id();
    contacts.register(4, anchor);
    contacts.restore(&mut world.commands());
    world.flush();
    world.run_system_once(reconcile).unwrap();
    assert!(world.get::<Separating>(base).is_none());
    assert!(world.get::<Separating>(top).is_none());
    assert_eq!(
        world.get::<Separating>(released).unwrap().0,
        vec![base, anchor]
    );
    assert!(world.get::<Separating>(anchor).is_none());
    assert!(world.get::<Separating>(fresh).unwrap().0.contains(&base));
    world.get_mut::<Position>(released).unwrap().x = 3.;
    world.run_system_once(reconcile).unwrap();
    assert!(world.get::<Separating>(released).is_none());
}

#[test]
fn room_drop_rebuild_keeps_rotated_contacts_and_batch_order() {
    use crate::room::LootSpec;
    use bevy::ecs::system::RunSystemOnce;

    let mut world = World::new();
    world.init_resource::<NarrowPhaseConfig>();
    world.add_observer(loot::stack_drop);
    let crate_id = world
        .spawn((
            Prop(0),
            Position(Vec2::ZERO),
            Rotation::radians(std::f32::consts::FRAC_PI_4),
            Layer::movable(Collider::rectangle(4., 0.5)),
            Falling::default(),
            CheckOverlap::Placement,
        ))
        .id();
    let mut rng = fastrand::Rng::with_seed(19);
    // The second drop is outside the unrotated rectangle. The third is
    // inside the rotated AABB but outside the actual diagonal silhouette.
    let items = [
        vec2(0., -0.13),
        vec2(1., 0.87),
        vec2(-1., 0.87),
        vec2(6., 0.87),
    ]
    .map(|feet| {
        let mut drop = Drop::discarded(LootSpec::test_item("book", [0.2, 0.2]), feet, &mut rng);
        drop.rotation = Rotation::radians(0.6);
        drop
    });
    world.commands().spawn_batch(items);
    world.flush();
    world.run_system_once(reconcile).unwrap();
    let mut drops: Vec<_> = world
        .query::<(Entity, &Drop)>()
        .iter(&world)
        .map(|(e, d)| (d.stack, e, d.feet.x))
        .collect();
    drops.sort_unstable_by_key(|d| d.0);
    assert_eq!(drops.len(), 4);
    for ((_, entity, x), expected) in drops.into_iter().zip([0., 1., -1., 6.]) {
        assert_eq!(x, expected);
        let pair = world.get::<Separating>(entity);
        if x == 0. || x == 1. {
            assert_eq!(pair.unwrap().0, [crate_id]);
        } else {
            assert!(pair.is_none());
        }
    }
    assert!(world.get::<Separating>(crate_id).is_none());
}

#[test]
#[ignore = "requires compiled camp"]
fn camp_furniture_remains_at_rest() {
    use bevy::ecs::system::RunSystemOnce;

    let mut app = crate::physics::test_app();
    app.finish();
    app.cleanup();

    let region = crate::content::test_land(Journey::HOME);
    let room = region
        .rooms
        .values()
        .find(|r| r.objects.iter().any(|o| o.id == "table3") && r.base && r.region == "rbl")
        .unwrap();
    app.add_systems(FixedFirst, crate::breakable::enter);
    let positions = boxes::rest_positions(room, &default());
    let mut tracked = vec![];
    let world = app.world_mut();
    {
        let mut commands = world.commands();
        spawn_static_terrain(&mut commands, room);
        // The previous map has a wall intersecting both work surfaces.
        let mut prior = room.clone();
        for y in 1..4 {
            for x in 8..11 {
                let t = &mut prior.tiles[(y * room.columns + x) as usize];
                t.solid = true;
                t.hp = 100.;
            }
        }
        let mut walls = crate::breakable::Walls::default();
        walls.rebuild(&prior, &mut commands);
        commands.insert_resource(walls);
        commands.insert_resource(room.clone());
        for (index, obj) in room
            .objects
            .iter()
            .enumerate()
            .filter(|(_, o)| o.has_body())
        {
            let mut e = commands.spawn((
                Prop(index),
                Position(positions[index]),
                CheckOverlap::Placement,
            ));
            spawn_prop_physics(&mut e, obj, None, Rotation::IDENTITY);
            if matches!(obj.id.as_str(), "table3" | "himlab" | "trash") {
                tracked.push((e.id(), index));
            }
        }
    }
    world.flush();
    world.run_system_once(reconcile).unwrap();
    for _ in 0..crate::SIMULATION_HZ * 2 {
        app.update();
    }
    assert!(tracked.len() >= 2);
    let mut max: f32 = 0.;
    for (e, i) in tracked {
        let end = app.world().get::<Position>(e).unwrap().0;
        let start = positions[i];
        max = max.max(end.distance(start));
    }
    assert!(max < 1. / TILE, "camp drift {max}");
}
