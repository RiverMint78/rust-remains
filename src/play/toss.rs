//! WThrow and PhisBullet. Flight, preview and fuses use the same physics
//! steps. Durations are measured in fractional source frames.
use super::{
    hazards::proximity,
    strike::{HitEffects, WeaponStats},
    *,
};
use crate::{
    catalog::Id,
    creature::{
        passive::{Motion, water_drag},
        support::{ShelfSource, Shelves},
    },
    pip_data::{TossMotion, TossSpec},
};

pub(super) mod rigid;
mod shell;
pub(super) use shell::Supports as MineSupports;
type Supports<'a> = (&'a mut dyn ShelfSource, &'a MineSupports);
pub(super) use crate::room::mine::Shell;
pub(crate) use crate::room::mine::shell;

const RESTITUTION: f32 = 0.4;
const FLOOR_DRAG: f32 = 0.6;
const BRAKE: f32 = 2. * SPEED_UNIT;

#[derive(Clone, Copy)]
pub(super) struct ArcSpec {
    speed: f32,
    skill: f32,
    ticks: u16,
    motion: TossMotion,
    shell: Option<&'static Shell>,
}

impl TossSpec {
    fn shell(&self) -> Option<&'static Shell> {
        self.motion.placed().then(|| shell(&self.id))
    }

    // WThrow.shoot applies half the skill bonus once, including for NPCs.
    fn explosive_damage(&self, skill: f32) -> f32 {
        self.damage * (1. + (skill - 1.) * 0.5)
    }

    pub(crate) fn player_damage(&self, modifiers: &WeaponStats, sapper: f32) -> f32 {
        let scale = if self.motion.placed() {
            sapper.max(1.)
        } else {
            modifiers.damage_multiplier * modifiers.confidence
        };
        self.explosive_damage(modifiers.skill) * scale
    }

    pub(crate) fn player_effects(&self, modifiers: &WeaponStats) -> HitEffects {
        // WThrow creates a separate Mine for placed charges. Only projectiles
        // pass through Weapon.setBullet and carry the thrower's on-hit bonuses.
        if self.motion.placed() {
            return HitEffects::plain();
        }
        let mut effects = modifiers.effects;
        effects.critical.chance += (self.crit - 1.) * 0.1;
        effects.critical.multiplier = 1.;
        effects
    }
}

impl ArcSpec {
    fn lifetime(item: &TossSpec) -> u16 {
        if item.motion.placed() {
            (f32::from(item.ticks) * 0.3).floor().max(1.) as u16
        } else {
            Self::grenade_lifetime(item.ticks)
        }
    }

    fn grenade_lifetime(ticks: u16) -> u16 {
        // PhisBullet triggers when the source lifetime reaches three.
        ticks - 3
    }

    pub(super) fn new(item: &TossSpec, stats: &WeaponStats) -> Self {
        Self {
            speed: item.speed / TILE,
            skill: stats.skill * stats.confidence,
            ticks: Self::lifetime(item),
            motion: item.motion,
            shell: item.shell(),
        }
    }

    pub(super) fn launch(self, pos: Vec2, cursor: Vec2, error: f32) -> Path {
        let d = cursor - pos;
        self.launch_at(pos, d, d.to_angle() + error)
    }

