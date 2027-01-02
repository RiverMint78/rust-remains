//! WClub.actions shares a clock but traces three distinct paths. The moving
//! arc and thrust sweep the displayed stroke. A continuous tool makes
//! contact once on its last reference frame.
use super::strike::{
    AUDIBLE_DECALS, Avoidance, Blow, Contacts, HitArea, HitEffects, Impact, Reaction, WeaponStats,
};
use super::*;
use crate::{
    catalog::{Definition, Id},
    creature::Incoming,
    magazine::AttackError,
    pip_data::{PipData, SATS_MELEE_OFFSET, SATS_MELEE_RADIUS, SwingMotion, SwingSpec},
};
use std::f32::consts::{FRAC_PI_2, FRAC_PI_6, PI};

#[derive(Component, Default, Clone)]
pub(crate) struct Swing {
    pub id: Option<Id>,
    pub origin: Vec2,
    pub previous: Vec2,
    pub angle: f32,
    pub side: f32,
    pub trail: f32,
    pub empowered: bool,
    /// Visible pivot, independent of the unconstrained follow spring.
    pub display: Vec2,
    /// WClub selects wind-up/contact on the outer timeline while the
    /// child animation continues across repeated cycles.
    pub action: Option<bool>,
    pub age: f32,
    pub spinning: bool,
    combo: Combo,
    repeat_lock: bool,
    cycle: Option<Cycle>,
}

impl Swing {
    pub(super) fn translate(&mut self, delta: Vec2) {
        self.origin += delta;
        self.previous += delta;
        self.display += delta;
        if let Some(cycle) = &mut self.cycle {
            // The sweep starts at the translated grip, never across the room.
            // Only the first component of a pose is a point. The second is a direction.
            cycle.trace.previous.0 += delta;
            cycle.cursor += delta;
            cycle.trace.aim = cycle.cursor.floor().as_ivec2();
            cycle.trace.crossed.clear();
            cycle.trace.designated = None;
        }
    }

    pub(super) fn move_to(&mut self, center: Vec2) {
        self.origin = center;
        self.previous = center;
        self.display = center;
        self.stop_attack();
    }

    pub(super) fn stop_attack(&mut self) {
        self.cycle = None;
        self.spinning = false;
        self.action = None;
        self.trail = 0.;
        self.empowered = false;
    }

    pub(super) fn attacking(&self) -> Option<Id> {
        self.id.filter(|_| self.cycle.is_some())
    }

    // Weapon.attack retries a held trigger every frame. WClub.shoot alone
    // arms t_auto, so a blocked pull cannot spend a semi-automatic swing.
    fn pull(&mut self, trying: bool, repeat: bool, pressed: bool) -> bool {
        // Like a semi-automatic gun, a fresh physical press can rearm
        // in the same step as release. The active cycle still owns recovery.
        self.repeat_lock &= trying && !pressed;
        trying && (repeat || !self.repeat_lock)
    }
}

// WClub's counters are measured against the authored 30 Hz timeline.
// The fourth accepted start counts even if no collision occurred.
#[derive(Default, Clone)]
pub(crate) struct Combo {
    count: u8,
    remaining: f32,
}

impl Combo {
    pub(crate) fn tick(&mut self, dt: f32) {
        self.remaining = (self.remaining - dt).max(0.);
    }

    pub(crate) fn start(&mut self, duration: f32) -> bool {
        if self.remaining <= 0. {
            self.count = 0;
        }
        self.remaining = duration.trunc() + 20.;
        self.count = (self.count + 1) % 4;
        self.count == 0
    }

    pub(crate) fn interrupt(&mut self, frames_left: f32) {
        // An early second press breaks the sequence. Near the end of the
        // animation it is ignored and never queues a future swing.
        if frames_left > 10. {
            self.count = 0;
        }
    }
}

/// WClub pauses the first active frame while a held action gathers power.
/// The cap is proportional to the action's duration, including water and skill.
#[derive(Default, Clone)]
struct Charge(f32);

impl Charge {
    fn advance(&mut self, dt: f32, duration: f32, held: bool) -> Option<f32> {
        self.0 += dt;
        let limit = duration * 2.15;
        (held && self.0 < limit).then_some(self.0 / limit)
    }
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Targets<'w, 's> {
    props: Contacts<'w, 's>,
    bodies: toss::Bodies<'w, 's>,
    avoidance: Avoidance<'w, 's>,
}

#[derive(Clone)]
struct Cycle {
    order: Option<sats::OrderId>,
    trace: Trace,
    effects: HitEffects,
    damage: f32,
    impulse: Vec2,
    cursor: Vec2,
    duration: f32,
    elapsed: f32,
    charge: Option<Charge>,
    power: f32,
    last_sample: i32,
    sounded: bool,
}

// Bullet.parr and tilehit belong to the whole swing, not a sample or a frame.
#[derive(Default, Clone)]
struct Trace {
    previous: (Vec2, Vec2),
    designated: Option<Entity>,
    aim: IVec2,
    crossed: Vec<Entity>,
    hit_wall: bool,
}

// World.maxdelta bounds the distance between two samples in either axis.
pub(crate) fn samples(a: Vec2, b: Vec2) -> u32 {
    ((b - a).abs().max_element() * TILE / 9.).floor() as u32 + 1
}

pub(crate) struct SweepStep<'a> {
    room: &'a Room,
    origin: Vec2,
    previous: Vec2,
    pub point: Vec2,
    clear: Option<bool>,
}

impl SweepStep<'_> {
    pub(crate) fn visible(&mut self) -> bool {
        *self
            .clear
            .get_or_insert_with(|| self.room.line_open(self.origin, self.point))
    }

    // The edge of a compound shape can be behind cover even when the
    // original point sample is exposed. The tip must still touch the shape.
    pub(crate) fn contact(&mut self, test: impl Fn(Vec2, Vec2) -> Option<Vec2>) -> Option<Vec2> {
        let at = test(self.previous, self.point)?;
        if at == self.point {
            return self.visible().then_some(at);
        }
        if self.room.ray_blocker(at).is_none() && self.room.line_open(self.origin, at) {
            return Some(at);
        }
        if self.visible() {
            return test(self.point, self.point);
        }
        None
    }
}

