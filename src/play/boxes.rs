//! Movable scenery never blocks the player motor. Avian solves body contacts,
//! then Box.attDrop handles impacts with characters separately.
use super::*;
use crate::creature::{Brain, CreatureData, Senses, Stats};
use crate::{
    physics::{rect_contact_normal, rotated_size},
    room::BodyPlacement,
};

pub(super) mod barrel;
mod edges;
mod impact;
mod placement;
mod profile;
pub(super) mod rest;
mod targets;
pub(super) mod training;
mod water;

pub(crate) use edges::physical_pit;
pub(super) use edges::{above_pit, boundaries, confine, opening, room_edges};
pub(super) use impact::{Impact, capture};
#[cfg(feature = "client")]
pub(super) use placement::pickup_support;
pub(super) use placement::rest_positions;
pub(super) use water::pickup_immersion;

pub(super) fn install(app: &mut App) {
    rest::install(app);
    barrel::install(app);
}

pub(super) fn impact_speed2(velocity: Vec2) -> f32 {
    velocity.length_squared() / SPEED_UNIT.powi(2)
}

// Remains lose their former allegiance, even if the thrower is an ally.
pub(super) fn friendly_throw(
    owner: Option<Lifter>,
    target: &crate::room::Object,
    stats: &Stats,
    alive: bool,
) -> bool {
    alive && owner.is_some_and(|f| f.faction() == stats.faction_for(target))
}

impl crate::room::Object {
    /// Box.die opens a container and weakens its bullet shield. Its shell
    /// stays movable, unlike a discharged trap or a destroyed device.
    pub(super) fn has_body(&self) -> bool {
        self.body && !self.absent_body() && (!self.broken || self.kind == Kind::Container)
    }

    // Box and Unit share an Avian body, but only scenery belongs to loc.objs.
    pub(crate) fn loose_scenery(&self) -> bool {
        self.has_body() && self.movable_unit().is_none() && !self.severed()
    }

    /// The storage terminal is solid furniture, not a portable box.
    pub(super) fn anchored_storage(&self) -> bool {
        self.kind == Kind::Terminal && self.all_action == "vault"
    }

    /// Box.shelf uses the authored width once. Tilting under a load can
    /// change the contact point, never whether this prop supports a rider.
    pub(crate) fn supports_rider(&self, on_track: bool) -> bool {
        self.has_body()
            && self.kind != Kind::Training
            && (self.size[0] >= 1. || self.cover.is_some())
            || self.anchored_storage()
            || self.kind == Kind::Platform && on_track && self.enabled && !self.broken
    }
}

/// Highest point under the span of the rider's feet. A tipped crate can
/// support a rider on either upper edge, never on a vacant AABB corner.
pub(crate) fn top_at(size: Vec2, rotation: Option<&Rotation>, x: f32, width: f32) -> f32 {
    let Some(&r) = rotation else {
        return size.y * 0.5;
    };
    let a = vec2(r.cos, r.sin) * (size.x * 0.5 * r.sin.signum());
    let b = vec2(-r.sin, r.cos) * (size.y * 0.5 * r.cos.signum());
    let top = a + b;
    let half = a.x.abs() + b.x.abs();
    let dx = top
        .x
        .clamp(x - width * 0.5, x + width * 0.5)
        .clamp(-half, half)
        - top.x;
    if dx == 0. {
        return top.y;
    }
    let side = if dx * a.x < 0. { a } else { b };
    top.y + dx * side.y / side.x
}

#[derive(QueryData)]
#[query_data(mutable)]
pub(super) struct MovingBox {
    entity: Entity,
    object: &'static Prop,
    barrel: Option<&'static GunBarrel>,
    position: &'static Position,
    rotation: &'static Rotation,
    collider: &'static Collider,
    velocity: &'static mut LinearVelocity,
    density: &'static mut ColliderDensity,
    layers: &'static CollisionLayers,
    gravity: &'static mut GravityScale,
    drag: &'static mut LinearDamping,
    spin_drag: &'static mut AngularDamping,
    spin: &'static mut AngularVelocity,
    com: &'static ComputedCenterOfMass,
    inertia: &'static ComputedAngularInertia,
    locked: Has<LockedAxes>,
    sleeping: Has<Sleeping>,
    fall: &'static mut Falling,
    suspended: Option<&'static crate::creature::EnemyLift>,
}

impl MovingBoxItem<'_, '_> {
    fn parts(&self) -> impl Iterator<Item = Entity> + '_ {
        std::iter::once(self.entity).chain(self.barrel.map(GunBarrel::entity))
    }
}

// Avian's normal points from collider1 to collider2. Observe it from the
// moving body regardless of insertion order or which body woke the pair.
fn contact_faces(
    pair: &ContactPair,
    entity: Entity,
) -> impl Iterator<Item = (&ContactManifold, Vec2)> {
    let first = pair.collider1 == entity;
    pair.manifolds
        .iter()
        .map(move |face| (face, if first { face.normal } else { -face.normal }))
}