    fn launch_at(self, pos: Vec2, d: Vec2, aim: f32) -> Path {
        let speed = self.speed.min((d.length() + d.y) / 10.) * self.skill;
        let angle = aim + d.x / (speed + 0.0001 / TILE) / 100.;
        Path {
            pos,
            body: Motion {
                velocity: if self.motion.placed() {
                    Vec2::ZERO
                } else {
                    Vec2::from_angle(angle) * (speed * REFERENCE_HZ)
                },
                ..default()
            },
            left: f32::from(self.ticks),
            motion: self.motion,
            shell: self.shell,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Path {
    pub(super) pos: Vec2,
    body: Motion,
    pub(super) left: f32,
    motion: TossMotion,
    shell: Option<&'static Shell>,
}

pub(super) fn can_place(room: &Room, point: Vec2, spec: &TossSpec) -> bool {
    let size = shell(&spec.id).size;
    room.clear_for(point - Vec2::Y * size.y * 0.5, size)
}

impl Path {
    fn size(&self) -> Vec2 {
        self.shell.map_or(Vec2::splat(Toss::SIZE), |body| body.size)
    }

    pub(crate) fn sticky(
        origin: Vec2,
        target: Vec2,
        speed: f32,
        skill: f32,
        ticks: u16,
        error: f32,
    ) -> Self {
        ArcSpec {
            speed: speed / TILE,
            skill,
            ticks: ticks.saturating_sub(3),
            motion: TossMotion::Sticky,
            shell: None,
        }
        .launch(origin, target, error)
    }

    pub(crate) fn unassisted(
        &mut self,
        journey: &mut Journey,
        active: &Room,
        key: &mut crate::room::RoomKey,
        dt: f32,
    ) -> Option<(Vec2, f32, bool)> {
        let room = if *key == journey.scene.at {
            active
        } else {
            journey.land.region.rooms.get(key)?
        };
        let old = self.pos;
        let impact = self.step(room, None, dt * REFERENCE_HZ);
        let limit = vec2(room.columns as f32, room.rows as f32);
        if self.left > 0. && (impact.is_none() || old.y < limit.y && self.pos.y >= limit.y) {
            let dir = if self.pos.x < 0. {
                IVec2::NEG_X
            } else if self.pos.x >= limit.x {
                IVec2::X
            } else if self.pos.y <= 0. {
                IVec2::NEG_Y
            } else {
                IVec2::Y
            };
            if let Some((next, entry)) = journey.projectile_passage(
                Some(active),
                *key,
                self.pos.clamp(Vec2::ZERO, limit),
                dir,
            ) {
                *key = next;
                self.pos = entry;
                journey.land.accept_round(next);
            } else {
                impact?;
            }
        }
        Some((self.pos, impact.unwrap_or_default(), self.left == 0.))
    }

    pub(super) fn resting(&self) -> bool {
        self.body.grounded && self.body.velocity == Vec2::ZERO
    }

    fn move_mine(
        &mut self,
        room: &Room,
        held: Option<(Vec2, telekinesis::Guidance)>,
        dt: f32,
        shelves: Option<&mut dyn ShelfSource>,
    ) -> bool {
        if let Some((cursor, guide)) = held {
            let drag = if room.wet(self.pos) { 0.8 * 0.8 } else { 0.8 };
            guide.carry(
                &mut self.body.velocity,
                cursor - self.pos,
                dt * REFERENCE_HZ,
                drag,
            );
        }
        let (pos, fallen) = self.body.mine(
            room,
            self.pos,
            self.size(),
            held.is_some(),
            dt,
            shelves.map(|s| (s, Toss::MINE_MASS)),
        );
        self.pos = pos;
        fallen
    }

    /// Advance at most to the end of the fuse. Velocities are in tiles/s.
    /// None means the projectile left the room with time left on its fuse.
    /// Otherwise return the strongest contact for the spatial sound.
    pub(super) fn step(
        &mut self,
        room: &Room,
        held: Option<(Vec2, telekinesis::Guidance)>,
        frames: f32,
    ) -> Option<f32> {
        let frames = frames.min(self.left);
        self.left -= frames;
        let impact = if self.motion.placed() {
            // The preview has no live boards.
            (!self.move_mine(room, held, frames / REFERENCE_HZ, None)).then_some(0.)
        } else {
            self.travel(room, held, frames)
        };
        // PhisBullet applies the last fuse tick before removing an escaped
        // projectile. The blast belongs to this side of the opening.
        if impact.is_none() && self.left == 0. {
            self.pos = self
                .pos
                .clamp(Vec2::ZERO, vec2(room.columns as f32, room.rows as f32));
            Some(0.)
        } else {
            impact
        }
    }

    fn travel(
        &mut self,
        room: &Room,
        held: Option<(Vec2, telekinesis::Guidance)>,
        frames: f32,
    ) -> Option<f32> {
        let dt = frames / REFERENCE_HZ;
        let velocity = &mut self.body.velocity;
        let wet = room.wet(self.pos);
        let displacement = if let Some((cursor, guide)) = held {
            let half = Vec2::splat(Toss::SIZE * 0.5);
            let limit = vec2(room.columns as f32, room.rows as f32);
            guide.carry_within(
                velocity,
                self.pos,
                cursor,
                Rect::from_corners(half, limit - half),
                frames,
                if wet { 0.8 * 0.8 } else { 0.8 },
            );
            self.body.grounded = false;
            *velocity * dt
        } else if self.motion == TossMotion::Sticky && self.body.grounded {
            return Some(0.);
        } else {
            if self.body.grounded {
                velocity.x = velocity.x.move_towards(0., BRAKE * frames);
            }
            if wet {
                water_drag(velocity, 1., frames);
                *velocity * dt
            } else {
                ranged::trajectory::ballistic_step(velocity, Vec2::NEG_Y * SPEED_UNIT, frames)
                    / REFERENCE_HZ
            }
        };
        if room.open_sky {
            self.pos += displacement;
            return (self.pos.x >= 0.
                && self.pos.x < room.columns as f32
                && self.pos.y > 0.
                && self.pos.y <= room.rows as f32)
                .then_some(0.);
        }
        let steps = swing::samples(self.pos, self.pos + displacement);
        let mut stride = displacement / steps as f32;
        let mut volume: f32 = 0.;
        for _ in 0..steps {
            for axis in 0..2 {
                if stride[axis] == 0. {
                    continue;
                }
                let mut next = self.pos;
                next[axis] += stride[axis];
                // Resolve a sealed rim as a real surface, including in the aim preview.
                let outside = next.x < 0. || next.x >= room.columns as f32 || next.y <= 0.;
                let rim = room.player_only_exits() && (outside || next.y >= room.rows as f32);
                if outside && !rim {
                    self.pos = next;
                    return None;
                }
                // A high arc can cross an open roof and fall back in.
                if !rim && (next.y >= room.rows as f32 || room.ray_blocker(next).is_none()) {
                    self.pos = next;
                    if axis == 1 {
                        self.body.grounded = false;
                    }
                    continue;
                }
                if self.motion == TossMotion::Contact {
                    self.left = 0.;
                    return Some(1.);
                }
                if self.motion == TossMotion::Sticky {
                    self.body.grounded = true;
                    *velocity = Vec2::ZERO;
                    return Some(1.);
                }
                if axis == 1 && stride.y < 0. {
                    if velocity.y.abs() <= BRAKE {
                        self.body.grounded = true;
                        velocity.y = 0.;
                        stride.y = 0.;
                        continue;
                    }
                    velocity.x *= FLOOR_DRAG;
                    stride.x *= FLOOR_DRAG;
                }
                velocity[axis] *= -RESTITUTION;
                stride[axis] = velocity[axis] * dt / steps as f32;
                volume = volume.max((velocity[axis] / SPEED_UNIT / 10.).abs());
            }
        }
        Some(volume.min(1.))
    }
}

/// A throw keeps its identity through room changes, independently of the
/// active entity and the order in which spent charges are removed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct TossId(u64);

impl TossId {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Component, Clone)]
pub(crate) struct Toss {
    pub(crate) id: TossId,
    pub(crate) gear: Id,
    path: Path,
    angle: f32,
    angular_speed: f32,
    base_offset: f32,
    damage: f32,
    radius: f32,
    effects: HitEffects,
    sense_contact: bool,
    sapper: bool,
    // A safe's room-local prop survives parking. A transfer always detaches.
    attached: Option<usize>,
    exit: Option<Exit>,
    crossed: bool,
    reload: f32,
    waiting: Option<proximity::Sensor>,
    pub(super) disarm_failures: crate::room::FailedAttempts,
}

/// The current room can only report contact. Resolve the other side once
/// its terrain is available, before removing this step's expired shots.
#[derive(Clone, Copy)]
struct Exit {
    outward: IVec2,
    velocity: Vec2,
}

// Free-standing targets have no room object index. Only Toss participates
// in charge persistence and proximity logic, even when the two overlap.
pub(crate) type Bodies<'w, 's, H = &'static Health> = Query<
    'w,
    's,
    (
        Entity,
        H,
        AnyOf<(&'static Toss, &'static summon::wild::Wild)>,
    ),
    Without<Prop>,
>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Body {
    Charge(TossId),
    Phoenix(Entity),
}

impl Body {
    pub(super) const CHARGE_FACTION: i32 = proximity::PLAYER;

    pub(crate) fn material(self) -> u8 {
        match self {
            Self::Charge(_) => 1,
            Self::Phoenix(_) => 10,
        }
    }

    pub(crate) fn faction(self) -> i32 {
        match self {
            Self::Charge(_) => Self::CHARGE_FACTION,
            Self::Phoenix(_) => 1,
        }
    }
}

pub(crate) fn living<'a>(
    bodies: &'a Bodies<'_, '_>,
) -> impl Iterator<Item = (Entity, Rect, Body)> + 'a {
    bodies.iter().filter_map(|(entity, hp, (charge, bird))| {
        if !hp.alive() {
            return None;
        }
        let (rect, kind) = match charge {
            Some(placed) => (placed.bounds(), Body::Charge(placed.id)),
            None => (bird?.bounds(), Body::Phoenix(entity)),
        };
        Some((entity, rect, kind))
    })
}