pub(crate) fn sweep_steps(
    room: &Room,
    origin: Vec2,
    a: Vec2,
    b: Vec2,
) -> impl Iterator<Item = SweepStep<'_>> {
    let n = samples(a, b);
    let mut previous = a;
    (1..=n).map(move |i| {
        let point = a.lerp(b, i as f32 / n as f32);
        SweepStep {
            room,
            origin,
            previous: std::mem::replace(&mut previous, point),
            point,
            clear: None,
        }
    })
}

/// WClub.lineCel aims an arc at its final sample. Spears and powered
/// tools use UnitPlayer.lineCel, which keeps the exact cursor in open air.
pub(crate) fn clipped(room: &Room, from: Vec2, to: Vec2, arc: bool) -> Vec2 {
    let n = samples(from, to);
    let mut p = to;
    for i in 1..n {
        p = from.lerp(to, i as f32 / n as f32);
        if room.ray_blocker(p).is_some() {
            return p;
        }
    }
    if arc { p } else { to }
}

impl Trace {
    fn sweep(
        &mut self,
        room: &Room,
        targets: &mut Targets<'_, '_>,
        spec: &SwingSpec,
        (origin, offset, dir): (Vec2, Vec2, Vec2),
        (owner, selected): (PlayerId, Option<Entity>),
        mut hit: impl FnMut(Vec2, Option<Impact>, u32, Vec2),
    ) {
        // A thrust advances the contact segment. Weapon.isLine still
        // tests from the floating grip, even when the tip crossed a wall.
        let pose = (origin + offset, dir);
        let previous = std::mem::replace(&mut self.previous, pose);
        for (a, b) in segments(spec, previous, pose) {
            let direction = (b - a).normalize_or_zero();
            let mut contact = |point, target, wear| hit(point, target, wear, direction);
            for mut step in sweep_steps(room, origin, a, b) {
                let point = step.point;
                if let Some((cell, tile)) = room.solid_at(point) {
                    // WClub locks the aimed cell at wind-up. A grate can take
                    // this blow without shielding a unit under the same arc.
                    let blocks = room.blocks_ray(tile);
                    let strike = match spec.motion {
                        SwingMotion::Arc => cell == self.aim,
                        SwingMotion::Thrust | SwingMotion::Continuous => blocks,
                    };
                    if !self.hit_wall && strike && step.visible() {
                        self.hit_wall = true;
                        contact(point, Some(Impact::Wall(cell, point)), 1);
                    }
                    if blocks {
                        continue;
                    }
                }
                // One sample can touch several bodies. Bullet.udar remembers
                // each one for the rest of the stroke, even on the final sample.
                for (entity, bounds) in
                    strike::melee_bodies(&targets.bodies, targets.avoidance.teammates(owner))
                {
                    if !bounds.contains(point) || self.crossed.contains(&entity) || !step.visible()
                    {
                        continue;
                    }
                    self.crossed.push(entity);
                    contact(point, Some(Impact::creature(entity, point, dir)), 1);
                }
                for candidate in &targets.props {
                    let (entity, prop) = (candidate.entity, candidate.prop);
                    if self.crossed.contains(&entity) {
                        continue;
                    }
                    let obj = &room.objects[prop.0];
                    let Some((hit_center, size)) = candidate.bounds(obj, HitArea::Silhouette)
                    else {
                        continue;
                    };
                    let shape = obj.hit_shape(size);
                    let Some(point) = step.contact(|from, to| {
                        shape.contact(hit_center, candidate.rotation, from, to)
                    }) else {
                        continue;
                    };
                    if candidate.activates(obj, spec.kind) {
                        self.crossed.push(entity);
                        contact(point, Some(Impact::Switch(prop.0, point)), 1);
                        continue;
                    }
                    let Some(health) = candidate.health else {
                        continue;
                    };
                    if obj.opened && !obj.mechanical_trap() {
                        continue;
                    }
                    if obj.kind == Kind::Container
                        && spec.crack
                        && selected == Some(entity)
                        && obj.lock.level > 0
                        && obj.lock.kind <= 1
                        && !obj.broken
                    {
                        self.crossed.push(entity);
                        let wear = if spec.destroy - obj.threshold >= health.0 {
                            1 + obj.montdam
                        } else {
                            1
                        };
                        contact(point, Some(Impact::Container(entity, point)), wear);
                        continue;
                    }
                    if !candidate.melee_target(obj) {
                        continue;
                    }
                    let reaction = candidate.remains.is_none().then(|| {
                        let attack = if self.designated == Some(entity) {
                            Incoming::Locked
                        } else {
                            Incoming::Swing { rapid: spec.rapid }
                        };
                        targets
                            .avoidance
                            .assess(entity, obj, spec.kind, direction, attack)
                    });
                    // A rejected hull sample never reached Unit.udarBullet.
                    if matches!(reaction, Some(Reaction::Transparent)) {
                        continue;
                    }
                    self.crossed.push(entity);
                    if matches!(reaction, Some(Reaction::Sidestep | Reaction::Immune)) {
                        if matches!(reaction, Some(Reaction::Sidestep)) {
                            targets.avoidance.miss(entity, hit_center);
                        }
                        contact(point, None, 0);
                        continue;
                    }
                    let direction = if obj.is_turret() {
                        crate::creature::Turret::melee_approach(hit_center, origin)
                    } else {
                        direction
                    };
                    contact(point, Some(Impact::creature(entity, point, direction)), 1);
                }
            }
        }
    }
}

const THRUST_TRAVEL: f32 = 100. / TILE;

pub(crate) fn active(motion: SwingMotion, remaining: f32, duration: f32) -> bool {
    if motion == SwingMotion::Continuous {
        remaining == 1.
    } else {
        remaining >= duration / 2. && remaining < duration * 5. / 6.
    }
}

// Both clocks must sample full extension before recovery, even if a
// fractional attack duration puts the midpoint between two updates.
pub(crate) fn progress(remaining: f32, duration: f32, dt: f32) -> f32 {
    let half = duration * 0.5;
    if remaining >= half && remaining - dt < half {
        0.5
    } else {
        1. - remaining / duration
    }
}

fn phase(p: f32) -> f32 {
    if p <= 1. / 6. {
        -1.5 * p
    } else if p <= 0.5 {
        -0.25 + (p - 1. / 6.) * 3.75
    } else {
        2. * (1. - p)
    }
}

fn angle(side: f32, p: f32) -> f32 {
    FRAC_PI_2 + (FRAC_PI_6 - phase(p) * PI) * side
}