pub(super) fn support_faces<'a>(
    entity: Entity,
    contacts: &'a Collisions<'_>,
) -> impl Iterator<Item = (&'a ContactPair, &'a ContactManifold, Vec2)> {
    contacts.collisions_with(entity).flat_map(move |pair| {
        contact_faces(pair, entity)
            .filter_map(move |(face, normal)| (normal.y < -0.5).then_some((pair, face, normal)))
    })
}

// A speculative contact with a beam is not a landing. Use the actual
// supporting impulse, including the closing speed of a rotating corner.
pub(super) fn support(
    entity: Entity,
    contacts: &Collisions,
    approach: Vec2,
    spin: f32,
) -> Option<f32> {
    let mut best: Option<f32> = None;
    for (pair, face, normal) in support_faces(entity, contacts) {
        let first = pair.collider1 == entity;
        for point in &face.points {
            if point.normal_impulse > 0. {
                let anchor = if first { point.anchor1 } else { point.anchor2 };
                let incoming = (approach + spin * anchor.perp()).dot(normal);
                let speed = incoming.min(-point.normal_speed).max(0.) / SPEED_UNIT;
                if best.is_none_or(|hit| speed > hit) {
                    best = Some(speed);
                }
            }
        }
    }
    best
}

// Avian handles sliding friction. Pure rolling has zero slip, so retain
// Box.run's surface speed loss on that remaining degree of freedom.
pub(super) fn rolling_drag(damping: f32, supported: bool) -> f32 {
    if supported {
        damping.max(-0.92_f32.ln() * REFERENCE_HZ)
    } else {
        damping
    }
}

// Box.forces and Loot.step stop adding gravity at World.maxdy. A stronger
// external throw keeps its speed until drag or a collision takes it away.
pub(super) fn fall_gravity(speed: f32, dt: f32) -> f32 {
    let remaining = speed + 20. * SPEED_UNIT;
    let step = GRAVITY * dt;
    if remaining >= step {
        1.
    } else if remaining <= 0. {
        0.
    } else {
        remaining / step
    }
}

impl Falling {
    // Box.sndOn starts disabled. A room's initial seating is not a drop.
    // Resumed motion and throws use their own live state instead.
    pub(super) fn placed() -> (LinearVelocity, AngularVelocity, Self) {
        (
            default(),
            default(),
            Self {
                placing: true,
                ..default()
            },
        )
    }

    pub(crate) fn begin_throw(&mut self, lifter: Lifter) {
        self.launched = true;
        self.lifter = Some(lifter);
        self.launch_overlaps.clear();
    }

    // Clear the release exception on separation, including during slow steps
    // or while a unit is immune. Its next approach is a fresh contact.
    pub(super) fn update_overlaps(
        &mut self,
        mut bounds: impl FnMut(usize) -> Option<(Vec2, Vec2)>,
        touches: impl Fn(Vec2, Vec2) -> bool,
    ) {
        self.launch_overlaps
            .retain(|&i| bounds(i).is_some_and(|(at, size)| touches(at, size)));
    }

    pub(super) fn finish_impact(&mut self) -> Option<PlayerId> {
        self.launched = false;
        self.lifter.take().and_then(Lifter::player)
    }

    pub(super) fn resumes_collisions(&self, layers: &CollisionLayers) -> bool {
        !self.launched && !layers.filters.has_all(Layer::Movable)
    }

    fn response(&mut self, speed: Option<f32>, dt: f32) -> (Option<impact::Hit>, Option<f32>) {
        let impact = self.impact.take(dt);
        let was_grounded = std::mem::replace(&mut self.grounded, speed.is_some());
        if self.placing {
            self.placing = !self.grounded;
            return (None, None);
        }
        (impact, speed.filter(|&v| !was_grounded && v > 5.))
    }

    pub(crate) fn supported(&self, entity: Entity, contacts: &Collisions) -> bool {
        support_faces(entity, contacts).next().is_some()
    }
}

// The motors are kinematic. Sum all contributions before applying the
// impulse so the result does not depend on the order of the passengers.
#[derive(Default)]
pub(super) struct Riders {
    mass: f32,
    landing_mass: f32,
    downward_momentum: f32,
}

impl Riders {
    // Jumping and landing are resolved by the player motor. The support
    // carries the rider's weight, never a second copy of the landing impulse.
    fn board_player(&mut self) {
        self.mass += Player::MASS;
    }

    fn add(&mut self, mass: f32, down: f32) {
        self.mass += mass;
        if down > 0. {
            self.landing_mass += mass;
            self.downward_momentum += mass * down;
        }
    }

    fn apply(&self, mass: f32, speed: &mut f32) -> (f32, f32) {
        let total = mass + self.mass;
        if self.landing_mass > 0. {
            *speed -= (self.downward_momentum + *speed * self.landing_mass).max(0.) / total;
        }
        (total, self.mass / total)
    }
}

impl Falling {
    pub(crate) fn load(&mut self, mass: f32, down: f32) {
        // Unit.checkShelf only transfers a creature's descent in free fall.
        self.riders.add(mass, if self.grounded { 0. } else { down });
    }
}