impl Toss {
    // Mine.massaMove is independent of the weight of an anchored mine.
    pub(super) const MINE_MASS: f32 = 0.05;
    pub(super) const SIZE: f32 = 30. / TILE;

    pub(super) fn mass(&self) -> f32 {
        if self.path.motion.placed() {
            Self::MINE_MASS
        } else {
            0.1
        }
    }

    /// The old room keeps the projectile's fuse, owner and any attachment.
    pub(super) fn for_departure(&self) -> Option<Self> {
        // Damage after advance leaves a destroyed charge due on the next
        // step. A spent charge has already emitted its blast or left play.
        (!self.spent()).then(|| self.clone())
    }

    /// A deployed charge keeps its live fuse. Only a mine has a proximity
    /// sensor to reset. Ordinary projectiles stay on the flight path.
    pub(super) fn for_return(&self, health: Health) -> Option<(Self, Health)> {
        // A charge that was lifted off a safe still owns its HP while
        // airborne. Its motion only gates disarming, never persistence.
        if !health.alive() || !self.placed() && self.path.motion != TossMotion::Sticky {
            return None;
        }
        let mut item = self.for_departure()?;
        if let Some(sensor) = &mut item.waiting {
            sensor.reenter(item.reload);
        }
        Some((item, health))
    }

    pub(super) fn spent(&self) -> bool {
        self.path.left == 0.
    }

    fn stuck(&self) -> bool {
        self.path.motion == TossMotion::Sticky && self.path.resting()
    }

    pub(crate) fn dangerous(&self, health: Option<&Health>) -> bool {
        !self.spent() && health.is_none_or(Health::alive)
    }