// WClub.shoot records the tip at rest (or pulled back for a thrust).
// The next sample spans all the movement since that point, even if
// the wielder moved while winding up.
pub(crate) fn initial(
    motion: SwingMotion,
    side: f32,
    direction: Vec2,
    origin: Vec2,
) -> (Vec2, Vec2) {
    match motion {
        SwingMotion::Arc => (origin, Vec2::from_angle(angle(side, 0.))),
        SwingMotion::Thrust => (origin - direction * THRUST_TRAVEL * 0.25, direction),
        SwingMotion::Continuous => (origin, direction),
    }
}

pub(crate) fn pose(motion: SwingMotion, side: f32, direction: Vec2, p: f32) -> (Vec2, Vec2) {
    match motion {
        SwingMotion::Arc => (Vec2::ZERO, Vec2::from_angle(angle(side, p))),
        SwingMotion::Thrust => (direction * THRUST_TRAVEL * phase(p), direction),
        SwingMotion::Continuous => (Vec2::ZERO, direction),
    }
}

/// A thrust traces the tip, so stop that end of the picture at the first
/// obstruction. The uncut trace still reaches the surface to deal damage.
pub(crate) fn display_grip(
    room: &Room,
    spec: &SwingSpec,
    grip: Vec2,
    offset: Vec2,
    dir: Vec2,
) -> Vec2 {
    if spec.motion == SwingMotion::Thrust {
        let tip = dir * (spec.inset / TILE);
        room.melee_grip(grip, grip + offset + tip) - tip
    } else {
        grip + offset
    }
}

pub(crate) fn segments(
    spec: &SwingSpec,
    (old_origin, old_dir): (Vec2, Vec2),
    (origin, dir): (Vec2, Vec2),
) -> impl Iterator<Item = (Vec2, Vec2)> {
    let count = if spec.motion == SwingMotion::Arc {
        ((spec.length - spec.inset) / 10.).round() as u32
    } else {
        0
    };
    (0..=count).map(move |index| {
        let reach = (spec.inset + index as f32 * 10.) / TILE;
        match spec.motion {
            SwingMotion::Arc | SwingMotion::Thrust => {
                (old_origin + old_dir * reach, origin + dir * reach)
            }
            SwingMotion::Continuous => (origin + dir * (spec.length / TILE), origin + dir * reach),
        }
    })
}

pub(super) fn reach(stats: &Vitals, room: &Room) -> f32 {
    let radius = stats.bonuses.value("meleeR", SATS_MELEE_RADIUS * TILE);
    radius * if room.open_sky { 10. } else { 1. } / TILE
}

pub(crate) fn weapon<'a>(data: &'a PipData, def: &Definition) -> Option<&'a SwingSpec> {
    let motions = data.swings.get(def.name.as_ref())?;
    motions
        .get(def.variant as usize)
        .or_else(|| motions.first())
}

/// Planning and live attacks share the same grip limits, including an
/// elevated stance and the extra reach in open sky.
pub(super) struct MeleeAim<'a> {
    room: &'a Room,
    actor: &'a Player,
    spec: &'a SwingSpec,
    sight: Vec2,
    pub origin: Vec2,
    pub radius: f32,
}

fn aim_points(
    room: &Room,
    feet: Vec2,
    height: f32,
    motion: SwingMotion,
    raised: bool,
) -> (Vec2, Vec2) {
    let grip = feet + Vec2::Y * height * 0.4;
    let fraction = if motion == SwingMotion::Arc {
        0.75
    } else {
        0.5
    };
    let sight = feet + Vec2::Y * height * fraction;
    if raised
        && [grip, sight]
            .into_iter()
            .all(|p| room.ray_blocker(p + Vec2::Y).is_none())
    {
        (grip + Vec2::Y, sight + Vec2::Y)
    } else {
        (grip, sight)
    }
}

impl<'a> MeleeAim<'a> {
    pub(super) fn new(
        room: &'a Room,
        actor: &'a Player,
        stats: &Vitals,
        spec: &'a SwingSpec,
    ) -> Self {
        let (mut origin, sight) = aim_points(
            room,
            actor.feet,
            actor.height(room),
            spec.motion,
            actor.raised(),
        );
        origin.x += SATS_MELEE_OFFSET * f32::from(actor.facing);
        Self {
            room,
            actor,
            spec,
            sight,
            origin,
            radius: reach(stats, room),
        }
    }

    fn arc_side(&self, cursor: Vec2) -> f32 {
        if cursor.x > self.actor.feet.x - 100. / TILE * f32::from(self.actor.facing) {
            1.
        } else {
            -1.
        }
    }

    fn grip(&self, cursor: Vec2, side: f32) -> Vec2 {
        match self.spec.motion {
            SwingMotion::Arc => clipped(
                self.room,
                self.sight,
                cursor - vec2(0.8 * side, 0.3) * (self.spec.length / TILE),
                true,
            ),
            SwingMotion::Thrust => clipped(self.room, self.sight, cursor, false),
            SwingMotion::Continuous => {
                let end = clipped(self.room, self.sight, cursor, false);
                let offset = (self.spec.length + self.spec.inset) / (2. * TILE);
                end - (end - self.origin).clamp_length_max(offset)
            }
        }
    }
}

impl SwingSpec {
    /// WClub.resultRapid applies concussion and melee speed to swings and
    /// thrusts. A running motor depends only on weapon proficiency.
    pub(crate) fn interval(&self, stats: &Vitals, confidence: f32) -> f32 {
        let frames = self.rapid / confidence.max(f32::EPSILON);
        if self.motion == SwingMotion::Continuous {
            frames
        } else {
            frames / stats.parameter("meleeSpdMult") / stats.parameter("rapidMultCont")
        }
    }
}

fn follow_speed(stats: &Vitals, room: &Room, mass: f32) -> f32 {
    // WClub uses the greater of the wielder's speed and inverse weapon
    // mass. Only the former benefits from the open-sky multiplier.
    let speed = stats.bonuses.value("meleeRun", 10.) * if room.open_sky { 4. } else { 1. };
    speed.max(mass.recip()) / TILE
}

