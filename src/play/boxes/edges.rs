//! Real surfaces belong to Avian. Physical props stay in their own room;
//! an unsupported bottom opening is a pit, not a passage.
use super::*;
use crate::pip_data::PipData;

pub(in crate::play) fn boundaries(commands: &mut Commands, room: &Room) {
    let w = room.columns as f32;
    let h = room.rows as f32;
    // The artificial top only limits velocity. A guarded shaft, like a
    // side wall, stops even carried props. Pickups keep their one-way beam.
    for x in [-0.5, w + 0.5] {
        commands.spawn((
            Terrain,
            RigidBody::Static,
            Layer::Boundary.layers(),
            Position::from_xy(x, h * 0.5),
            Collider::rectangle(1., h),
        ));
    }
    for guard in room.guarded_exits() {
        commands.spawn((
            Terrain,
            RigidBody::Static,
            CollisionLayers::new(Layer::Boundary, Layer::Movable),
            Position::from_xy((guard.span.x + guard.span.y) * 0.5, guard.y * 0.5),
            Collider::rectangle(guard.span.y - guard.span.x, guard.y),
        ));
    }
}

/// Allow one source pixel of solver slop at either edge of the footprint.
fn footprint(center: f32, diameter: f32) -> std::ops::Range<i32> {
    let radius = diameter * 0.5;
    let span = radius - (1. / TILE).min(radius * 0.5);
    (center - span).floor() as i32..(center + span).ceil() as i32
}

/// An unconnected beam is a floor, never a bottomless pit.
pub(in crate::play) fn above_pit(room: &Room, center: Vec2, size: Vec2) -> bool {
    footprint(center.x, size.x).all(|i| !room.tile(i, 0).shelf)
}

pub(in crate::play) fn opening(room: &Room, center: Vec2, size: Vec2, outward: IVec2) -> bool {
    let horizontal = outward.x != 0;
    let axis = usize::from(horizontal);
    footprint(center[axis], size[axis]).all(|i| {
        if horizontal {
            let tile = room.tile(if outward.x < 0 { 0 } else { room.columns - 1 }, i);
            let top = i as f32 + 1. - f32::from(tile.cut) * 0.25;
            !(tile.solid || tile.shelf || tile.slope != 0)
                || center.y - size.y * 0.5 + (1. / TILE).min(size.y * 0.25) >= top
        } else {
            room.tile(i, if outward.y < 0 { 0 } else { room.rows - 1 })
                .shaft()
        }
    })
}

pub(crate) fn physical_pit(room: &Room, hull: Rect, layer: Layer) -> bool {
    opening(room, hull.center(), hull.size(), IVec2::NEG_Y)
        && (matches!(layer, Layer::Pickup)
            || room.exit_support(hull.center().x, hull.width()).is_none())
}

/// Project a solved body into its room, leaving a real fall for the caller
/// to settle. Position and velocity must use the same origin as `bounds`.
pub(in crate::play) fn confine(
    room: &Room,
    pos: &mut Vec2,
    velocity: &mut Vec2,
    bounds: Rect,
    falling: Option<Layer>,
) -> bool {
    let low = -bounds.min;
    let high = (vec2(room.columns as f32, room.rows as f32) - bounds.max).max(low);
    // Resolve the side first so a body clipping a corner probes the floor in
    // this room, not the imaginary solid tiles outside its columns.
    let x = pos.x.clamp(low.x, high.x);
    if pos.x <= low.x && velocity.x < 0. || pos.x >= high.x && velocity.x > 0. {
        velocity.x = 0.;
    }
    pos.x = x;
    if pos.y <= low.y
        && velocity.y < 0.
        && let Some(layer) = falling
        && physical_pit(
            room,
            Rect::from_corners(*pos + bounds.min, *pos + bounds.max),
            layer,
        )
    {
        return true;
    }
    if pos.y <= low.y && velocity.y < 0. || pos.y >= high.y && velocity.y > 0. {
        velocity.y = 0.;
    }
    pos.y = pos.y.clamp(low.y, high.y);
    false
}

type EdgeBody<'a> = (
    Entity,
    &'a Prop,
    &'a Rotation,
    &'a mut Position,
    &'a mut LinearVelocity,
    &'a CollisionLayers,
    &'a Falling,
    Option<&'a Health>,
);