    pub(super) fn deployed(&self) -> bool {
        self.placed() || self.stuck()
    }

    pub(super) fn charge_hp(&self, data: &crate::pip_data::PipData, catalog: &Catalog) -> f32 {
        // Sticky weapons have no authored body health. Use the same casing
        // as a placed mine, not the inventory's default weapon durability.
        let entry = if self.path.motion == TossMotion::Sticky {
            &data.entries[&GoodKind::Weapon]["mine"]
        } else {
            data.entry(catalog.get(self.gear))
        };
        entry.max_hp as f32
    }

    pub(super) fn placed(&self) -> bool {
        self.path.motion.placed()
    }

    pub(super) fn outward(&self) -> Option<IVec2> {
        self.exit.map(|exit| exit.outward)
    }

    pub(super) fn resolve_exit(
        &mut self,
        journey: &Journey,
        active: Option<&Room>,
        from: crate::room::RoomKey,
        dir: IVec2,
    ) -> Option<(crate::room::RoomKey, Vec2)> {
        let hull = self.passage_bounds();
        let exit = journey.passage_at(active, from, hull.center(), hull.size(), dir);
        if let Some(Boundary::Passage(to, center)) = exit {
            self.enter_room(center);
            Some((to, center))
        } else {
            self.blocked_exit(matches!(exit, Some(Boundary::Fall)));
            None
        }
    }

    /// Floor-skimming PhisBullets move by point samples. Their larger
    /// selection box can overlap the floor even in a clear passage.
    fn passage_bounds(&self) -> Rect {
        if self.placed() {
            self.bounds()
        } else {
            Rect::from_center_size(self.center(), Vec2::splat(1. / TILE))
        }
    }

    fn enter_room(&mut self, center: Vec2) {
        let Some(exit) = self.exit.take() else { return };
        let thrown = self.path.body.thrown;
        self.attached = None;
        self.path.pos = center - (self.passage_bounds().center() - self.path.pos);
        self.path.body = Motion::default();

        self.crossed = true;
        self.path.body.velocity = exit.velocity;
        self.path.body.thrown = thrown;
    }

    fn blocked_exit(&mut self, fall: bool) {
        let Some(exit) = self.exit.take() else { return };
        if self.placed() && !fall {
            self.path.pos.y -= self.bounds().min.y;
            self.path.body.velocity.y = 0.;
            self.path.body.grounded = true;
            return;
        }
        // A high ballistic arc is still allowed to fall back into the room.
        if fall || exit.outward != IVec2::Y {
            self.path.left = 0.;
        }
    }

    fn move_charge(
        &mut self,
        room: &Room,
        held: Option<(Vec2, telekinesis::Guidance)>,
        dt: f32,
        mut supports: Option<Supports<'_>>,
    ) {
        let before = self.path.body;
        let old = self.path.pos;
        let shelves = supports
            .as_mut()
            .map(|(s, _)| &mut **s as &mut dyn ShelfSource);
        if self.path.move_mine(room, held, dt, shelves) {
            self.exit = Some(Exit {
                outward: IVec2::NEG_Y,
                velocity: self.path.body.velocity,
            });
            self.base_offset = 0.;
            return;
        }
        if held.is_none()
            && before.velocity.y <= 0.
            && let Some((_, mines)) = &supports
        {
            mines.land(&mut self.path, old, room);
        }
        if self.path.body.grounded {
            self.angular_speed = 0.;
            (self.angle, self.base_offset) = self.path.incline(room, supports.map(|(s, _)| &*s));
        } else {
            self.base_offset = 0.;
        }
    }

    fn flight_exit(&mut self, room: &Room) {
        if self.spent() || room.open_sky || self.attached.is_some() {
            return;
        }
        let limit = vec2(room.columns as f32, room.rows as f32);
        let velocity = self.path.body.velocity;
        // Only the actual projectile can transfer; Path is also used by
        // the local trajectory preview and never queries another room.
        let outward = IVec2::from_array([0, 1].map(|axis| {
            let p = self.path.pos[axis];
            let v = velocity[axis];
            if p <= 0. && v < 0. {
                -1
            } else if p >= limit[axis] && v > 0. {
                1
            } else {
                0
            }
        }));
        if outward != IVec2::ZERO {
            self.exit = Some(Exit { outward, velocity });
        }
    }

    fn tick_charge(
        &mut self,
        spec: &TossSpec,
        frames: f32,
        carried: bool,
        near: impl FnOnce(&mut proximity::Scan) -> bool,
        mut sound: impl FnMut(Vec2, &str, f32),
    ) {
        // Reload and sensor wake run in parallel. A remote trigger issued
        // during reload starts counting at the exact end of that delay.
        let armed = (frames - self.reload).max(0.);
        self.reload = (self.reload - frames).max(0.);
        if self.waiting.is_none() {
            if hazards::advance_fuse(&mut self.path.left, armed) && !spec.warning.is_empty() {
                sound(self.path.pos, &spec.warning, 1.);
            }
            if self.spent() {
                self.exit = None;
            }
            return;
        }
        // Sample the feet after movement, never on the outgoing side of a seam.
        if self.exit.is_some() || spec.motion != TossMotion::Proximity {
            return;
        }
        let feet = self.foot();
        if let Some(sensor) = &mut self.waiting
            && sensor
                .check_with(frames, spec, feet, proximity::PLAYER, carried, |scan| {
                    near(scan).then_some(proximity::Trip::Other)
                })
                .is_some()
        {
            self.trigger();
        }
    }