// Calibrate to the original 15 kg, 60×60 wooden crate. Material and
// contents already determine the mass of each prop. The velocity loss
// therefore scales with wetted area per unit mass, independently of
// whether a sealed container floats or sinks.
const AIR_RETENTION: f32 = 0.8;
fn water_retention(density: f32) -> f32 {
    const WOOD: f32 = (15. / 50.) / ((60. / TILE) * (60. / TILE));
    const WATER: f32 = 0.65;
    let relative = (density - WOOD) / (density + WOOD);
    WATER + (AIR_RETENTION - WATER) * relative
}

/// Avian stores center of mass in local coordinates and inertia about that
/// center. Use the actual surface point for both training bodies and props.
pub(super) fn spin_impulse(
    point: Vec2,
    rotation: Rotation,
    com: &ComputedCenterOfMass,
    inertia: &ComputedAngularInertia,
    impulse: Vec2,
) -> f32 {
    (point - rotation * com.0).perp_dot(impulse) * inertia.inverse()
}

#[test]
fn eccentric_kick_uses_body_inertia_and_rotated_mass_center() {
    let rot = Rotation::radians(std::f32::consts::FRAC_PI_2);
    let inertia = ComputedAngularInertia::new(2.);
    let com = ComputedCenterOfMass(Vec2::X);
    let spin = |y| spin_impulse(vec2(-1., y), rot, &com, &inertia, Vec2::X);
    assert!(spin(1.).abs() < 1e-6);
    assert!((spin(2.) + 0.5).abs() < 1e-6);
    assert!((spin(0.) - 0.5).abs() < 1e-6);
}

pub(super) fn move_objects(
    mut commands: Commands,
    (time, room): (Res<Time<Fixed>>, Res<Room>),
    players: Query<(&Player, &PlayerId, &Focus, LiftAim)>,
    mut spatial: MessageWriter<SpatialCue>,
    mut objects: Query<MovingBox>,
    mut kicks: MessageReader<strike::Kick>,
) {
    for &strike::Kick(owner, strike) in kicks.read() {
        let Ok((actor, ..)) = players.get(owner) else {
            continue;
        };
        let direction = Vec2::X * strike.horizontal();
        let impulse = strike.impulse(1.);
        let distance = strike.reach() - strike.near();
        for mut body in &mut objects {
            let obj = &room.objects[body.object.0];
            // UnitTrain receives the kick through the ordinary unit hit.
            if obj.kind == Kind::Training {
                continue;
            }
            let assembly = obj.severed().then(|| obj.complete_collider());
            let collider = assembly.as_ref().unwrap_or(body.collider);
            let point = strike::hoof_levels(&room, actor.feet, strike).find_map(|y| {
                let origin = vec2(actor.feet.x, y);
                let start = origin + direction * strike.near();
                let (t, _) = collider.cast_ray(
                    body.position.0,
                    *body.rotation,
                    start,
                    direction,
                    distance,
                    true,
                )?;
                let at = start + direction * t;
                room.line_open(origin, at).then_some(at)
            });
            if let Some(contact) = point {
                // The source scales the impulse by inverse object mass, capped at three.
                let delta = impulse * obj.mass.recip().min(3.);
                body.velocity.0 += delta;
                if !body.locked {
                    let dw = spin_impulse(
                        contact - body.position.0,
                        *body.rotation,
                        body.com,
                        body.inertia,
                        delta * obj.mass,
                    );
                    body.spin.0 += dw;
                }
                sound_at(&mut spatial, body.position.0, "hit_wood", 0.4);
            }
        }
    }
    advance_objects(
        &mut commands,
        &room,
        time.delta_secs(),
        &mut spatial,
        &mut objects,
        Some(&players),
    );
}

pub(super) fn move_free(
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    room: Res<Room>,
    mut spatial: MessageWriter<SpatialCue>,
    mut objects: Query<MovingBox>,
) {
    advance_objects(
        &mut commands,
        &room,
        time.delta_secs(),
        &mut spatial,
        &mut objects,
        None,
    );
}

