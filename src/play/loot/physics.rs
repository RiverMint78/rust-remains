//! Avian owns the live pose. Drop keeps the same projected bottom and
//! velocity for selection, pickups, room changes and save snapshots.
use super::*;

fn immersion(item: &Drop, room: &Room, center: Vec2) -> f32 {
    let outline = item.shape.as_ref().map(|s| (s.vertices.as_slice(), s.area));
    boxes::pickup_immersion(room, center, item.size, item.rotation, outline)
}

pub(in crate::play) fn body(
    item: &Drop,
) -> impl Bundle<Effect: bevy::ecs::bundle::NoBundleEffect> + use<> {
    let (collider, area) = item.shape.as_ref().map_or_else(
        || {
            (
                Collider::rectangle(item.size.x, item.size.y),
                item.size.x * item.size.y,
            )
        },
        |s| (s.collider.clone(), s.area),
    );
    (
        RigidBody::Dynamic,
        Layer::Pickup.layers(),
        Layer::LOOSE_CCD,
        ActiveCollisionHooks::MODIFY_CONTACTS,
        collider,
        ColliderDensity(item.mass / area),
        // Loot.run settles on impact. Off-center impulses can still tip it.
        Restitution::ZERO,
        Position(item.center()),
        item.rotation,
        LinearVelocity(item.velocity),
        AngularVelocity(item.angular_velocity),
        GravityScale(1.),
        LinearDamping(0.),
        AngularDamping(0.),
        // A newly ejected item can start inside its source container.
        overlap::CheckOverlap::Placement,
    )
}

#[derive(QueryData)]
#[query_data(mutable)]
pub(in crate::play) struct Pickup {
    entity: Entity,
    item: &'static mut Drop,
    position: &'static mut Position,
    rotation: &'static Rotation,
    velocity: &'static mut LinearVelocity,
    spin: &'static mut AngularVelocity,
    layers: &'static CollisionLayers,
    gravity: &'static mut GravityScale,
    damping: &'static mut LinearDamping,
    spin_drag: &'static mut AngularDamping,
    sleeping: Has<Sleeping>,
}

pub(in crate::play) fn prepare(
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    room: Res<Room>,
    players: Query<(&Focus, LiftAim)>,
    mut pickups: Query<Pickup>,
) {
    let frames = time.delta_secs() * REFERENCE_HZ;
    let free = Layer::Pickup.layers();
    let grips = players
        .iter()
        .filter_map(|(focus, aim)| Some((focus.carried?, focus, aim.point())))
        .collect::<smallvec::SmallVec<[_; 2]>>();
    for mut body in &mut pickups {
        let item = &mut body.item;
        let grip = grips.iter().find(|(id, ..)| *id == body.entity);
        let held = grip.is_some();
        let attracted = item.attraction > 0.;
        let guided = held || attracted;
        if body.sleeping && !guided && *body.layers == free {
            continue;
        }
        let layers = if guided { Layer::held_pickup() } else { free };
        if *body.layers != layers {
            let mut entity = commands.entity(body.entity);
            entity.insert(layers);
            if guided {
                entity.remove::<(overlap::CheckOverlap, crate::physics::Separating)>();
            } else {
                entity.insert(overlap::CheckOverlap::Release);
            }
        }
        let wet = immersion(item, &room, body.position.0);
        if guided {
            item.grounded = false;
        }
        let mut velocity = body.velocity.0;
        if let Some((_, focus, aim)) = grip {
            let at = body.position.0;
            let drag = 0.8 + (0.7 - 0.8) * wet;
            let limit = vec2(room.columns as f32, room.rows as f32);
            let centers = Drop::center_limits(item.limits(), limit);
            focus
                .guide
                .carry_within(&mut velocity, at, aim.unwrap_or(at), centers, frames, drag);
            body.spin.0 = focus.turn_rate(body.entity);
        } else if attracted {
            // Inventory attraction requests a velocity before this system.
            velocity = item.velocity;
        }
        if body.velocity.0 != velocity {
            body.velocity.0 = velocity;
        }
        body.forces(time.delta_secs(), wet, guided, held);
    }
}

pub(in crate::play) fn prepare_free(
    time: Res<Time<Fixed>>,
    room: Res<Room>,
    mut pickups: Query<Pickup>,
) {
    let dt = time.delta_secs();
    for mut body in &mut pickups {
        if !body.sleeping {
            let wet = immersion(&body.item, &room, body.position.0);
            body.forces(dt, wet, false, false);
        }
    }
}