    pub(super) fn step_offscreen(
        &mut self,
        hp: Option<Health>,
        room: &Room,
        spec: &TossSpec,
        frames: f32,
        supports: Option<Supports<'_>>,
        opponent: impl FnOnce(Vec2, i32) -> bool,
        near: impl FnOnce(&mut proximity::Scan) -> bool,
        sound: &mut impl FnMut(&str, f32),
    ) -> Option<burst::Burst> {
        if self.spent() {
            return None;
        }
        if hp.is_some_and(|hp| !hp.alive()) {
            self.path.left = 0.;
            return Some(self.burst(spec));
        }
        let from = self.path.pos;
        self.simulate(
            room,
            spec,
            frames,
            supports,
            None,
            None,
            opponent,
            near,
            |_, key, volume| sound(key, volume),
        )?;
        if let Some(speed) = self.water_entry(room, from) {
            sound("fall_item_water", speed / 10.);
        }
        self.spent().then(|| self.burst(spec))
    }

    /// Both active and neighbouring rooms move once per physics step.
    fn simulate(
        &mut self,
        room: &Room,
        spec: &TossSpec,
        frames: f32,
        supports: Option<Supports<'_>>,
        held: Option<(Vec2, telekinesis::Guidance)>,
        target: Option<(usize, Rect)>,
        opponent: impl FnOnce(Vec2, i32) -> bool,
        near: impl FnOnce(&mut proximity::Scan) -> bool,
        sound: impl FnMut(Vec2, &str, f32),
    ) -> Option<()> {
        if self.spent() {
            return Some(());
        }
        let dt = frames / REFERENCE_HZ;
        if held.is_some() {
            self.attached = None;
        } else if self.attached.is_some() {
            self.angular_speed = 0.;
        }
        if !self.rigid() {
            self.angle += self.angular_speed * dt;
            if !self.placed() {
                return self.tick_flight(room, spec, frames, held, target, opponent, sound);
            }
            self.move_charge(room, held, dt, supports);
        }
        self.tick_charge(spec, frames, held.is_some(), near, sound);
        Some(())
    }

    /// A flight outside the room expires silently unless a transfer
    /// takes ownership of the remaining fuse.
    fn tick_flight(
        &mut self,
        room: &Room,
        spec: &TossSpec,
        frames: f32,
        held: Option<(Vec2, telekinesis::Guidance)>,
        target: Option<(usize, Rect)>,
        opponent: impl FnOnce(Vec2, i32) -> bool,
        mut sound: impl FnMut(Vec2, &str, f32),
    ) -> Option<()> {
        let previous = self.path.pos;
        let Some(volume) = self.path.step(room, held, frames) else {
            if held.is_none() {
                self.flight_exit(room);
            }
            if self.exit.is_none() {
                self.path.left = 0.;
            }
            return None;
        };
        if held.is_none() && previous.y < room.rows as f32 && self.path.pos.y >= room.rows as f32 {
            self.flight_exit(room);
        }
        // PhisBullet.run checks the selected Box after horizontal
        // movement and before vertical collision, even for wall safes.
        if spec.motion == TossMotion::Sticky
            && held.is_none()
            && self.attached.is_none()
            && let Some((target, bounds)) = target
            && bounds.contains(vec2(self.path.pos.x, previous.y))
        {
            self.attached = Some(target);
            self.path.pos.y = previous.y;
            self.path.body.velocity = Vec2::ZERO;
            self.path.body.grounded = true;
        }
        if held.is_none() && matches!(spec.motion, TossMotion::Free | TossMotion::Contact) {
            if self.path.resting() {
                self.angular_speed = 0.;
            }
            self.angle -= (self.path.body.velocity.x / SPEED_UNIT * frames).to_radians();
        }
        if volume > 0. && !spec.fall.is_empty() {
            sound(self.path.pos, &spec.fall, volume);
        }
        // PhisBullet.sensor samples the endpoint of each flight step. Crossing
        // first hands the live fuse to the room that owns the next sample.
        if self.exit.is_none() && (self.sense_contact || room.open_sky) {
            let faction = match self.effects.periodic {
                Some(Periodic::CreatureBlast(faction)) => faction,
                _ => proximity::PLAYER,
            };
            if opponent(self.path.pos, faction) {
                self.path.left = 0.;
            }
        }
        Some(())
    }

    fn water_entry(&self, room: &Room, from: Vec2) -> Option<f32> {
        let speed = -self.path.body.velocity.y / SPEED_UNIT;
        (speed > 5. && room.wet(self.path.pos) != room.wet(from)).then_some(speed)
    }