fn advance_objects(
    commands: &mut Commands,
    room: &Room,
    dt: f32,
    spatial: &mut MessageWriter<SpatialCue>,
    objects: &mut Query<MovingBox>,
    players: Option<&Query<(&Player, &PlayerId, &Focus, LiftAim)>>,
) {
    let reference_step = dt * REFERENCE_HZ;
    let loads = players
        .into_iter()
        .flatten()
        .filter(|(actor, _, focus, _)| actor.riding.is_some() || focus.carried.is_some())
        .collect::<smallvec::SmallVec<[_; 2]>>();
    for mut body in objects.iter_mut() {
        let obj = &room.objects[body.object.0];
        let p = body.position.0;
        let size = Vec2::from(obj.size);
        let extent = rotated_size(size, Some(body.rotation));
        let h = extent.y;
        let speed = body.velocity.y;
        let immersed = water::measure(p, size, *body.rotation, extent, |x, y| {
            water::exposed(room, x, y)
        });
        let wet = immersed.fraction > 0.;
        let fall = &mut body.fall;
        let bottom = p.y - h * 0.5;
        if players.is_some() && wet != fall.wet && speed.abs() > 8. * SPEED_UNIT {
            let amount = (speed.abs() / SPEED_UNIT * obj.mass * 2. - 5.).floor();
            // A negative kol produces no particles. Zero falls back to one.
            if amount >= 0. {
                commands.write_message(MotionEvent::Splash {
                    position: p + Vec2::Y * (speed / REFERENCE_HZ - h * 0.25),
                    width: 0.,
                    speed: speed.abs() / SPEED_UNIT,
                    count: amount as u32,
                });
            }
        }
        if wet != fall.wet && speed < -5. * SPEED_UNIT {
            let key = if obj.mass > 2. {
                "fall_water0"
            } else if obj.mass > 0.4 {
                "fall_water1"
            } else if obj.mass > 0.2 {
                "fall_water2"
            } else {
                "fall_item_water"
            };
            sound_at(spatial, vec2(p.x, bottom), key, -speed / (10. * SPEED_UNIT));
        }
        fall.wet = wet;
        let gravity;
        let mut drag = 1.;
        // Residents resolve after Avian, the player before it. Each load
        // lives for one solver step and is discarded on lift or release.
        let mut riders = std::mem::take(&mut fall.riders);
        let mut grip = None;
        for (actor, id, focus, aim) in &loads {
            if actor.riding.is_some_and(|(id, _)| id == body.entity) {
                riders.board_player();
            }
            if focus.carried == Some(body.entity) {
                grip = Some((**id, *focus, aim.point()));
            }
        }
        let held = grip.is_some();
        let (mass, share) = if !held && body.suspended.is_none() && riders.mass > 0. {
            let mut loaded_speed = speed;
            let load = riders.apply(obj.mass, &mut loaded_speed);
            if loaded_speed != speed {
                body.velocity.y = loaded_speed;
            }
            load
        } else {
            (obj.mass, 0.)
        };
        let density = obj.body_density(mass);
        if body.density.0 != density {
            body.density.0 = density;
        }
        let water_drag = water_retention(mass / (size.x * size.y));
        let retention = AIR_RETENTION + (water_drag - AIR_RETENTION) * immersed.fraction;
        let mut angular_acceleration = 0.;
        if let Some((id, focus, aim)) = grip {
            fall.lifter = Some(Lifter::Player(id));
            gravity = 0.;
            let bounds = obj.body_bounds(*body.rotation);
            let limit = vec2(room.columns as f32, room.rows as f32);
            let centers = Rect {
                min: -bounds.min,
                max: (limit - bounds.max).max(-bounds.min),
            };
            focus.guide.carry_within(
                &mut body.velocity.0,
                p,
                aim.unwrap_or(p),
                centers,
                reference_step,
                retention,
            );
        } else if let Some(lift) = body.suspended {
            fall.lifter = Some(Lifter::Resident(lift.faction));
            gravity = 0.;
            drag = retention;
        } else if wet {
            let load = immersed.load(obj.buoyancy, share, size);
            gravity = load.gravity;
            if !body.locked {
                angular_acceleration = load.angular_acceleration;
            }
            drag = 1. + (water_drag - 1.) * immersed.fraction;
        } else {
            gravity = fall_gravity(body.velocity.y, dt);
        }
        if body.gravity.0 != gravity {
            body.gravity.0 = gravity;
        }
        let damping = -f32::ln(drag) * REFERENCE_HZ;
        if body.drag.0 != damping {
            body.drag.0 = damping;
        }
        // Drive real angular velocity so walls still constrain the turn.
        let speed = grip
            .filter(|_| obj.kind != Kind::Mine)
            .map_or(0., |(_, focus, _)| focus.turn_rate(body.entity));
        let turning = speed != 0.;
        // Releasing the rotation key while still gripping brakes the turn.
        // A throw releases the grip itself and leaves actual angular momentum.
        if turning || held && fall.turning {
            body.spin.0 = speed;
        }
        fall.turning = turning;
        if angular_acceleration != 0. {
            body.spin.0 += angular_acceleration * dt;
        }
        let angular_drag = if turning {
            0.
        } else if held {
            -f32::ln(retention) * REFERENCE_HZ
        } else {
            rolling_drag(damping, fall.grounded && body.suspended.is_none())
        };
        if body.spin_drag.0 != angular_drag {
            body.spin_drag.0 = angular_drag;
        }
        let suspended = held || body.suspended.is_some();
        if suspended {
            fall.launched = false;
            fall.launch_overlaps.clear();
        }
        if suspended || wet {
            fall.placing = false;
        }
        let mut layers = if suspended {
            Layer::carried()
        } else {
            Layer::prop(obj.combat_target(), fall.launched)
        };
        // Box.isThrow lasts until contact. Unit.t_throw has its own timer.
        if fall.through_ledges > 0. || fall.launched && obj.loose_scenery() {
            layers.filters.remove(Layer::Ledge);
            fall.through_ledges = (fall.through_ledges - dt).max(0.);
        }
        if *body.layers != layers {
            let mut entity = commands.entity(body.entity);
            entity.insert(layers);
            if suspended {
                entity.remove::<(overlap::CheckOverlap, crate::physics::Separating)>();
            } else if fall.resumes_collisions(body.layers) {
                // Only exempt intersections already present when ordinary collisions resume.
                entity.insert(overlap::CheckOverlap::Release);
            }
        }
    }
}