pub(in crate::play) fn room_edges(
    mut commands: Commands,
    mut room: ResMut<Room>,
    mut journey: ResMut<Journey>,
    mut receipts: loot::Receipts,
    (data, catalog, mut rolls): (Res<PipData>, Res<Catalog>, ResMut<LootRolls>),
    mut players: loot::Recipients,
    mut bodies: Query<EdgeBody, Without<Sleeping>>,
) {
    for (entity, prop, rotation, mut pos, mut velocity, layers, fall, health) in &mut bodies {
        let bounds = room.objects[prop.0].body_bounds(*rotation);
        let (mut at, mut speed) = (pos.0, velocity.0);
        if confine(
            &room,
            &mut at,
            &mut speed,
            bounds,
            (!fall.grounded && *layers != Layer::carried()).then_some(Layer::Movable),
        ) {
            if let Some(health) = health {
                room.objects[prop.0].hp = health.0;
            }
            let scale = (
                journey.room_difficulty(&room, &data),
                journey.land.loot_limit(),
            );
            let (mut collector, recipient) = players.recover_at(
                Some((&room, at)),
                |id| fall.lifter.and_then(Lifter::player) == Some(id),
                (&mut rolls, &data, &catalog),
            );
            receipts.lose_object(
                &mut room,
                prop.0,
                scale,
                &mut journey.campaign.write().book_drops,
                &mut collector,
                recipient,
            );
            for mut p in &mut players.here {
                p.focus.forget(entity);
            }
            commands.entity(entity).despawn();
        } else {
            pos.set_if_neq(Position(at));
            velocity.set_if_neq(LinearVelocity(speed));
        }
    }
}

#[test]
fn only_pickups_can_pass_the_free_half_of_a_guarded_exit() {
    let mut room = crate::creature::tests::arena();
    room.tiles[2] = default();
    let p = vec2(2.5, 0.5);
    let hull = Rect::from_center_size(p, Vec2::ONE);
    assert!(physical_pit(&room, hull, Layer::Movable));
    assert!(!physical_pit(
        &room,
        Rect::from_center_size(p, vec2(1.5, 1.)),
        Layer::Movable,
    ));
    room.tiles[3] = default();
    room.tiles[3].shelf = true;
    assert!(!physical_pit(&room, hull, Layer::Movable));
    assert!(physical_pit(&room, hull, Layer::Pickup));
    room.tiles[3].shelf = false;
    room.tiles[3].ladder = -1;
    assert!(!physical_pit(&room, hull, Layer::Movable));
    room.tiles[1] = default();
    assert!(physical_pit(&room, hull, Layer::Movable));
    room.tiles[3].ladder = 0;
    room.tiles[2].slope = 1;
    assert!(!physical_pit(&room, hull, Layer::Movable));
}

#[test]
fn a_carried_box_stops_at_the_shaft_while_loot_keeps_the_original_beam() {
    let mut room = crate::creature::tests::arena();
    room.tiles[2..5].fill(default());
    room.tiles[3].shelf = true;
    let mut app = crate::physics::test_app();
    app.finish();
    app.cleanup();
    let world = app.world_mut();
    boundaries(&mut world.commands(), &room);
    spawn_static_terrain(&mut world.commands(), &room);
    let mut spawn = |x, layers: CollisionLayers| {
        world
            .spawn((
                Layer::movable(Collider::rectangle(0.5, 0.5)),
                Position::from_xy(x, 2.),
                LinearVelocity(Vec2::NEG_Y * 4.),
            ))
            .insert(layers)
            .id()
    };
    let held = spawn(2.5, Layer::carried());
    let loose = spawn(4.5, Layer::Pickup.layers());
    let supported = spawn(3.5, Layer::Pickup.layers());
    for _ in 0..crate::SIMULATION_HZ {
        app.update();
    }
    let y = |id| app.world().get::<Position>(id).unwrap().y;
    assert!((y(held) - 1.25).abs() < 0.02);
    assert!((y(supported) - 1.25).abs() < 0.02);
    assert!(y(loose) < 0.);
}

#[test]
fn the_physical_top_only_cancels_upward_velocity() {
    let mut room = crate::creature::tests::arena();
    room.open_sky = true;
    let bounds = Rect::from_corners(vec2(-0.75, -0.25), vec2(0.5, 0.75));
    let mut at = vec2(3., 5.);
    let mut velocity = vec2(2., 4.);
    assert!(!confine(
        &room,
        &mut at,
        &mut velocity,
        bounds,
        Some(Layer::Movable)
    ));
    assert_eq!(at, vec2(3., 4.25));
    assert_eq!(velocity, vec2(2., 0.));
    velocity.y = -1.;
    assert!(!confine(
        &room,
        &mut at,
        &mut velocity,
        bounds,
        Some(Layer::Movable)
    ));
    assert_eq!(velocity, vec2(2., -1.));
}