    pub(super) fn burst(&self, spec: &TossSpec) -> burst::Burst {
        burst::Burst {
            area: spec.area,
            repeat: false,
            visual: burst::BlastFx::thrown(spec),
            attached: self.attached,
            center: if spec.motion.placed() {
                proximity::blast_center(self.foot())
            } else {
                self.path.pos
            },
            radius: self.radius,
            damage: self.damage,
            knock: spec.knock,
            force: spec.force,
            kind: spec.kind,
            effects: self.effects,
        }
    }

    pub(crate) fn is_grenade(&self) -> bool {
        self.radius > 0. && !self.path.motion.placed() && self.path.left > 0.
    }

    pub(super) fn vulnerable(&self, kind: u8) -> bool {
        kind != 7 && !(self.sapper && matches!(kind, 4 | 6))
    }

    // A destroyed casing stays in the list until the fuse step. A later
    // contact cannot damage it again or spend penetration on it.
    pub(super) fn hit_charge(
        &self,
        hp: &mut Health,
        kind: u8,
        damage: impl FnOnce() -> f32,
    ) -> bool {
        if !hp.alive() || !self.vulnerable(kind) {
            return false;
        }
        hp.hurt(damage().max(0.));
        true
    }

    pub(crate) fn bounds(&self) -> Rect {
        if self.rigid() {
            let hull = self
                .path
                .shell
                .unwrap()
                .bounds(Rotation::radians(self.angle));
            return Rect::from_corners(self.center() + hull.min, self.center() + hull.max);
        }
        Rect::from_center_size(self.center(), self.path.size())
    }

    /// WThrow gives a mine a level-one mechanism until it trips. A timed
    /// charge exposes the same mechanism when stuck, without pausing its fuse.
    pub(crate) fn mechanism(&self, health: Option<&Health>) -> Option<crate::room::Trap> {
        if self.spent()
            || !health.is_some_and(Health::alive)
            || !(self.waiting.is_some() || self.stuck())
        {
            return None;
        }
        Some(crate::room::Trap {
            failures: self.disarm_failures,
            ..crate::room::Trap::mine(1)
        })
    }

    pub(super) fn trigger(&mut self) {
        self.waiting = None;
        if self.path.motion == TossMotion::Sticky {
            self.path.left = 0.;
        }
    }

    pub(crate) fn foot(&self) -> Vec2 {
        if self.path.motion.placed() {
            vec2(self.center().x, self.bounds().min.y)
        } else {
            self.center()
        }
    }

    pub(crate) fn center(&self) -> Vec2 {
        self.path.pos
    }
    pub(super) fn selectable(&self) -> bool {
        // PhisBullet.onCursor stops at liv <= 5 for airborne projectiles.
        // Deployed explosives stay targetable until the detonation.
        self.path.left > if self.deployed() { 0. } else { 2. }
    }
    pub(super) fn push(&mut self, impulse: Vec2) -> Vec2 {
        self.launch(self.path.body.velocity + impulse, 45);
        self.path.body.velocity
    }

    pub(super) fn box_contact(&mut self, mass: f32, speed2: f32, velocity: &mut Vec2) -> f32 {
        crate::creature::box_contact(
            mass,
            speed2,
            velocity,
            Some((self.mass(), &mut self.path.body.velocity, 1.)),
        )
    }

    pub(super) fn launch(&mut self, velocity: Vec2, frames: u8) {
        self.path.body.launch(velocity, frames);
        self.attached = None;
    }

    #[cfg(feature = "client")]
    pub(crate) fn frame(&self, spec: &TossSpec) -> usize {
        if self.waiting.is_some() || self.reload > 0. {
            return usize::from(self.reload <= 1.);
        }
        (f32::from(ArcSpec::lifetime(spec)) - self.path.left) as usize
            + usize::from(spec.motion.placed())
    }

    pub(crate) fn pose(&self) -> (Vec2, f32) {
        let center = self.path.pos;
        let pivot = if let Some(shell) = self.path.shell {
            let base = if self.path.motion == TossMotion::Proximity {
                Vec2::Y * (shell.size.y * 0.5)
            } else {
                Vec2::ZERO
            };
            center + Vec2::Y * self.base_offset - base
                + Rot2::radians(self.angle) * (shell.origin + base)
        } else {
            center
        };
        (pivot, self.angle)
    }

    fn shell_pose(&self, shell: &Shell) -> (Vec2, Rotation) {
        let (pivot, angle) = self.pose();
        let rotation = Rotation::radians(angle);
        (pivot - rotation * shell.origin, rotation)
    }

    /// GUI.setCelObj follows the visible projectile or the base of a mine.
    /// The interaction range and blast origin still use the simulated foot.
    #[cfg(any(feature = "client", test))]
    pub(crate) fn label_anchor(&self) -> Vec2 {
        let Some(shell) = self.path.shell else {
            return self.pose().0;
        };
        let (center, rotation) = self.shell_pose(shell);
        center + Vec2::Y * shell.bounds(rotation).min.y
    }