// Offscreen rooms use the same supported state and material sound. Actor
// collisions, camera impulses and visible sparks belong to the live room.
pub(super) fn contacts_free(
    room: Res<Room>,
    time: Res<Time<Fixed>>,
    collisions: Collisions,
    pickups: Query<(), With<Drop>>,
    barrels: impact::Barrels,
    mut spatial: MessageWriter<SpatialCue>,
    mut objects: Query<MovingBox>,
    mut structures: StructureHits,
) {
    impact::collect(&collisions, &mut objects, &pickups, &barrels);
    for mut body in &mut objects {
        let obj = &room.objects[body.object.0];
        resolve_contact(
            &mut body,
            obj,
            &collisions,
            &barrels,
            &mut spatial,
            &mut structures,
            time.delta_secs(),
        );
    }
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct StructureHits<'w, 's> {
    room: Res<'w, Room>,
    surfaces: Query<'w, 's, &'static crate::breakable::ImpactSurface>,
    hits: MessageWriter<'w, crate::breakable::WallHit>,
}

fn resolve_contact(
    body: &mut MovingBoxItem,
    obj: &crate::room::Object,
    collisions: &Collisions,
    barrels: &impact::Barrels,
    spatial: &mut MessageWriter<SpatialCue>,
    structures: &mut StructureHits,
    dt: f32,
) -> (Option<f32>, f32) {
    let fall = &mut body.fall;
    let contact = support(body.entity, collisions, fall.approach, fall.approach_spin)
        .into_iter()
        .chain(body.barrel.and_then(|b| {
            let (_, motion) = barrels.get(b.entity()).ok()?;
            support(b.entity(), collisions, motion.velocity, motion.spin)
        }))
        .max_by(f32::total_cmp);
    let (hit, landing) = fall.response(contact, dt);
    if body.suspended.is_none()
        && *body.layers != Layer::carried()
        && (fall.launched || fall.lifter.is_some())
        // A buoyant prop can come to rest without ever striking a surface.
        // Real sleep is the fallback, never just a slow frame at the apex.
        && (body.sleeping || fall.grounded || std::iter::once(body.entity)
            .chain(body.barrel.map(GunBarrel::entity)).any(|e| collisions.collisions_with(e)
            .any(|pair| pair.total_normal_impulse_magnitude() > 0.)))
    {
        fall.finish_impact();
    }
    let mut shake = 0.;
    if let Some(hit) = hit
        && obj.movable_unit().is_none()
    {
        if !fall.wet {
            sound_at(spatial, hit.point, &obj.fall_sound, hit.volume);
        }
        if let Some(entity) = hit.surface
            && let Ok(surface) = structures.surfaces.get(entity)
        {
            let strike = hit.wall_hit(surface.0);
            let tile = structures.room.tile(strike.cell.x, strike.cell.y);
            if let Some(damage) = strike.effective_damage(&tile) {
                hit.absorb(&mut body.velocity.0, damage.min(tile.hp));
                structures.hits.write(strike);
            }
        }
        // A severed mount can roll across several contacts. Only the
        // first landing transfers a camera impulse, not each rim strike.
        shake = if obj.breakaway_turret() {
            landing.map_or(0., |speed| hit.shake.min((speed - 5.) * 0.1).min(1.))
        } else {
            hit.shake
        };
    }
    (landing, shake)
}

#[cfg(feature = "client")]
pub(super) fn sliding_sparks(
    time: Res<Time<Fixed>>,
    room: Res<Room>,
    collisions: Collisions,
    boxes: Query<(Entity, &Prop, &Falling), Without<Sleeping>>,
    motion: Query<(&LinearVelocity, &AngularVelocity)>,
    mut sparks: MessageWriter<crate::creature::view::Fleck>,
) {
    if (time.elapsed_secs_f64() * f64::from(REFERENCE_HZ)).fract()
        >= f64::from(time.delta_secs() * REFERENCE_HZ)
    {
        return;
    }
    let velocity = |id, arm: Vec2| {
        motion
            .get(id)
            .map_or(Vec2::ZERO, |(v, w)| v.0 + w.0 * arm.perp())
    };
    for (entity, prop, fall) in &boxes {
        let obj = &room.objects[prop.0];
        if fall.wet || obj.mat != 1 || obj.movable_unit().is_some() {
            continue;
        }
        'pairs: for (pair, face, normal) in support_faces(entity, &collisions) {
            for p in &face.points {
                if p.normal_impulse <= 0. {
                    continue;
                }
                let relative =
                    velocity(pair.collider1, p.anchor1) - velocity(pair.collider2, p.anchor2);
                if relative.perp_dot(normal).abs() >= 5. * SPEED_UNIT {
                    sparks.write(crate::creature::view::Fleck {
                        name: "iskr_wall",
                        position: p.point,
                    });
                    break 'pairs;
                }
            }
        }
    }
}