impl PickupItem<'_, '_> {
    fn forces(&mut self, dt: f32, wet: f32, guided: bool, held: bool) {
        let gravity = if guided {
            0.
        } else {
            boxes::fall_gravity(self.velocity.y, dt)
        };
        if self.gravity.0 != gravity {
            self.gravity.0 = gravity;
        }
        // Loot.step gives loose items drag but no lift. Carry already
        // includes the same wet retention when fully submerged.
        let damping = if wet > 0. && !held {
            -(1. + (0.7 - 1.) * wet).ln() * REFERENCE_HZ
        } else {
            0.
        };
        if self.damping.0 != damping {
            self.damping.0 = damping;
        }
        let rolling = boxes::rolling_drag(damping, self.item.grounded);
        if self.spin_drag.0 != rolling {
            self.spin_drag.0 = rolling;
        }
    }
}

pub(in crate::play) fn finish(
    mut commands: Commands,
    room: Res<Room>,
    players: Query<&Focus>,
    contacts: Collisions,
    mut pickups: Query<Pickup>,
    mut sounds: MessageWriter<SpatialCue>,
    mut motion: MessageWriter<MotionEvent>,
) {
    let grips = crate::play::Focus::held_entities(players);
    for mut body in &mut pickups {
        if body.sleeping && !body.item.in_motion() {
            continue;
        }
        let free = body.item.attraction == 0. && !grips.contains(&body.entity);
        let splash = body.sync_pose(&room, &contacts, &mut sounds, free);
        let (feet, speed) = (body.item.feet, body.item.velocity);
        if body.item.limit_to_room(&room, free) {
            commands.entity(body.entity).insert(FellIntoPit);
            continue;
        }
        // Don't round-trip the solved center through feet on every frame:
        // even a tiny artificial change can keep a resting pickup awake.
        let correction = body.item.feet - feet;
        if correction != Vec2::ZERO {
            body.position.0 += correction;
        }
        if body.item.velocity != speed {
            body.velocity.0 = body.item.velocity;
        }
        if let Some(splash) = splash {
            motion.write(splash);
        }
    }
}

#[derive(Component)]
pub(in crate::play) struct FellIntoPit;

pub(in crate::play) fn pit_receipts(
    mut commands: Commands,
    mut receipts: Receipts,
    (data, catalog, mut rolls): (Res<PipData>, Res<Catalog>, ResMut<LootRolls>),
    room: Res<Room>,
    mut players: Recipients,
    fallen: Query<(Entity, &Drop), With<FellIntoPit>>,
) {
    for (entity, drop) in &fallen {
        let (mut collector, recipient) = players.recover_at(
            Some((&room, drop.center())),
            |id| drop.requested(id),
            (&mut rolls, &data, &catalog),
        );
        receipts.recover_drop(drop, &mut collector, recipient);
        for mut p in &mut players.here {
            p.focus.forget(entity);
        }
        commands.entity(entity).despawn();
    }
}

pub(in crate::play) fn finish_free(
    room: Res<Room>,
    contacts: Collisions,
    mut pickups: Query<Pickup>,
    mut sounds: MessageWriter<SpatialCue>,
) {
    for mut body in &mut pickups {
        if !body.sleeping || body.item.in_motion() {
            body.sync_pose(&room, &contacts, &mut sounds, true);
        }
    }
}

impl PickupItem<'_, '_> {
    // Keep the solved pose unbounded until the room edge is resolved.
    fn sync_pose(
        &mut self,
        room: &Room,
        contacts: &Collisions,
        sounds: &mut MessageWriter<SpatialCue>,
        free: bool,
    ) -> Option<MotionEvent> {
        let item = &mut self.item;
        let speed = -item.velocity.y / SPEED_UNIT;
        let was_wet = (speed > 5.).then(|| immersion(item, room, item.center()) > 0.);
        item.rotation = *self.rotation;
        let bounds = item.limits();
        item.feet = self.position.0 + Vec2::Y * bounds.min.y;
        let impact = if free {
            boxes::support(self.entity, contacts, item.velocity, item.angular_velocity)
        } else {
            None
        };
        if !item.grounded
            && let Some(impact) = impact
        {
            item.land(impact, sounds);
        }
        let splash = was_wet
            .is_some_and(|old| old != (immersion(item, room, self.position.0) > 0.))
            .then(|| item.splash(speed, sounds));
        item.grounded = impact.is_some() || free && self.sleeping;
        // Avian can retain tiny residual solver velocities while asleep.
        item.velocity = if self.sleeping {
            Vec2::ZERO
        } else {
            self.velocity.0
        };
        // Room changes and saves end guidance just like releasing the
        // button. Keep the pose, but only carry free spin across visits.
        item.angular_velocity = if self.sleeping || !free {
            0.
        } else {
            self.spin.0
        };
        splash
    }
}

impl Drop {
    // An impulse after the contact pass changes velocity only. Attraction
    // still suppresses spin, as it does in the ordinary pose update.
    pub(in crate::play) fn read_impulse(&mut self, velocity: Vec2, spin: f32) {
        self.velocity = velocity;
        if self.attraction == 0. {
            self.angular_velocity = spin;
        }
    }