    /// Pointer hits follow the visible pose. A charge keeps its shell even
    /// in flight, when it no longer acts as a support for other bodies.
    pub(super) fn contains_pointer(&self, point: Vec2) -> bool {
        match self.path.shell {
            Some(shell) => {
                let (center, rotation) = self.shell_pose(shell);
                shell.contains_local(rotation.inverse() * (point - center))
            }
            None => (point - self.pose().0).abs().max_element() < Self::SIZE * 0.5,
        }
    }

    pub(super) fn new(
        gear: Id,
        spec: &TossSpec,
        stats: &Vitals,
        modifiers: &WeaponStats,
        start: Vec2,
        cursor: Vec2,
        running: bool,
    ) -> Self {
        let error = Self::deviation(spec, modifiers.skill, modifiers.mazil);
        let path = ArcSpec::new(spec, modifiers).launch(start, cursor, error);
        let mut effects = spec.player_effects(modifiers);
        effects.owner = modifiers.effects.owner;
        effects.source_gear = Some(gear);
        let sapper = stats.bonuses.value("sapper", 1.);
        let damage = spec.player_damage(modifiers, sapper);
        let mut item = Self::launched(gear, spec, path, damage, effects);
        item.radius *= stats.bonuses.value("explRadMult", 1.);
        if spec.motion.placed() {
            item.sapper = sapper > 1.;
        } else {
            item.effects
                .apply_round(None, WeaponStats::bypass_chance(stats, spec.crit));
            item.sense_contact = !running && stats.bonuses.value("grenader", 0.) > 0.;
        }
        item
    }

    /// WThrow.shoot uses the thrower's skill. Player perks, inventory and
    /// damage credit do not follow a grenade thrown by an enemy.
    pub(crate) fn enemy(
        gear: Id,
        spec: &TossSpec,
        origin: Vec2,
        target: Vec2,
        skill: f32,
        level: f32,
        faction: i32,
    ) -> Self {
        let arc = ArcSpec {
            speed: spec.speed / TILE,
            skill,
            ticks: ArcSpec::lifetime(spec),
            motion: spec.motion,
            shell: spec.shell(),
        };
        let path = arc.launch(origin, target, Self::deviation(spec, skill, 0.));
        Self::hostile(
            gear,
            spec,
            path,
            spec.explosive_damage(skill),
            level,
            faction,
        )
    }

    /// UnitDamager fixes the barrel straight down. The lateral target
    /// changes WThrow's speed and drift without aiming the barrel sideways.
    pub(super) fn from_trap(
        gear: Id,
        spec: &TossSpec,
        origin: Vec2,
        device: &crate::room::Device,
    ) -> Self {
        // UnitDamager.putLoc shortens only the mounted grenade's fuse.
        const MOUNTED_FUSE: u16 = 45;
        let arc = ArcSpec {
            speed: spec.speed / TILE,
            skill: 1.,
            ticks: ArcSpec::grenade_lifetime(MOUNTED_FUSE),
            motion: spec.motion,
            shell: spec.shell(),
        };
        let offset = vec2((fastrand::f32() * 80. - 40.) / TILE, 0.);
        let aim = -std::f32::consts::FRAC_PI_2 + Self::deviation(spec, 1., 0.);
        Self::hostile(
            gear,
            spec,
            arc.launch_at(origin, offset, aim),
            device.grenade_damage(spec),
            device.difficulty,
            device.faction,
        )
    }

    fn hostile(
        gear: Id,
        spec: &TossSpec,
        path: Path,
        damage: f32,
        level: f32,
        faction: i32,
    ) -> Self {
        let mut effects = HitEffects::plain();
        effects.critical = Critical::thrown(spec.crit, level);
        effects.periodic = Some(Periodic::CreatureBlast(faction));
        Self::launched(gear, spec, path, damage, effects)
    }

    fn deviation(spec: &TossSpec, skill: f32, aim_error: f32) -> f32 {
        (fastrand::f32() - 0.5) * (spec.deviation / (skill + 0.01) + aim_error).to_radians()
    }

    fn launched(
        gear: Id,
        spec: &TossSpec,
        path: Path,
        damage: f32,
        mut effects: HitEffects,
    ) -> Self {
        effects.decal = spec.decal;
        effects.inflict(spec.status, spec.chance, spec.power);
        let placed = spec.motion.placed();
        Self {
            id: TossId::new(),
            gear,
            path,
            angle: 0.,
            angular_speed: 0.,
            base_offset: 0.,
            damage: if placed {
                proximity::mine_damage(damage, 0., fastrand::f32())
            } else {
                damage
            },
            sapper: false,
            radius: spec.radius / TILE,
            effects,
            sense_contact: false,
            attached: None,
            exit: None,
            crossed: false,
            reload: if placed { 75. } else { 0. },
            waiting: placed.then(proximity::Sensor::placed),
            disarm_failures: default(),
        }
    }
}

type Detonators<'w, 's> = (
    devices::Residents<'w, 's>,
    Query<
        'w,
        's,
        (
            Entity,
            &'static Prop,
            &'static Position,
            Option<&'static Rotation>,
        ),
    >,
    Shelves<'w, 's>,
    Local<'s, shell::Supports>,
);