/// WClub's damped cursor motion, measured in reference frames. Inherit only
/// travel towards the target. Beyond the normal reach, shed the excess at
/// the same half-life so even a dash cannot strand the weapon behind us.
pub(crate) fn follow_melee(
    origin: Vec2,
    base: Vec2,
    target: Vec2,
    travel: Vec2,
    reach: f32,
    speed: f32,
    dt: f32,
) -> Vec2 {
    let delta = base + (target - base).clamp_length_max(reach) - origin;
    let response = 1. - 0.5_f32.powf(dt);
    let carried = travel.dot(delta.normalize_or_zero()).max(0.);
    let excess = (base.distance(origin) - reach).max(0.);
    origin + (delta * response).clamp_length_max(speed * dt + carried + excess * response)
}

pub(super) fn advance(
    mut players: Query<(
        (Entity, &PlayerId, &Player, &mut Inventory, &Vitals),
        &mut Swing,
        &ranged::Aim,
        &mut Controls,
        &mut sats::Sats,
        &Pointer,
        &mut Focus,
    )>,
    mut tick: AttackInput,
    catalog: Res<Catalog>,
    room: Res<Room>,
    mut targets: Targets<'_, '_>,
    (mut hits, mut preparations): (MessageWriter<Blow>, MessageWriter<MotorCue>),
) {
    let data = &*tick.data;
    targets
        .avoidance
        .sample_team(&room, None, players.iter().map(|(p, ..)| p));
    for (
        (_, &owner, actor, mut bag, vitals),
        mut swing,
        aim,
        mut controls,
        mut sats,
        pointer,
        mut focus,
    ) in &mut players
    {
        let equipped = bag.held().and_then(|id| {
            let def = catalog.get(id);
            let spec = weapon(data, def)?;
            let entry = data.entry(def);
            Some((id, spec, entry, entry.weapon_mass_for(def.variant)))
        });
        let Some((id, spec, entry, mass)) = equipped else {
            if swing.id.is_some() {
                *swing = default();
            }
            continue;
        };
        let facing = f32::from(actor.facing);
        let feet = actor.feet;
        let height = actor.height(&room);
        let torso = feet + Vec2::Y * height * 0.5;
        if swing.id != Some(id) {
            *swing = Swing {
                id: Some(id),
                origin: torso,
                previous: torso,
                side: facing,
                ..default()
            };
        }
        let press = controls.press_edge(Action::Attack);
        let cursor = pointer.weapon_cursor(
            &controls,
            press,
            sats.aiming_at().filter(|_| sats.for_weapon(id)),
            torso + Vec2::X * facing * actor.size(&room).x,
        );
        let dt = sats.weapon_frames(id, tick.time.delta_secs() * REFERENCE_HZ);
        let melee = MeleeAim::new(&room, actor, vitals, spec);
        // Thrusts commit to the original point. A continuous tool tracks
        // the live cursor, keeping the midpoint of its active section under it.
        let cursor = if spec.motion == SwingMotion::Thrust {
            swing.cycle.as_ref().map_or(cursor, |c| c.cursor)
        } else {
            cursor
        };
        let direction = (cursor - melee.sight)
            .try_normalize()
            .unwrap_or(Vec2::X * facing);
        let target = melee.grip(cursor, swing.side);
        swing.side = if spec.motion == SwingMotion::Arc {
            melee.arc_side(cursor)
        } else if target.x > feet.x {
            1.
        } else {
            -1.
        };
        swing.previous = swing.origin;
        swing.origin = follow_melee(
            swing.origin,
            melee.origin,
            target,
            actor.feet - actor.previous,
            melee.radius,
            follow_speed(vitals, &room, mass),
            dt,
        );
        let drift = (swing.origin - swing.previous) * (TILE / dt);
        let tilt = ((drift.x * swing.side - drift.y) * 0.5).to_radians();
        let side = swing.side;
        let origin = swing.origin;
        // Clip both contact and art. Feeding a clipped position back into the
        // spring changes the next tick's drift, tilt and readiness.
        let contact_origin = room.melee_grip(melee.sight, origin);
        swing.angle = if spec.motion == SwingMotion::Arc {
            angle(side, 0.)
        } else {
            direction.to_angle()
        } - tilt;
        swing.trail = 0.;
        swing.empowered = false;
        swing.display = display_grip(
            &room,
            spec,
            contact_origin,
            Vec2::ZERO,
            Vec2::from_angle(swing.angle),
        );
        swing.age = if swing.action.take().is_some() {
            swing.age + dt
        } else {
            0.
        };
        let was_spinning = std::mem::take(&mut swing.spinning);
        let inactive = !vitals.active();
        if bag.is_switching() || inactive {
            swing.combo = default();
            swing.repeat_lock = false;
        }
        if inactive {
            swing.cycle = None;
            continue;
        }
        let held = aim.primary_pull()
            && (controls.automatic()
                || controls.held(Action::Attack)
                    && (swing.cycle.is_none() || !controls.released(Action::Attack)));
        swing.combo.tick(dt);
        let manual = swing.pull(
            controls.attacking(),
            spec.repeat || bag.alicorn(),
            press.is_some(),
        ) && aim.primary_pull();
        // UnitPlayer.actions calls attack(true) outside the manual hand lock.
        // WClub.ready still requires the actual grip to approach the mark.
        let queued = sats.for_weapon(id)
            && sats.ready()
            && ranged::primary_open(actor, &bag)
            && swing.origin.distance_squared(target) < (10. / TILE).powi(2);
        if let Some(cycle) = &swing.cycle {
            if spec.combo && manual {
                let left = cycle.duration.trunc() - cycle.elapsed.floor();
                swing.combo.interrupt(left);
            }
        } else if queued || manual {
            if bag.check_condition(id).is_err() {
                controls.consume(&[Action::Attack]);
                continue;
            }
            let bonus = WeaponStats::new(vitals, entry, None);
            if bonus.confidence == 0. {
                if controls.pressed(Action::Attack) {
                    focus.notify("info/weaponSkillLevel");
                }
                controls.consume(&[Action::Attack]);
                continue;
            }
            let duration =
                spec.interval(vitals, bonus.confidence) * if room.wet(origin) { 2. } else { 1. };
            // WClub.shoot snapshots damage before crash() wears the weapon.
            // All contacts in a stroke use the same condition and cell.
            let wear = (1. - 2. * bag.durability(id).unwrap_or(1.)).max(0.);
            let mut damage = bonus.damage(spec.damage) * (1. - wear * 0.6);
            let cell = if entry.capacity > 0 {
                match bag.spend_charge(&catalog, data, id, duration.trunc(), room.practice()) {
                    Ok(cell) => {
                        damage *= cell.ammo_damage;
                        Some(cell)
                    }
                    Err(AttackError::Busy) => continue,
                    Err(_) => {
                        controls.consume(&[Action::Attack]);
                        continue;
                    }
                }
            } else {
                None
            };
            let mut effects = bonus.effects;
            effects.weapon = Some(super::strike::PlayerWeapon::Melee);
            effects.source_gear = Some(id);
            effects.decal = spec.decal;
            effects
                .critical
                .apply_player_weapon(spec.kind, spec.crit, spec.crit_damage);
            effects.penetration += spec.penetration;
            effects.apply_round(cell, WeaponStats::bypass_chance(vitals, spec.crit));
            effects.inflict(spec.status, spec.chance, spec.power);
            let finisher = spec.combo && swing.combo.start(duration);
            swing.repeat_lock = true;
            swing.cycle = Some(Cycle {
                order: if queued { sats.start_swing() } else { None },
                trace: Trace {
                    previous: initial(spec.motion, side, direction, contact_origin),
                    designated: if queued { sats.aimed_entity() } else { None },
                    aim: cursor.floor().as_ivec2(),
                    ..default()
                },
                cursor,
                duration,
                charge: (spec.charge && !queued && held).then(Charge::default),
                power: if finisher { 2. } else { 1. },
                effects,
                damage,
                // WClub.shoot snapshots knockx by side. The upward impulse
                // stays the same when the blade turns or the wielder moves.
                impulse: vec2(side, 0.2) * (spec.knock * bonus.knock * SPEED_UNIT),
                elapsed: 0.,
                last_sample: -1,
                sounded: false,
            });
        }
        let Some(mut cycle) = swing.cycle.take() else {
            continue;
        };
        // Reference frames gate the attack. Within that window sweep each
        // simulation step, including full extension when the step crosses it.
        let t = cycle.duration.trunc() - cycle.elapsed;
        if t <= 0. {
            continue;
        }
        let frame = cycle.elapsed.floor() as i32;
        let remaining = cycle.duration.trunc() - frame as f32;
        let contact = active(spec.motion, remaining, cycle.duration);
        let (offset, dir) = pose(
            spec.motion,
            side,
            direction,
            progress(t, cycle.duration, dt),
        );
        swing.angle = dir.to_angle() - if contact { 0. } else { tilt };
        swing.display = display_grip(&room, spec, contact_origin, offset, dir);
        if spec.motion == SwingMotion::Continuous {
            // WClub releases the motor with the trigger, even when the
            // blade has a final contact left in its committed stroke.
            swing.spinning = !spec.prepare.is_empty() && (manual || cycle.order.is_some());
            if swing.spinning && (!was_spinning || frame != cycle.last_sample) {
                preparations.write(MotorCue {
                    owner,
                    sample: spec.prepare.clone(),
                    position: origin,
                    start_charge: (!was_spinning).then_some(0.),
                });
            }
            let vibration = (cycle.elapsed * std::f32::consts::PI).sin();
            swing.display += direction.perp() * vibration * (spec.knock / TILE);
        }
        swing.action = Some(false);
        if let Some(charge) = &mut cycle.charge {
            match charge.advance(dt, cycle.duration, held) {
                None => cycle.charge = None,
                Some(fraction) if charge.0 > 2. && remaining < cycle.duration * 5. / 6. => {
                    // The winding motion is visual only. Moving the pointer while
                    // charging must not sweep the intervening space.
                    cycle.power = 1. + fraction;
                    swing.display = contact_origin - Vec2::Y * fraction * 30. / TILE;
                    swing.angle = angle(side, 1. / 6.) - tilt;
                    cycle.trace.previous = (contact_origin, Vec2::from_angle(angle(side, 1. / 6.)));
                    swing.cycle = Some(cycle);
                    continue;
                }
                Some(_) => {}
            }
        }
        if contact {
            swing.action = Some(true);
            if spec.motion == SwingMotion::Arc {
                swing.empowered = cycle.power > 1.5;
                swing.trail = if swing.empowered {
                    1.
                } else {
                    (10. / cycle.duration).min(1.)
                };
            }
            if !cycle.sounded {
                sound_at(
                    &mut tick.spatial,
                    origin,
                    &spec.sound,
                    0.5 + fastrand::f32() * 0.5,
                );
                cycle.sounded = true;
            }
            let sweep = match spec.motion {
                SwingMotion::Continuous => frame != cycle.last_sample,
                SwingMotion::Arc | SwingMotion::Thrust => t >= cycle.duration * 0.5,
            };
            if sweep {
                cycle.trace.sweep(
                    &room,
                    &mut targets,
                    spec,
                    (contact_origin, offset, dir),
                    (owner, focus.selected),
                    |point, target, points, direction| {
                        sound_at(&mut tick.spatial, point, &spec.hit_sound, 1.);
                        let Some(target) = target else { return };
                        // Creature contacts may destroy a mine or spider. Only the
                        // damage pass knows the cost of that hit.
                        let mut effects = cycle.effects;
                        effects.owner = owner;
                        effects.sweep = Some((direction, spec.flare));
                        if matches!(target, Impact::Creature { .. }) {
                            if spec.bleed_chance > 0. && fastrand::f32() < spec.bleed_chance {
                                effects.bleed = spec.bleed;
                            }
                        } else {
                            bag.wear(&catalog, data, id, points, room.practice());
                        }
                        hits.write(Blow {
                            kind: spec.kind,
                            audible: AUDIBLE_DECALS.contains(&spec.decal),
                            target,
                            force: spec.destroy,
                            damage: cycle.damage * cycle.power,
                            impulse: cycle.impulse * cycle.power,
                            effects,
                        });
                    },
                );
            }
        }
        cycle.last_sample = frame;
        cycle.elapsed += dt;
        if cycle.elapsed < cycle.duration.trunc() {
            swing.cycle = Some(cycle);
        } else if let Some(id) = cycle.order {
            sats.used(id, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "requires compiled encounter tables"]
    fn raised_melee_clears_low_cover_only_with_headroom() {
        let (mut world, _, _, _) = strike::mortal_target();
        let mut room = world.resource_mut::<Room>();
        let stride = room.columns as usize;
        let feet = vec2(1.5, 1.);
        let target = vec2(3.5, 2.25);
        for motion in [
            SwingMotion::Arc,
            SwingMotion::Thrust,
            SwingMotion::Continuous,
        ] {
            room.tiles.fill(default());
            room.tiles[stride + 2].solid = true;
            let stance = |room: &Room, raised| aim_points(room, feet, 1., motion, raised);
            let normal = stance(&room, false);
            let raised = stance(&room, true);
            assert_eq!(raised.1, normal.1 + Vec2::Y);
            assert!(room.melee_grip(normal.1, target).x < 2.);
            assert_eq!(room.melee_grip(raised.1, target), target);
            room.tiles[2 * stride + 2].solid = true;
            assert!(room.melee_grip(raised.1, target).x < 2.);
            room.tiles[2 * stride + 1].solid = true;
            assert_eq!(stance(&room, true), normal);
        }
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "requires compiled held models and melee tables"]
    fn low_diagonal_thrust_registers_the_art_at_the_swept_tip_and_stops_at_floor() {
        let (mut world, ..) = strike::mortal_target();
        let mut room = world.remove_resource::<Room>().unwrap();
        let data = world.resource::<PipData>();
        let catalog = world.resource::<Catalog>();
        let feet = vec2(5., 4.);
        let (_, grip) = aim_points(
            &room,
            feet,
            room.player.height * 0.5,
            SwingMotion::Thrust,
            false,
        );
        let mut count = 0;
        for (name, variants) in &data.swings {
            for (variant, spec) in variants
                .iter()
                .enumerate()
                .filter(|(_, spec)| spec.motion == SwingMotion::Thrust)
            {
                let id = catalog.find(GoodKind::Weapon, name, variant as u8).unwrap();
                let crate::catalog::Detail::Image { symbol, frame, .. } = &catalog.get(id).detail
                else {
                    panic!()
                };
                let model = &data.held[&(symbol.to_string(), *frame)];
                let registration = crate::held::Registration::new(model, Some(spec));
                let radius = registration.idle.x + model.width * 0.5 / TILE;
                assert!((radius - spec.inset / TILE).abs() < 1e-5);
                assert!(
                    (registration.action.x + (model.width - model.anchor_x) / TILE - radius).abs()
                        < 1e-5
                );
                for side in [-1., 1.] {
                    let dir = vec2(side, -1.).normalize();
                    room.tiles.fill(default());
                    let mut previous = initial(spec.motion, side, dir, grip);
                    for progress in [0.2, 0.275, 0.4, 0.5] {
                        let (offset, axis) = pose(spec.motion, side, dir, progress);
                        let current = (grip + offset, axis);
                        let (_, tip) = segments(spec, previous, current).next().unwrap();
                        let pivot = display_grip(&room, spec, grip, offset, axis);
                        assert!((pivot + axis * radius).distance(tip) < 1e-5);
                        previous = current;
                    }
                    let stride = room.columns as usize;
                    for tile in &mut room.tiles[3 * stride..4 * stride] {
                        tile.solid = true;
                    }
                    let pivot = display_grip(&room, spec, grip, dir * THRUST_TRAVEL, dir);
                    let tip = pivot + dir * radius;
                    assert!(
                        (feet.y..=feet.y + 1. / TILE).contains(&tip.y),
                        "{name} {tip:?}"
                    );
                }
                count += 1;
            }
        }
        assert!(count > 0);
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "requires the compiled melee and encounter tables"]
    fn a_single_thrust_sample_reaches_stacked_bodies_switches_and_the_selected_lock() {
        use crate::room::ImpactSwitch;
        use bevy::ecs::system::RunSystemOnce;
        let (mut world, _, first, center) = strike::mortal_target();
        let (mut body, _) = strike::fallen_target(world.resource(), center);
        // Only the visible end of the resting pose is in reach.
        body.selection.min.x = -3.;
        let corpse = world
            .spawn((Prop(1), Position(center + Vec2::X * 2.), Health(0.), body))
            .id();
        let second = world.spawn((Prop(2), Position(center), Health(10.))).id();
        let mut room = world.resource_mut::<Room>();
        room.tiles.fill(default());
        let mut unit = room.objects[0].clone();
        unit.enabled = true;
        unit.size = [1., 1.];
        let mut button = unit.clone();
        button.kind = Kind::Button;
        button.actor = None;
        let mut locked = button.clone();
        locked.kind = Kind::Container;
        locked.opened = false;
        locked.lock.kind = 0;
        locked.lock.level = 1;
        room.objects = vec![
            unit.clone(),
            unit.clone(),
            unit,
            button.clone(),
            button,
            locked.clone(),
            locked,
        ];
        for slot in [3, 4] {
            world.spawn((
                Prop(slot),
                Position(center),
                ImpactSwitch { damage_type: None },
            ));
        }
        let selected = world.spawn((Prop(5), Position(center), Health(10.))).id();
        world.spawn((Prop(6), Position(center), Health(10.)));
        world
            .resource_mut::<PipData>()
            .swings
            .get_mut("spear")
            .unwrap()[0]
            .crack = true;
        world
            .run_system_once(
                move |room: Res<Room>, data: Res<PipData>, mut targets: Targets| {
                    let spec = &data.swings["spear"][0];
                    let grip = center - Vec2::X * (spec.inset / TILE);
                    let mut path = Trace {
                        previous: (grip, Vec2::X),
                        aim: center.as_ivec2(),
                        ..default()
                    };
                    let mut bodies = Vec::new();
                    let mut buttons = Vec::new();
                    let mut locks = Vec::new();
                    path.sweep(
                        &room,
                        &mut targets,
                        spec,
                        (grip, Vec2::ZERO, Vec2::X),
                        (PlayerId::HOST, Some(selected)),
                        |_, hit, _, _| match hit {
                            Some(Impact::Creature { entity, .. }) => bodies.push(entity),
                            Some(Impact::Switch(slot, _)) => buttons.push(slot),
                            Some(Impact::Container(entity, _)) => locks.push(entity),
                            _ => panic!("unexpected contact"),
                        },
                    );
                    assert_eq!(bodies.len(), 3);
                    assert!([first, corpse, second].iter().all(|id| bodies.contains(id)));
                    buttons.sort_unstable();
                    assert_eq!(buttons, [3, 4]);
                    assert_eq!(locks, [selected]);
                },
            )
            .unwrap();
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "requires the compiled melee and encounter tables"]
    fn one_sweep_hits_each_overlapping_target_and_the_wall_once() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut world, _, first, center) = strike::mortal_target();
        let cell = (center + Vec2::X).as_ivec2();
        {
            let mut room = world.resource_mut::<Room>();
            room.tiles.fill(default());
            let wall = (cell.y * room.columns + cell.x) as usize;
            room.tiles[wall].solid = true;
            room.objects[0].size = [1., 1.];
            let second = room.objects[0].clone();
            room.objects.push(second);
        }
        let second = world.spawn((Prop(1), Position(center), Health(10.))).id();
        world
            .run_system_once(
                move |room: Res<Room>,
                      data: Res<crate::pip_data::PipData>,
                      mut targets: Targets| {
                    let spec = &data.swings["elsword"][0];
                    let start = (center - Vec2::X * 1.5, -Vec2::X);
                    let end = (center, Vec2::X);
                    let mut path = Trace {
                        previous: start,
                        aim: cell,
                        ..default()
                    };
                    let mut units = Vec::new();
                    let mut walls = Vec::new();
                    for pose in [end, start, end] {
                        path.sweep(
                            &room,
                            &mut targets,
                            spec,
                            (pose.0, Vec2::ZERO, pose.1),
                            (PlayerId::HOST, None),
                            |point, hit, _, _| match hit {
                                Some(Impact::Creature { entity, .. }) => units.push(entity),
                                Some(Impact::Wall(cell, at)) => {
                                    assert_eq!(at, point);
                                    walls.push(cell);
                                }
                                _ => panic!("unexpected contact"),
                            },
                        );
                    }
                    assert!(units.len() == 2 && units.contains(&first) && units.contains(&second));
                    assert_eq!(walls, [cell]);

                    // The extended spear and its tip can both be beyond
                    // the wall while the telekinetic grip is still outside.
                    let grip = center + vec2(3., 0.25);
                    let clipped = room.melee_grip(center, grip);
                    assert!(clipped.x < cell.x as f32 && clipped.x > center.x);
                    assert!(room.melee_grip(grip, center).x > (cell.x + 1) as f32);
                    assert_eq!(room.melee_grip(center, clipped), clipped);
                    let offset = -Vec2::X * THRUST_TRAVEL;
                    path.crossed.clear();
                    path.previous = (grip + offset, -Vec2::X);
                    path.sweep(
                        &room,
                        &mut targets,
                        &data.swings["spear"][0],
                        (grip, offset, -Vec2::X),
                        (PlayerId::HOST, None),
                        |_, _, _, _| panic!("thrust crossed a solid wall"),
                    );
                },
            )
            .unwrap();
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "requires compiled melee and encounter tables"]
    fn only_an_aimed_arc_strikes_a_grate_and_it_still_reaches_the_body() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut world, _, target, center) = strike::mortal_target();
        let cell = center.floor().as_ivec2();
        {
            let mut room = world.resource_mut::<Room>();
            room.tiles.fill(default());
            let mut gate = room.objects[0].clone();
            gate.kind = Kind::Door;
            gate.center = (cell.as_vec2() + Vec2::splat(0.5)).into();
            gate.size = [1., 1.];
            gate.permeable = true;
            room.objects.push(gate);
            room.set_door(1, false);
        }
        world
            .run_system_once(
                move |room: Res<Room>,
                      data: Res<crate::pip_data::PipData>,
                      mut targets: Targets| {
                    for (id, aim, hits) in [
                        ("bat", cell, 1),
                        ("bat", cell + IVec2::X, 0),
                        ("spear", cell, 0),
                        ("ripper", cell, 0),
                    ] {
                        let spec = &data.swings[id][0];
                        // The inner end of every weapon passes the target.
                        let grip = center - Vec2::X * (spec.inset / TILE);
                        let mut path = Trace {
                            previous: (grip - Vec2::X, Vec2::X),
                            aim,
                            ..default()
                        };
                        let mut walls = 0;
                        let mut body = false;
                        path.sweep(
                            &room,
                            &mut targets,
                            spec,
                            (grip, Vec2::ZERO, Vec2::X),
                            (PlayerId::HOST, None),
                            |_, impact, _, _| match impact {
                                Some(Impact::Wall(at, _)) if at == cell => walls += 1,
                                Some(Impact::Creature { entity, .. }) if entity == target => {
                                    body = true
                                }
                                _ => (),
                            },
                        );
                        assert_eq!(walls, hits, "{id}");
                        assert!(body, "{id}");
                    }
                },
            )
            .unwrap();
    }

    #[test]
    #[ignore = "requires compiled melee and effect tables"]
    fn concussion_slows_swings_and_thrusts_but_not_motorized_blades() {
        let pip = &crate::content::PIP;
        let mut stats = Vitals::new(pip.physiology);
        assert!(stats.add_effect(pip, "contusion", 60.));
        for (id, speed) in [("bat", 0.8), ("spear", 0.8), ("ripper", 1.)] {
            let spec = &pip.swings[id][0];
            assert_eq!(spec.interval(&stats, 1.), spec.rapid / speed);
        }
    }

    #[cfg(feature = "client")]
    fn bat_and_dummy() -> (World, Entity, Entity, Id, Vec2) {
        let (mut world, _, dummy, center) = strike::mortal_target();
        let mut room = world.resource_mut::<Room>();
        room.tiles.fill(default());
        let target = &mut room.objects[0];
        target.id = "training".into();
        target.kind = Kind::Training;
        target.enabled = true;
        target.actor = None;
        target.size = [60. / TILE, 75. / TILE];
        let catalog = world.resource::<Catalog>();
        let bat = catalog.find(GoodKind::Weapon, "bat", 0).unwrap();
        let mut bag = Inventory::default();
        bag.take(catalog, bat, default()).unwrap();
        bag.finish_switch();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(&world)
            .unwrap();
        world
            .entity_mut(player)
            .insert((Player::new(center - vec2(1.75, 0.7)), bag));
        *crate::local_mut::<Pointer>(&mut world) = Pointer(Some(center));
        *crate::local_mut::<Controls>(&mut world) = Controls::holding(&[Action::Attack]);
        world.init_resource::<CastOrigins>();
        world.init_resource::<Messages<MotorCue>>();
        world
            .resource_mut::<Time<Fixed>>()
            .advance_by(std::time::Duration::from_secs_f32(1. / REFERENCE_HZ));
        (world, player, dummy, bat, center)
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "requires compiled weapons and encounter tables"]
    fn wall_contact_never_repositions_the_following_grip() {
        let (mut world, player, _, bat, center) = bat_and_dummy();
        let mut room = world.resource_mut::<Room>();
        let stride = room.columns as usize;
        for row in room.tiles.chunks_mut(stride) {
            row[4].solid = true;
        }
        let actor = world.get::<Player>(player).unwrap();
        let room = world.resource::<Room>();
        let torso = actor.center(room);
        assert!(torso.x < 4.);
        *crate::local_mut::<Swing>(&mut world) = Swing {
            id: Some(bat),
            origin: center + Vec2::X,
            side: 1.,
            ..default()
        };
        let mut step = Schedule::default();
        step.add_systems((ranged::route, advance).chain());
        step.run(&mut world);
        let swing = crate::local::<Swing>(&world);
        let grip = swing.origin;
        assert!(grip.x > 4.);
        assert!(swing.display.x < 4.);
        assert!(world.resource::<Room>().melee_grip(torso, grip).x < 4.);
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "requires compiled weapons and encounter tables"]
    fn kicking_or_stowing_preserves_a_committed_swing_while_the_bat_is_held() {
        for stow in [false, true] {
            let (mut world, player, dummy, bat, _) = bat_and_dummy();
            let mut step = Schedule::default();
            step.add_systems((advance_switches, ranged::route, advance).chain());
            step.run(&mut world);
            assert_eq!(crate::local::<Swing>(&world).attacking(), Some(bat));
            if stow {
                world.get_mut::<Inventory>(player).unwrap().stow();
            } else {
                world.get_mut::<Player>(player).unwrap().strike = Some(crate::motor::Strike {
                    stroke: crate::motor::HoofStroke::Rear,
                    facing: 1,
                    elapsed: 0.,
                });
            }
            // Stowing detaches the bat on frame ten, during recovery.
            // Kicking lets the same stroke finish its normal recovery.
            let frames = if stow { 10 } else { 13 };
            for _ in 0..frames {
                step.run(&mut world);
            }
            let mut hits = world.resource_mut::<Messages<Blow>>();
            assert_eq!(hits.len(), 1);
            assert!(matches!(hits.drain().next().unwrap().target,
                Impact::Creature { entity, .. } if entity == dummy));
            assert_eq!(crate::local::<Swing>(&world).attacking(), None);
        }
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "requires compiled weapons and encounter tables"]
    fn sats_melee_tracks_outside_reach_and_swings_only_after_approaching() {
        let (mut world, _, dummy, bat, center) = bat_and_dummy();
        *crate::local_mut::<Controls>(&mut world) = Controls::default();
        let def = world.resource::<Catalog>().get(bat);
        let spec = *world.resource::<PipData>().sats_for(def).unwrap();
        assert!(spec.melee);
        let mut plan = crate::local_mut::<sats::Sats>(&mut world);
        plan.begin(bat);
        assert!(plan.select(None, center, &spec, 1.));
        plan.clear();
        plan.begin(bat);
        assert!(plan.select(Some(dummy), center, &spec, 1.));
        plan.confirm();
        let mut step = Schedule::default();
        step.add_systems((sats::step, ranged::route, advance).chain());
        world.get_mut::<Position>(dummy).unwrap().0 = center + Vec2::X * 7.;
        for _ in 0..12 {
            step.run(&mut world);
        }
        assert_eq!(crate::local::<sats::Sats>(&world).queued(), 1);
        assert_eq!(crate::local::<Swing>(&world).attacking(), None);
        assert!(world.resource::<Messages<Blow>>().is_empty());
        world.get_mut::<Position>(dummy).unwrap().0 = center;
        for _ in 0..16 {
            step.run(&mut world);
        }
        assert_eq!(crate::local::<sats::Sats>(&world).queued(), 0);
        assert_eq!(world.resource::<Messages<Blow>>().len(), 1);
    }

    #[test]
    fn melee_follows_a_faster_runner_without_snapping_or_gaining_idle_speed() {
        let dt = REFERENCE_HZ / 128.;
        let speed = 10. / TILE;
        let reach = 100. / TILE;
        let stride = Vec2::X * speed * 2. * dt;
        let mut base = Vec2::ZERO;
        let mut hand = base;
        for _ in 0..256 {
            base += stride;
            let aim = base + Vec2::X * reach;
            hand = follow_melee(hand, base, aim, stride, reach, speed, dt);
            assert!(hand.x < aim.x);
        }
        assert!(hand.x > base.x);
        let next = follow_melee(
            hand,
            base,
            base - Vec2::X * reach,
            Vec2::ZERO,
            reach,
            speed,
            dt,
        );
        assert!((hand.x - next.x - speed * dt).abs() < 1e-5);
    }

    #[test]
    fn held_swing_retries_until_started_then_waits_for_release() {
        let mut swing = Swing::default();
        // The first pull landed during recovery. Only a successful
        // WClub.shoot arms the lock, including for an involuntary attack.
        assert!(swing.pull(true, false, true));
        assert!(swing.pull(true, false, false));
        swing.repeat_lock = true;
        assert!(!swing.pull(true, false, false));
        assert!(swing.pull(true, false, true)); // up and down in the same step
        swing.repeat_lock = true;
        assert!(!swing.pull(false, false, false));
        assert!(swing.pull(true, false, false));
    }

    #[test]
    fn combo_counts_starts_and_ignores_only_late_extra_presses() {
        let mut combo = Combo::default();
        assert!(!combo.start(20.));
        combo.interrupt(11.);
        for _ in 0..3 {
            assert!(!combo.start(20.));
            combo.interrupt(10.);
        }
        assert!(combo.start(20.));
        assert!(!combo.start(20.));
        assert!(!combo.start(20.));
        assert!(!combo.start(20.));
        combo.remaining -= 41.;
        assert!(!combo.start(20.));
    }

    #[test]
    fn charge_ends_on_release_or_at_the_duration_limit() {
        let mut charge = Charge::default();
        let halfway = charge.advance(21.5, 20., true).unwrap();
        assert_eq!(halfway, 0.5);
        assert_eq!(charge.advance(1., 20., false), None);
        assert_eq!(Charge::default().advance(43., 20., true), None);
    }
}