    // Only motion travels both ways. Pickup timers belong to the room.
    pub(in crate::play) fn read_motion(&mut self, source: &Self) {
        self.feet = source.feet;
        self.rotation = source.rotation;
        self.velocity = source.velocity;
        self.angular_velocity = source.angular_velocity;
        self.grounded = source.grounded;
    }

    pub(in crate::play) fn limit_to_room(&mut self, room: &Room, free: bool) -> bool {
        let bounds = self.limits();
        let before = self.feet - Vec2::Y * bounds.min.y;
        let mut center = before;
        let fell = boxes::confine(
            room,
            &mut center,
            &mut self.velocity,
            bounds,
            (free && !self.grounded).then_some(Layer::Pickup),
        );
        // The drawing origin can sit on the hull's right edge. Keep the
        // saved point within the room's half-open coordinate range.
        self.feet += center - before;
        self.feet.x = self.feet.x.clamp(0., (room.columns as f32).next_down());
        fell
    }

    pub(in crate::play) fn in_motion(&self) -> bool {
        !self.grounded || self.velocity != Vec2::ZERO || self.angular_velocity != 0.
    }
}

#[test]
#[ignore = "requires compiled inventory weights"]
fn pickup_mass_uses_weapon_variant_or_half_a_kilo_per_stack() {
    let mut profiles = Profiles::default();
    for (kind, id, variant, expected) in [
        (GoodKind::Item, "p32", 0, 0.01),
        (GoodKind::Weapon, "gatl", 0, 0.4),
        (GoodKind::Weapon, "gatl", 1, 0.3),
    ] {
        let mut spec = LootSpec::test_item(id, [0.5, 0.25]);
        spec.kind = kind;
        spec.variant = variant;
        spec.quantity = Quantity::Fixed(100);
        let mut item = Drop::rolled(spec, Vec2::ZERO, &mut fastrand::Rng::with_seed(1));
        item.prepare_body(&mut profiles, Some(&crate::content::PIP), None);
        assert_eq!(item.mass, expected);
    }
}

#[test]
fn pickup_can_fall_from_a_corner_only_without_support() {
    let mut room = crate::creature::tests::arena();
    let mut drop = Drop::placed(
        LootSpec::test_item("book", [0.5, 0.5]),
        vec2(7.875, -0.125),
        PickupPolicy::Manual,
    );
    drop.velocity = vec2(3., -4.);
    let mut supported = drop.clone();
    assert!(!supported.limit_to_room(&room, true));
    assert_eq!(supported.feet.y, 0.);
    assert_eq!(supported.velocity, Vec2::ZERO);
    room.tiles[7] = default();
    assert!(drop.limit_to_room(&room, true));
    assert_eq!(drop.velocity, Vec2::NEG_Y * 4.);

    // Changes made in the room while the solver had its own copy survive.
    supported.count = 3;
    supported.stack = 42;
    supported.wait = 0.5;
    supported.read_motion(&drop);
    assert_eq!(
        (supported.count, supported.stack, supported.wait),
        (3, 42, 0.5)
    );
    assert_eq!(
        (supported.feet, supported.velocity),
        (drop.feet, drop.velocity)
    );
}

#[test]
#[ignore = "requires compiled horizontal and vertical grates"]
fn pickups_cross_grates_but_stop_at_adjacent_masonry() {
    let art = crate::content::test_land("art");
    for id in ["grate", "hgrate"] {
        let mut room = crate::creature::tests::arena();
        let mut gate = art
            .rooms
            .values()
            .flat_map(|r| &r.objects)
            .find(|o| o.id == id)
            .unwrap()
            .clone();
        gate.center = [3.5, 2.5];
        room.objects.push(gate);
        room.set_door(0, false);
        let point = vec2(3.5, 2.25);
        let size = Vec2::splat(0.5);
        assert!(!room.clear_for(point, size));
        assert!(room.clear_for_pickup(point, size));
        #[cfg(feature = "client")]
        assert_eq!(boxes::pickup_support(&room, vec2(3.5, 4.5), size), Some(1.));

        let mut world = World::new();
        let mut commands = world.commands();
        let mut gate = commands.spawn_empty();
        spawn_prop_physics(&mut gate, &room.objects[0], None, Rotation::IDENTITY);
        let entity = gate.id();
        world.flush();
        let layers = world.get::<CollisionLayers>(entity).unwrap();
        assert!(layers.interacts_with(Layer::Actor.layers()));
        assert!(layers.interacts_with(Layer::Movable.layers()));
        assert!(!layers.interacts_with(Layer::Pickup.layers()));
        assert!(!layers.interacts_with(Layer::held_pickup()));

        let above = 3 * room.columns as usize + 3;
        room.tiles[above] = crate::room::Tile {
            solid: true,
            ..default()
        };
        assert!(!room.clear_for_pickup(point, Vec2::Y + size));
        assert!(Layer::Solid.layers().interacts_with(Layer::held_pickup()));
    }
}