pub(super) fn contacts(
    (room, time): (Res<Room>, Res<Time<Fixed>>),
    barrels: impact::Barrels,
    (collisions, pickups, mut spatial, mut alarms): (
        Collisions,
        Query<(), With<Drop>>,
        MessageWriter<SpatialCue>,
        MessageWriter<crate::creature::Alarm>,
    ),
    mut objects: Query<MovingBox>,
    mut structures: StructureHits,
    (mut creatures, mut targets): (strike::ImpactBodies, targets::Targets),
    data: Res<CreatureData>,
    mut players: Query<(hazards::HitPlayer, &mut Senses)>,
    mut out: hazards::Feedback,
) {
    impact::collect(&collisions, &mut objects, &pickups, &barrels);
    let mut players = players.iter_mut().collect::<smallvec::SmallVec<[_; 2]>>();
    let mut shake = 0_f32;
    for mut body in &mut objects {
        let obj = &room.objects[body.object.0];
        let held = players
            .iter()
            .any(|(p, _)| p.focus.carried == Some(body.entity));
        if body.fall.through_ledges > 0. && obj.severed() && body.suspended.is_none() && !held {
            targets.thrown_mount(&mut body, obj, &data, &collisions, &mut out.commands);
        }
        // Attribute a simultaneous landing and creature strike to the same throw.
        let mut owner = body.fall.lifter;
        let (landing, strength) = resolve_contact(
            &mut body,
            obj,
            &collisions,
            &barrels,
            &mut spatial,
            &mut structures,
            time.delta_secs(),
        );
        shake = shake.max(strength);
        let fall = &mut body.fall;
        if let Some(speed) = landing {
            // Box.run alerts on landing even when water mutes the sample.
            let bottom = body.position.0 + Vec2::Y * obj.body_bounds(*body.rotation).min.y;
            alarms.write(crate::creature::Alarm::at(bottom, speed * speed * obj.mass));
        }
        if body.suspended.is_some() || held {
            fall.touching_players.clear();
            continue;
        }
        // Box.attDrop samples the speed once for the creature pass.
        let speed2 = impact_speed2(body.velocity.0);
        let center = body.position.0;
        let collider = body.collider;
        let rotation = *body.rotation;
        let contact = |at, size| obj.body_contact(|| collider, center, rotation, at, size);
        let overlaps = |at, size| contact(at, size).is_some();
        let bounds = |index: usize| {
            let target = &room.objects[index];
            creatures
                .iter()
                .find(|unit| unit.prop.0 == index)
                .and_then(|unit| {
                    target.impact_bounds((unit.position, unit.low), Some(unit.health), unit.remains)
                })
                .or_else(|| targets.bounds(index, target))
        };
        fall.update_overlaps(bounds, overlaps);
        // Preserve the motor's pass-through behavior. A new approach can
        // shove the player once, independently of the damage cooldown.
        let previous = std::mem::take(&mut fall.touching_players);
        if fall.lifter.map(Lifter::faction) != Some(hazards::proximity::PLAYER)
            && (!previous.is_empty() || speed2 > 0.)
        {
            let mut incoming = smallvec::SmallVec::<[_; 2]>::new();
            for (player, senses) in &mut players {
                let id = *player.id;
                let actor = &player.actor;
                if !player.stats.active()
                    || out.story.controls(id)
                    || actor.riding.is_some_and(|(id, _)| id == body.entity)
                {
                    continue;
                }
                let (at, size) = actor.bounds(&room);
                let Some(normal) = contact(at, size) else {
                    continue;
                };
                if previous.contains(&id) {
                    fall.touching_players.push(id);
                } else {
                    incoming.push((player, senses, normal));
                }
            }
            if incoming.len() > 1 {
                let assembly = obj.severed().then(|| obj.complete_collider());
                let shape = assembly.as_ref().unwrap_or(body.collider);
                incoming.sort_unstable_by_key(|(player, ..)| {
                    fall.impact.player_order(
                        (shape, center, *body.rotation),
                        *player.id,
                        &player.actor,
                        player.actor.size(&room),
                    )
                });
            }
            for (player, senses, normal) in incoming {
                let id = *player.id;
                let actor = &mut player.actor;
                if let Some(raw) = crate::creature::box_impact(
                    obj.mass,
                    &mut body.velocity.0,
                    Player::MASS,
                    actor.exertion.knocked,
                    &mut actor.velocity,
                    normal,
                ) {
                    fall.touching_players.push(id);
                    if raw > 0. && senses.take_contact() {
                        out.hurt(&time, &room, player, health::DirectHit::new(raw, 2), None);
                        electrical::touch(&mut out.commands, &room, body.object.0, center, id);
                    }
                }
            }
        }
        if speed2 < crate::creature::BOX_DAMAGE_SPEED2
            && fall.approach.length_squared()
                < crate::creature::BOX_DAMAGE_SPEED2 * SPEED_UNIT.powi(2)
        {
            continue;
        }
        targets.hit(
            &mut body,
            &room,
            &data,
            &collisions,
            (speed2, time.elapsed_secs_f64(), &mut owner),
            &mut out.commands,
        );
        if speed2 < crate::creature::BOX_DAMAGE_SPEED2 {
            continue;
        }
        let velocity = &mut body.velocity.0;
        for mut unit in &mut creatures {
            let target = &room.objects[unit.prop.0];
            if !target.enabled
                || !unit.brain.accepts_box_from(body.object.0)
                || body.fall.launch_overlaps.contains(&unit.prop.0)
            {
                continue;
            }
            let Some((at, size)) =
                target.impact_bounds((unit.position, unit.low), Some(&unit.health), unit.remains)
            else {
                continue;
            };
            if !overlaps(at, size) {
                continue;
            }
            let species = &data.entries[&target.id];
            if friendly_throw(owner, target, &species.stats, unit.remains.is_none()) {
                continue;
            }
            let player_throw = owner.take().and_then(Lifter::player);
            body.fall.finish_impact();
            unit.at(at, &room, species, (&out.data, &out.catalog))
                .hit_box(
                    &mut out.commands,
                    time.elapsed_secs_f64(),
                    (obj.mass, speed2, player_throw),
                    velocity,
                );
        }
    }
    // Multiple supports in a collapsing stack share one camera impulse.
    if shake > 0. {
        out.commands.write_message(CameraImpulse(Vec2::Y * shake));
    }
}