pub(super) fn advance(
    (time, room): (Res<Time<Fixed>>, Res<Room>),
    (data, catalog): (Res<crate::pip_data::PipData>, Res<Catalog>),
    mut flying: Query<(Entity, &mut Toss, Option<&Health>)>,
    (residents, boxes, mut shelves, mut mines): Detonators,
    mut players: Query<(&PlayerId, &Player, &Vitals, &Inventory, LiftAim, &mut Focus)>,
    mut commands: Commands,
    mut sound: MessageWriter<SpatialCue>,
    mut bursts: MessageWriter<burst::Burst>,
) {
    let sticky_target = |entity| {
        let (_, prop, pos, _) = boxes.get(entity).ok()?;
        let obj = &room.objects[prop.0];
        (obj.sticky_target && obj.enabled && !obj.opened && !obj.broken)
            .then(|| (prop.0, Rect::from_center_size(pos.0, obj.size.into())))
    };
    if flying
        .iter()
        .any(|(_, item, _)| item.path.motion == TossMotion::Proximity)
    {
        let grips = Focus::held_entities(players.iter().map(|(.., focus)| focus));
        let carried = |id| grips.contains(&id);
        shelves.sample(&room, carried);
        mines.sample(&room, carried, &boxes, &flying);
    }
    for (entity, mut item, health) in &mut flying {
        if health.is_some_and(|hp| !hp.alive()) {
            item.path.left = 0.;
        }
        let spec = &data.toss[catalog.get(item.gear).name.as_ref()];
        let waiting = item.waiting.is_some();
        let from = item.path.pos;
        let mut held = None;
        let mut target = None;
        // The thrower owns the remote and sticky aim. A different player
        // can take physical control without taking ownership of the fuse.
        for (id, _, _, bag, aim, focus) in &players {
            if item.effects.credits_player() && *id == item.effects.owner {
                if spec.motion == TossMotion::Sticky {
                    target = focus.selected.and_then(sticky_target);
                } else if spec.motion == TossMotion::Remote
                    && waiting
                    && aim.input.pressed(Action::Reload)
                    && bag.held() == Some(item.gear)
                {
                    item.trigger();
                }
            }
            if focus.carried == Some(entity) {
                held = Some((aim.point().unwrap_or(from), focus.guide));
                let turn = focus.turn_rate(entity);
                if spec.motion == TossMotion::Proximity {
                    if turn != 0. && waiting {
                        item.trigger();
                    }
                } else {
                    item.angular_speed = turn;
                }
            }
        }
        let vanished = item
            .simulate(
                &room,
                spec,
                time.delta_secs() * REFERENCE_HZ,
                Some((&mut shelves, &mines)),
                held,
                target,
                |point, side| {
                    residents.contains_opponent(
                        &room,
                        point,
                        side,
                        players.iter().map(|(_, actor, stats, ..)| (actor, stats)),
                    )
                },
                |scan| residents.near_placement(&room, scan),
                |pos, key, volume| sound_at(&mut sound, pos, key, volume),
            )
            .is_none();
        if waiting && item.waiting.is_none() {
            for (.., mut focus) in &mut players {
                focus.end_interaction(entity);
            }
        }
        if item.outward().is_some() {
            continue;
        }
        if !vanished && let Some(speed) = item.water_entry(&room, from) {
            sound_at(&mut sound, item.path.pos, "fall_item_water", speed / 10.);
            commands.write_message(MotionEvent::Splash {
                position: item.path.pos,
                width: 0.,
                speed,
                count: 5,
            });
        }
        if !vanished && !item.spent() {
            if health.is_none() && item.stuck() {
                commands
                    .entity(entity)
                    .insert(Health(item.charge_hp(&data, &catalog)));
            }
            continue;
        }
        for (.., mut focus) in &mut players {
            focus.forget(entity);
        }
        commands.entity(entity).despawn();
        if !vanished {
            item.burst(spec)
                .emit(spec.pulses, &mut commands, &mut bursts);
        }
    }
}

// Both flight and rigid motion must finish before routing this step's exits.
pub(super) fn transfer(
    mut commands: Commands,
    room: Res<Room>,
    mut journey: ResMut<Journey>,
    mut flying: Query<(Entity, &mut Toss, Option<&Health>)>,
    mut players: Query<&mut Focus>,
) {
    let from = journey.scene.at;
    for (entity, mut item, hp) in &mut flying {
        let Some(dir) = item.outward() else { continue };
        let first = !item.crossed;
        if let Some((to, center)) = item.resolve_exit(&journey, Some(&room), from, dir) {
            let entrance = (first && item.effects.credits_player())
                .then(|| crate::creature::Pursuit::through(from, center));
            journey
                .land
                .move_toss(to, item.clone(), hp.copied(), entrance);
        } else if !item.spent() {
            continue;
        }
        for mut focus in &mut players {
            focus.forget(entity);
        }
        commands.entity(entity).despawn();
    }
}

#[cfg(test)]
#[path = "../../tests/unit/play/toss.rs"]
mod tests;