#[test]
fn pickup_tumbles_sleeps_and_wakes_for_a_throw() {
    let mut app = crate::physics::test_app();
    app.insert_resource(Room::test_grid(8, 6))
        .add_message::<SpatialCue>()
        .add_message::<MotionEvent>()
        .add_observer(stack_drop)
        .add_systems(Startup, |mut commands: Commands, room: Res<Room>| {
            crate::play::boxes::boundaries(&mut commands, &room);
        })
        .add_systems(FixedUpdate, prepare)
        .add_systems(FixedPostUpdate, finish.after(PhysicsSystems::Last));
    app.finish();
    app.cleanup();
    let world = app.world_mut();
    let actor = world.spawn((PlayerId::HOST, Controls::default())).id();
    world.spawn((
        Layer::solid(Collider::rectangle(8., 1.)),
        Position::from_xy(4., 0.5),
    ));
    let ledge = world
        .spawn((
            Layer::ledge(Collider::rectangle(8., 0.25)),
            Position::from_xy(4., 1.875),
        ))
        .id();
    let mut item = Drop::discarded(
        LootSpec::test_item("book", [1., 0.375]),
        vec2(4., 3.5),
        &mut fastrand::Rng::with_seed(1),
    );
    item.velocity = Vec2::NEG_Y;
    item.angular_velocity = 2.;
    let id = world.spawn(item).id();
    let mut turned = false;
    for _ in 0..3 * crate::SIMULATION_HZ {
        app.update();
        turned |= app.world().get::<Drop>(id).unwrap().rotation.sin.abs() > 0.25;
    }
    let world = app.world_mut();
    let item = world.get::<Drop>(id).unwrap();
    assert!(turned && item.grounded && (item.feet.y - 2.).abs() < 0.02);
    assert!(world.get::<Sleeping>(id).is_some());
    world.get_mut::<Focus>(actor).unwrap().carried = Some(id);
    // A psychic command steers the pickup while the cursor stays below it.
    world.get_mut::<Pointer>(actor).unwrap().0 = Some(vec2(4., 1.));
    world.get_mut::<Controls>(actor).unwrap().compulsion = Some(crate::input::Compulsion {
        aim: vec2(4., 4.),
        active: false,
    });
    app.update();
    let world = app.world_mut();
    assert_eq!(
        *world.get::<CollisionLayers>(id).unwrap(),
        Layer::held_pickup()
    );
    assert!(world.get::<Drop>(id).unwrap().velocity.y > 0.);
    world.get_mut::<Controls>(actor).unwrap().compulsion = None;
    world.get_mut::<Focus>(actor).unwrap().carried = None;
    world.get_mut::<LinearVelocity>(id).unwrap().0 = Vec2::NEG_Y * 6.;
    app.update();
    assert_eq!(
        *app.world().get::<CollisionLayers>(id).unwrap(),
        Layer::Pickup.layers()
    );
    for _ in 0..crate::SIMULATION_HZ {
        app.update();
    }
    let world = app.world();
    let item = world.get::<Drop>(id).unwrap();
    assert!(item.grounded && (item.feet.y - 2.).abs() < 0.02);
    assert!(item.center().distance(world.get::<Position>(id).unwrap().0) < 1e-5);

    // Removing a supporting beam must also release sleeping pickups.
    app.world_mut().despawn(ledge);
    for _ in 0..crate::SIMULATION_HZ {
        app.update();
    }
    let item = app.world().get::<Drop>(id).unwrap();
    assert!(item.grounded && (item.feet.y - 1.).abs() < 0.02);

    // A cursor beyond the top right must not pull an item through the
    // walls or make its motor keep accelerating against the boundary.
    app.world_mut().get_mut::<Focus>(actor).unwrap().carried = Some(id);
    app.world_mut().get_mut::<Pointer>(actor).unwrap().0 = Some(vec2(20., 12.));
    for _ in 0..2 * crate::SIMULATION_HZ {
        app.update();
    }
    let item = app.world().get::<Drop>(id).unwrap();
    let corner = item.center() + item.limits().max;
    assert!(corner.distance(vec2(8., 6.)) < 2. / TILE, "{corner:?}");
    assert!(item.velocity.length() < 1., "{:?}", item.velocity);

    // The speed ceiling limits gravity alone, not an externally applied throw.
    let world = app.world_mut();
    world.get_mut::<Focus>(actor).unwrap().carried = None;
    world.get_mut::<LinearVelocity>(id).unwrap().0 = Vec2::NEG_Y * (28. * SPEED_UNIT);
    app.update();
    assert!(app.world().get::<Drop>(id).unwrap().velocity.y < -20. * SPEED_UNIT);
}