#[test]
#[ignore = "uses compiled furniture"]
fn launched_crate_passes_clutter_until_real_impact_then_separates_safely() {
    let region = crate::content::test_land("rbl");
    let mut wood = region.rooms[&[1, 0, 0]]
        .objects
        .iter()
        .find(|o| o.id == "woodbox")
        .unwrap()
        .clone();
    wood.size = [1., 1.];
    let mut room = crate::creature::tests::arena();
    room.objects = vec![wood; 3];
    let mut app = crate::physics::test_app();
    app.insert_resource(Gravity(Vec2::ZERO))
        .insert_resource(room)
        .init_resource::<Messages<SpatialCue>>()
        .init_resource::<Messages<crate::breakable::WallHit>>()
        .add_systems(FixedUpdate, (move_free, overlap::reconcile).chain())
        .add_systems(
            FixedPostUpdate,
            (
                capture.before(PhysicsSystems::First),
                contacts_free.after(PhysicsSystems::Last),
            ),
        );
    app.finish();
    app.cleanup();
    let world = app.world_mut();
    let clutter = [3., 6.].map(|x| {
        world
            .spawn((
                RigidBody::Static,
                Layer::Movable.layers(),
                Collider::rectangle(1., 1.),
                Position::from_xy(x, 2.),
                Prop(if x == 3. { 1 } else { 2 }),
                Falling::default(),
            ))
            .id()
    });
    world.spawn((
        Layer::solid(Collider::rectangle(1., 4.)),
        Position::from_xy(7., 2.),
    ));
    let id = world
        .spawn((
            Layer::movable(Collider::rectangle(1., 1.)),
            Position::from_xy(1., 2.),
            Prop(0),
            ColliderDensity(1.),
            GravityScale(1.),
            LinearDamping(0.),
            AngularDamping(0.),
            Falling {
                launched: true,
                lifter: Some(Lifter::Player(PlayerId::HOST)),
                ..default()
            },
            LinearVelocity(Vec2::X * 0.1),
        ))
        .id();
    for _ in 0..4 {
        app.update();
    }
    assert!(app.world().get::<Falling>(id).unwrap().launched);
    assert!(
        !app.world()
            .get::<CollisionLayers>(id)
            .unwrap()
            .interacts_with(Layer::Ledge.layers())
    );
    app.world_mut().get_mut::<LinearVelocity>(id).unwrap().x = 20.;
    for _ in 0..48 {
        app.update();
        if !app.world().get::<Falling>(id).unwrap().launched {
            break;
        }
    }
    let world = app.world();
    assert!(world.get::<Position>(id).unwrap().x > 5.7);
    assert!(!world.get::<Falling>(id).unwrap().launched);
    app.update();
    assert_eq!(
        *app.world().get::<CollisionLayers>(id).unwrap(),
        Layer::Movable.layers()
    );
    assert_eq!(
        app.world().get::<crate::physics::Separating>(id).unwrap().0,
        [clutter[1]]
    );
}

#[test]
fn box_landing_sounds_once_on_first_drop_and_not_on_rider_load() {
    #[derive(Resource, Default)]
    struct Impacts(Vec<impact::Hit>);
    let mut app = crate::physics::test_app();
    app.init_resource::<Impacts>()
        .add_systems(FixedPostUpdate, capture.before(PhysicsSystems::First))
        .add_systems(
            FixedPostUpdate,
            (|contacts: Collisions,
              barrels: impact::Barrels,
              pickups: Query<(), With<Drop>>,
              mut boxes: Query<MovingBox>,
              time: Res<Time<Fixed>>,
              mut hits: ResMut<Impacts>| {
                impact::collect(&contacts, &mut boxes, &pickups, &barrels);
                for mut body in &mut boxes {
                    let contact = support(
                        body.entity,
                        &contacts,
                        body.fall.approach,
                        body.fall.approach_spin,
                    );
                    if let (Some(hit), _) = body.fall.response(contact, time.delta_secs()) {
                        hits.0.push(hit);
                    }
                }
            })
            .after(PhysicsSystems::Last),
        );
    app.finish();
    app.cleanup();
    let world = app.world_mut();
    world.spawn((
        Layer::solid(Collider::rectangle(6., 1.)),
        Position::from_xy(0., -0.5),
    ));
    let id = world
        .spawn((
            Layer::movable(Collider::rectangle(1., 1.)),
            Position::from_xy(0., 3.),
            Prop(0),
            ColliderDensity(1.),
            GravityScale(1.),
            LinearDamping(0.),
            AngularDamping(0.),
            Falling::default(),
        ))
        .id();
    // An authored cabinet settling beside a real falling crate is quiet.
    // A room-wide startup mute would incorrectly swallow both impacts.
    let cabinet = world
        .spawn((
            Layer::movable(Collider::rectangle(1., 1.)),
            Position::from_xy(-2., 3.),
            Prop(1),
            ColliderDensity(1.),
            GravityScale(1.),
            LinearDamping(0.),
            AngularDamping(0.),
            Falling::placed(),
        ))
        .id();
    for _ in 0..crate::SIMULATION_HZ {
        app.update();
    }
    let world = app.world_mut();
    assert!(!world.get::<Falling>(cabinet).unwrap().placing);
    assert_eq!(world.resource::<Impacts>().0.len(), 1);
    let hit = &world.resource::<Impacts>().0[0];
    assert!(hit.volume > 0. && hit.shake > 0.);
    let mut speed = world.get_mut::<LinearVelocity>(id).unwrap();
    let mut riders = Riders::default();
    riders.board_player();
    let before = speed.y;
    let (loaded_mass, _) = riders.apply(1., &mut speed.y);
    assert_eq!(speed.y, before);
    world.get_mut::<ColliderDensity>(id).unwrap().0 = loaded_mass;
    world.entity_mut(id).remove::<Sleeping>();
    for _ in 0..crate::SIMULATION_HZ / 4 {
        app.update();
    }
    assert_eq!(app.world().resource::<Impacts>().0.len(), 1);
    app.world_mut().get_mut::<ColliderDensity>(id).unwrap().0 = 1.;
    app.world_mut().get_mut::<LinearVelocity>(id).unwrap().y = 14. * SPEED_UNIT;
    for _ in 0..crate::SIMULATION_HZ {
        app.update();
    }
    assert_eq!(app.world().resource::<Impacts>().0.len(), 2);
    // Pushing against a wall while supported is a distinct horizontal hit.
    app.world_mut().spawn((
        Layer::solid(Collider::rectangle(1., 4.)),
        Position::from_xy(2., 1.),
    ));
    for _ in 0..crate::SIMULATION_HZ / 2 {
        app.world_mut().get_mut::<LinearVelocity>(id).unwrap().x = 14. * SPEED_UNIT;
        app.update();
    }
    let impacts = &app.world().resource::<Impacts>().0;
    assert_eq!(impacts.len(), 3);
    assert!(impacts[2].point.x > 1.);
}

#[test]
fn rider_load_sinks_a_wooden_crate_until_dismount() {
    // woodbox is 15 kg, plav = -0.5. Positive gravity points down.
    let wood = 15. / 50.;
    let mut speed = -1.;
    let mut riders = Riders::default();
    riders.board_player();
    let (mass, share) = riders.apply(wood, &mut speed);
    assert_eq!(mass, wood + Player::MASS);
    assert_eq!(speed, -1.);
    let mut standing = Riders::default();
    standing.board_player();
    standing.add(0.5, 0.);
    assert_eq!(
        standing.apply(wood, &mut speed).0,
        wood + Player::MASS + 0.5
    );
    assert_eq!(speed, -1.);
    let size = Vec2::splat(1.5);
    let sample = |y| water::measure(vec2(0., y), size, Rotation::IDENTITY, size, |_, y| y < 0);
    let floating = sample(-0.25);
    let full = sample(-1.);
    assert!(floating.load(-0.5, share, size).gravity > 0.);
    assert!(full.load(-0.5, share, size).gravity > 0.);
    assert!(full.load(-0.5, 0., size).gravity < 0.);
    assert_eq!(floating.load(-0.5, 0., size).gravity, 0.);
    assert!(floating.load(0.5, 0., size).gravity > 0.);
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled tutorial"]
fn ladder_exit_has_one_floor_contact_and_keeps_friction() {
    use bevy::ecs::system::RunSystemOnce;

    let mut region: crate::room::Region = crate::content::test_game().decode("region").unwrap();
    let at = [1, 3, 0];
    let mut room = region.rooms.remove(&at).unwrap();
    room.objects.clear();
    assert!(room.tile(44, 0).shelf && !region.shafts.contains(&at));
    let mut app = crate::physics::test_app();
    app.finish();
    app.cleanup();
    let world = app.world_mut();
    spawn_environment(&mut world.commands(), &room, &Default::default(), default());
    world.flush();
    let id = world
        .spawn((
            Layer::movable(Collider::rectangle(1., 1.)),
            Position::from_xy(44., 1.6),
            LinearVelocity(Vec2::X),
        ))
        .id();
    for _ in 0..3 * crate::SIMULATION_HZ {
        app.update();
    }
    let world = app.world_mut();
    let pos = world.get::<Position>(id).unwrap().0;
    assert!(
        (pos.y - 1.5).abs() < 0.02 && pos.x > 44. && pos.x < 44.5,
        "{pos:?}"
    );
    assert!(world.get::<Sleeping>(id).is_some());
    let count = world
        .run_system_once(move |contacts: Collisions| contacts.collisions_with(id).count())
        .unwrap();
    assert_eq!(count, 1);
}
