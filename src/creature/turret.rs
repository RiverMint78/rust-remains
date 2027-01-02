//! A turret retains its weapon and targeting state when lifted. The mount
//! and terminal determine power independently of the current faction.
use super::*;
use crate::motion::{angle_delta, lerp_angle};
use crate::room::TurretSweep;
use std::f32::consts::{FRAC_PI_2, PI, TAU};

mod mount;
pub(super) use mount::move_turrets;

const DOWN: f32 = -FRAC_PI_2;
const LAST_FOLD: u8 = 12;

/// UnitTurret.command("shoot") uses the current bearing, without first
/// acquiring a target or putting the room into combat.
#[derive(Component)]
pub(crate) struct ScriptedShot;

// A control tick sets the bearing. The motor can reach it between ticks.
#[derive(Clone, Default)]
struct Traverse {
    target: f32,
    rate: f32,
    fire: Option<(Vec2, Option<Offender>)>,
}

#[derive(Component, Clone)]
#[cfg_attr(test, derive(Default))]
pub(crate) struct Turret {
    pub(crate) death: Option<Death>,
    variant: usize,
    chassis: mount::Chassis,
    phase: f32,
    demask: Demask,
    cooldown: f32,
    spent: u16,
    recoil: f32,
    stun: u8,
    fold: u8,
    level: f32,
    perception: f32,
    armor_hp: f32,
    state: u8,
    wait: u8,
    awareness: u8,
    reported: Option<Vec2>,
    last_shot: Option<Vec2>,
    player_locked: Option<PlayerId>,
    mine: Option<Entity>,
    unit_target: Option<Entity>,
    resident_attacker: Option<Offender>,
    check: u8,
    notice_delay: u8,
    angle: f32,
    previous_angle: f32,
    traverse: Traverse,
    home: f32,
    sweep: Option<TurretSweep>,
    corner: u8,
    watch: u8,
    last_hp: f32,
    pub(crate) hit_alarm: bool,
    return_fire: bool,
    pub(crate) hostility: Hostility,
}

type NewTurrets<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Prop,
        &'static Health,
        Option<&'static Emergence>,
    ),
    (Added<Prop>, Without<Turret>),
>;

pub(super) fn attach(
    mut commands: Commands,
    room: Res<Room>,
    data: Res<CreatureData>,
    added: NewTurrets,
    vitals: Query<&Vitals, With<Player>>,
) {
    let grace = arrival_grace(vitals.iter().any(|v| v.alicorn));
    for (entity, prop, hp, emergence) in &added {
        let obj = &room.objects[prop.0];
        if !obj.is_turret() || !hp.alive() {
            continue;
        }
        let spec = &data.turrets[&obj.id];
        let mut turret = Turret::mounted(obj, spec, &room.name, hp.0);
        turret.notice_delay = notice_delay(obj).min(grace);
        if spec.body != 3
            && let Some(timer) = emergence
            && !obj.turret_sleeping()
        {
            match timer.order {
                ArrivalOrder::Wait => (),
                ArrivalOrder::Search => turret.alarm(None),
                ArrivalOrder::Report(point) => turret.alarm(Some(point)),
            }
        }
        commands
            .entity(entity)
            .insert((turret, spec.resistance(obj)));
    }
}

// UnitTurret.putLoc's key poses, converted from clockwise screen degrees
// to the world Y axis. The left-facing pose crosses the +/- PI boundary.
fn poses(body: u8, left: bool, sweep: Option<TurretSweep>) -> &'static [f32] {
    match body {
        0 | 4 => &[-30., -150.],
        1 => &[15., 165.],
        2 | 5 => match sweep {
            Some(TurretSweep::Down) => &[-45., -135.],
            Some(TurretSweep::Up) => &[45., 135.],
            Some(TurretSweep::Left) => &[-135., 135.],
            Some(TurretSweep::Right) => &[-45., 45.],
            None => &[-45., -135., 135., 45.],
        },
        3 if left => &[165., -165.],
        _ => &[15., -15.],
    }
}

impl TurretSpec {
    fn pivot(&self) -> Vec2 {
        vec2(self.x, self.y) / TILE
    }

    // Resting head canvases are centered on the pivot at 2 texels/px.
    // Recoil frames also include flash artwork and cannot measure the bore.
    pub(crate) fn head_half_size(variant: usize) -> Vec2 {
        let pixels = match variant {
            1 | 2 => vec2(45., 8.),
            3 => vec2(51., 14.),
            4 => vec2(53., 14.),
            5 => vec2(51., 10.),
            6 => vec2(45., 10.),
            7 => vec2(63., 9.),
            10 => vec2(44., 20.),
            _ => unreachable!("unregistered turret head"),
        };
        pixels / TILE
    }

    fn muzzle(&self, room: &Room, feet: Vec2, variant: usize, angle: f32) -> Vec2 {
        let pivot = feet + self.pivot();
        // centered_extent adds one game pixel for filtering.
        let tip = pivot + Vec2::from_angle(angle) * (Self::head_half_size(variant).x - 1. / TILE);
        // If the barrel overlaps cover, let the normal projectile sweep hit it.
        if crate::terrain::cells(pivot, tip).any(|span| {
            let tile = room.tile(span.cell.x, span.cell.y);
            room.blocks_ray(tile) && span.solid_entry(pivot, tip, tile.cut).is_some()
        }) {
            pivot
        } else {
            tip
        }
    }

    pub(crate) fn damage_taken(&self, amount: f32, kind: u8) -> f32 {
        if self.body == 5 {
            return 0.;
        }
        amount
            * match kind {
                3 => self.fire,
                4 => self.explosive,
                7 | 12 | 13 | 16 => 0.,
                9 => self.spark,
                10 => self.acid,
                11 => self.cryo,
                _ => 1.,
            }
    }
}

impl Turret {
    #[cfg(feature = "client")]
    pub(crate) fn perception(&self) -> f32 {
        self.perception
    }

    pub(crate) fn demask(&self) -> f32 {
        self.demask.0
    }

    pub(crate) fn expose(&mut self, pixels: f32) {
        self.demask.expose(pixels);
    }

    pub(crate) fn short_circuit(&mut self) {
        self.stun = self.stun.max(ROBOT_KZ);
    }

    /// Unit.control sees the old stun count. Unit.actions emits sparks
    /// after decrementing it, including the last pulse at zero.
    fn step_timers(&mut self) -> bool {
        self.demask.fade();
        let stunned = self.stun != 0;
        self.stun = self.stun.saturating_sub(1);
        stunned
    }

    fn notice_damage(&mut self, hp: f32, powered: bool, hostile: bool) {
        let absorbed = std::mem::take(&mut self.hit_alarm);
        let hurt = hp < self.last_hp;
        if hurt {
            self.last_hp = hp;
        }
        if powered && (absorbed || hurt) {
            self.alarm(None);
            self.return_fire |= hurt && hostile;
        }
    }

    /// Direct backtracking resumes the mount, including deployment, aim and
    /// cooldown. Recheck targets against the entities of the new visit.
    pub(crate) fn for_return(&self) -> Self {
        let mut mount = self.clone();
        mount.previous_angle = mount.angle;
        mount.traverse = default();
        mount.chassis.held = false;
        if mount.mine.is_some() {
            // Losing a suspended mine cancels its short firing delay.
            mount.clear_target();
            mount.state = 1;
        } else if mount.unit_target.take().is_some() || mount.player_locked.is_some() {
            mount.player_locked = None;
            mount.check = 0;
        }
        mount
    }

    // Room-local handles need reacquisition. A player lock already uses a
    // stable seat, so a handoff can keep the barrel in mid-turn.
    pub(crate) fn handoff(&self) -> Self {
        if self.mine.is_some() || self.unit_target.is_some() {
            return self.for_return();
        }
        let mut mount = self.clone();
        mount.chassis.held = false;
        mount
    }

    pub(crate) fn armor_state(&self) -> (f32, bool) {
        (self.level, self.armor_hp > 0.)
    }

    fn armor_scale(level: f32) -> f32 {
        1. + level * 0.2
    }

    #[cfg(feature = "client")]
    pub(crate) fn armor_health(&self, spec: &TurretSpec) -> Option<(f32, f32)> {
        (self.armor_hp > 0.)
            .then_some((self.armor_hp, spec.armor_hp * Self::armor_scale(self.level)))
    }

    /// UnitTurret.damage tests the point where a melee swing originates.
    /// Crossing the back of the body with the tip alone keeps the shield.
    pub(crate) fn melee_approach(center: Vec2, origin: Vec2) -> Vec2 {
        const CLEARANCE: f32 = 25. / TILE;
        let dx = center.x - origin.x;
        if dx.abs() > CLEARANCE {
            Vec2::X * dx.signum()
        } else {
            Vec2::ZERO
        }
    }

    pub(crate) fn defend(
        &mut self,
        spec: &TurretSpec,
        amount: f32,
        kind: u8,
        direction: Vec2,
        scale: f32,
        penetration: f32,
    ) -> Defense {
        // UnitTurret.damage gives the armored body a fresh directional
        // shield per hit. Only the armor underneath wears down.
        let shield = if spec.body == 3 && direction.x * self.home.cos() <= 0. {
            25.
        } else {
            0.
        };
        let wear = level::armor_wear(amount - shield, kind, scale);
        self.armor_hp = (self.armor_hp - wear).max(0.);
        let armor = if self.armor_hp > 0. {
            level::protection(kind, 0., spec.armor, spec.magic_armor, spec.armor_chance)
                * (1. + self.level * 0.1)
        } else {
            0.
        };
        Defense::new(
            amount,
            ((shield + armor) * scale - penetration).max(0.),
            false,
        )
    }

    pub(crate) fn in_combat(&self) -> bool {
        self.state > 1
    }

    pub(crate) fn tracked_player(&self) -> Option<PlayerId> {
        self.player_locked
    }

    #[cfg(feature = "client")]
    pub(crate) fn rescale(
        &mut self,
        obj: &crate::room::Object,
        room_name: &str,
        scale: super::HealthScale,
    ) {
        let level = level::Level::for_object(obj).value;
        self.armor_hp *= Self::armor_scale(level) / Self::armor_scale(self.level);
        self.last_hp = scale.apply(self.last_hp);
        self.level = level;
        self.perception = Self::perception_at(obj, Self::placement_seed(obj, room_name), level);
    }

    fn placement_seed(obj: &crate::room::Object, room_name: &str) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut seed = DefaultHasher::new();
        obj.code.hash(&mut seed);
        room_name.hash(&mut seed);
        seed.finish()
    }

    fn perception_at(obj: &crate::room::Object, seed: u64, level: f32) -> f32 {
        let variance = (seed >> 32) as f32 / u32::MAX as f32;
        obj.actor.as_ref().unwrap().observ + level.min(20.) * (0.8 + variance * 0.4)
    }

    pub(crate) fn mounted(
        obj: &crate::room::Object,
        spec: &TurretSpec,
        room_name: &str,
        hp: f32,
    ) -> Self {
        let left = obj.actor.as_ref().is_some_and(|a| a.facing < 0);
        let home = match spec.body {
            0 | 4 => -FRAC_PI_2,
            1 => FRAC_PI_2,
            _ if left => PI,
            _ => 0.,
        };
        let actor = obj.actor.as_ref().expect("mounted actor");
        let level = level::Level::for_object(obj).value;
        let count = match actor.difficulty as u32 {
            0..10 => 3,
            10..15 => 5,
            _ => 7,
        };
        let seed = Self::placement_seed(obj, room_name);
        let mount = actor.mount.expect("turret mount");
        let variant = mount
            .variant
            .map(usize::from)
            .unwrap_or_else(|| seed as usize % count + 1);
        let frames = poses(spec.body, left, mount.sweep);
        let corner = (seed as usize % frames.len()) as u8;
        let sleeping = obj.turret_sleeping();
        let active = !sleeping && mount.concealment == 0;
        let angle = if obj.severed() {
            obj.barrel_angle()
        } else if active {
            frames[usize::from(corner)].to_radians()
        } else {
            DOWN
        };
        Self {
            death: None,
            variant,
            chassis: mount::Chassis::new(spec, obj),
            level,
            perception: Self::perception_at(obj, seed, level),
            armor_hp: spec.armor_hp * Self::armor_scale(level),
            home,
            sweep: mount.sweep,
            corner,
            watch: 0,
            angle,
            previous_angle: angle,
            traverse: default(),
            phase: 0.,
            cooldown: 0.,
            spent: 0,
            recoil: 0.,
            stun: 0,
            fold: if spec.body == 0 && mount.concealment > 0 && !obj.severed() {
                6
            } else {
                0
            },
            state: u8::from(active),
            wait: 0,
            awareness: 0,
            reported: None,
            last_shot: None,
            return_fire: false,
            hostility: default(),
            player_locked: None,
            mine: None,
            unit_target: None,
            resident_attacker: None,
            check: (seed % 10) as u8,
            notice_delay: 0,
            last_hp: hp,
            hit_alarm: false,
            demask: Demask::default(),
        }
    }

    fn origin(position: Vec2, height: f32, spec: &TurretSpec) -> Vec2 {
        // UnitTurret.setWeaponPos is independent from the visual pivot.
        let y = match spec.body {
            0 | 4 => 12.,
            _ => spec.y,
        };
        position + Vec2::Y * (y / TILE - height * 0.5)
    }

    // Unit.findCel prefers the last attacker. Hearing a report establishes
    // hostility but never supplies this target or bypasses the sight check.
    pub(crate) fn attacked_by(&mut self, who: Offender) {
        self.hostility.remember(who, true);
        self.resident_attacker = matches!(who, Offender::Resident(..)).then_some(who);
    }

    pub(crate) fn provoke_player(&mut self, owner: PlayerId) {
        self.attacked_by(Offender::Player(owner));
    }

    /// UnitTurret.alarma enters tracking immediately. Hidden mounts retract
    /// once the search timer expires instead of scanning continuously.
    pub(super) fn alarm(&mut self, point: Option<Vec2>) {
        // Unit.budilo shares coordinates between robots, never a lock.
        // The sender can also hear its own call.
        if let Some(point) = point {
            if self.player_locked.is_some() || self.mine.is_some() || self.unit_target.is_some() {
                return;
            }
            self.reported = Some(point);
        }
        self.notice_delay = 0;
        self.state = 3;
        self.wait = 0;
        self.check = 0;
        self.awareness = MEMORY + 10;
    }

    pub(crate) fn retracted(&self, object: &crate::room::Object) -> bool {
        self.state == 0
            && !object.severed()
            && object
                .actor
                .as_ref()
                .and_then(|actor| actor.mount)
                .is_some_and(|mount| mount.concealment != 0)
    }

    // A ceiling mount sweeps across the floor. The vertical field shared
    // by both poses must not disappear as the barrel crosses straight down.
    fn below_mount(body: u8, angle: f32) -> bool {
        matches!(body, 0 | 4) && angle.sin() <= -std::f32::consts::FRAC_1_SQRT_2
    }

    fn sector(&self, body: u8, angle: f32) -> bool {
        // UnitTurret.putLoc gives only the wall and fixed models a vKonus.
        // In particular the floor model's pivot is above a standing player.
        match body {
            2 | 5 => {
                angle_delta(self.angle, angle).abs() <= std::f32::consts::FRAC_PI_4 + f32::EPSILON
            }
            3 => (angle - self.home).cos() >= std::f32::consts::FRAC_PI_8.cos(),
            _ => {
                self.state != 1
                    || Self::below_mount(body, angle)
                    || angle.cos() * self.angle.cos() >= 0.
            }
        }
    }

    pub(super) fn witnesses(
        &self,
        room: &Room,
        obj: &crate::room::Object,
        spec: &TurretSpec,
        pos: Vec2,
        point: Vec2,
    ) -> bool {
        if obj.turret_sleeping() || obj.severed() {
            return false;
        }
        let origin = Self::origin(pos, obj.size[1], spec);
        let hidden = obj
            .actor
            .as_ref()
            .and_then(|a| a.mount)
            .map_or(0, |m| m.concealment);
        let observer = self.observer(spec.body, hidden, origin, pos);
        self.sector(spec.body, (point - origin).to_angle())
            && opponents::visible(room, origin, point, observer.facing, observer.vision)
    }

    fn observer(&self, body: u8, hidden: u8, origin: Vec2, center: Vec2) -> Observer {
        Observer {
            delay: self.notice_delay,
            eye: origin,
            center,
            vision: match (self.state, hidden) {
                (0, 2) => 0.,
                (0, 1) => 0.35,
                _ => 1.,
            },
            facing: (self.state == 1 && matches!(body, 0 | 1 | 4))
                .then(|| self.angle.cos().signum()),
            hearing: 0.,
            scent_range: 0.,
            perception: self.perception,
        }
    }

    fn can_target_player(&self, id: PlayerId, stats: &Vitals, senses: &Senses) -> bool {
        stats.active() && !senses.pacifies(self.hostility.player(id))
    }

    fn sees_player(
        &self,
        body: u8,
        mut observer: Observer,
        room: &Room,
        actor: &Player,
        bonuses: &Bonuses,
        senses: &mut Senses,
    ) -> bool {
        let point = actor.feet + Vec2::Y * actor.height(room) * 0.6;
        let angle = (point - observer.eye).to_angle();
        if observer.vision == 0. || !self.sector(body, angle) {
            return false;
        }
        if self.check.is_multiple_of(10) {
            if Self::below_mount(body, angle) {
                // The sector already admits this ray. Do not apply a walking
                // observer's rear rejection or downward range penalty again.
                observer.facing = None;
                if !actor.crouched && !actor.in_cover() {
                    observer.perception = observer.perception.max(0.);
                }
            }
            senses.detect(room, actor, bonuses, observer) == Detection::Seen
        } else {
            self.player_locked.is_some() && room.line_open(observer.eye, point)
        }
    }

    fn lost(&mut self, check: bool, retract: bool, body: u8, origin: Vec2) {
        // A broken sight line cancels the lock immediately. The reaction
        // timer and the later search state outlive a brief occlusion.
        self.player_locked = None;
        if check {
            self.awareness = self.awareness.saturating_sub(1);
        }
        if self.state == 2 && self.wait > 0 {
            self.wait -= 1;
            return;
        }
        if self.awareness == 0 {
            self.reported = None;
            if retract {
                self.sleep();
                return;
            }
        }
        self.state = if self.awareness > 0 { 4 } else { 1 };
        if let Some(point) = self.last_shot {
            if self.awareness > MEMORY && self.reported.is_none() {
                if check {
                    // UnitTurret offsets the remembered point by up to 40 pixels.
                    let offset = vec2(fastrand::f32() - 0.5, fastrand::f32() - 0.5) * (80. / TILE);
                    self.approach(body, (point + offset - origin).to_angle(), 0.05);
                }
                return;
            }
            self.last_shot = None;
        }
        // Look toward the last report until a sight check in that direction.
        // The normal target pass still owns visibility and permission to fire.
        if let Some(point) = self.reported {
            if point == origin || self.approach(body, (point - origin).to_angle(), 0.2) && check {
                self.reported = None;
            }
            return;
        }
        self.scan(body);
    }

    fn scan(&mut self, body: u8) {
        let frames = poses(body, self.home == PI, self.sweep);
        if self.watch == 0 {
            self.corner = (self.corner + 1) % frames.len() as u8;
            self.watch = if body == 4 { 80 } else { 120 };
        } else {
            self.watch -= 1;
        }
        let speed = match body {
            1 => 0.1,
            3 => 0.01,
            4 => 0.05,
            _ => 0.015,
        };
        // Approach a pose even when the previous animation ended outside
        // the idle arc. Reversing velocity there would oscillate forever.
        self.approach(body, frames[usize::from(self.corner)].to_radians(), speed);
    }

    // UnitTurret.hack(1) returns to patrol. Preserve the physical
    // orientation and cooldown, but never transfer a hostile lock.
    pub(crate) fn reprogram(&mut self) {
        self.clear_target();
        self.state = 1;
    }

    fn sees_unit(&self, room: &Room, body: u8, observer: Observer, point: Vec2) -> bool {
        let delta = point - observer.eye;
        let range = 4. * 1000. / TILE * room.sight.range * observer.vision;
        observer.vision > 0.
            && delta.length_squared() <= range * range
            && self.sector(body, delta.to_angle())
            && room.line_open(observer.eye, point)
    }

    fn targets_resident(
        &self,
        room: &Room,
        body: u8,
        observer: Observer,
        group: Group,
        target: ResidentMark,
    ) -> bool {
        let who = target.resident();
        (!group.rival(Group::Player) || self.resident_attacker == Some(who))
            && group.can_attack(target.group, self.hostility.hostile_to(who))
            && self.sees_unit(room, body, observer, target.center)
    }

    /// UnitTurret.findCel keeps its prior unit while Unit.isMeet holds.
    /// Only acquiring a new one requires vision. Barriers still intercept
    /// a shot on its way to a previously detected target.
    fn reprogrammed_target(
        &self,
        targets: &Targets,
        room: &Room,
        group: Group,
        body: u8,
        observer: Observer,
        check: bool,
    ) -> Option<(Vec2, Entity)> {
        let candidate = |(entity, pos, hp, prop, brain): Resident<'_>| {
            let obj = &room.objects[prop.0];
            // Recheck the live allegiance even for a retained lock. A second
            // terminal can switch that device while our shot is warming up.
            if !hp.alive()
                || !obj.enabled
                || obj.broken
                || !group.can_attack(
                    Group::of(obj)?,
                    self.hostility.hostile_to(obj.offender(prop.0)),
                )
                || brain.is_some_and(Brain::collapsing)
            {
                return None;
            }
            let visible = brain.is_none_or(Brain::can_point);
            let point = pos.0 + Vec2::Y * (obj.size[1] * 0.1);
            Some((prop.0, point, entity, visible))
        };
        if let Some((_, point, entity, _)) = self
            .unit_target
            .and_then(|id| targets.get(id).ok())
            .and_then(candidate)
        {
            return Some((point, entity));
        }
        if !check || observer.vision <= 0. {
            return None;
        }
        let range = 4. * 1000. / TILE * room.sight.range * observer.vision;
        targets
            .iter()
            .filter_map(candidate)
            .filter(|&(_, point, _, visible)| {
                let delta = point - observer.eye;
                visible
                    && delta.length_squared() <= range * range
                    && (!matches!(body, 2 | 3 | 5) || self.sector(body, delta.to_angle()))
                    && room.line_open(observer.eye, point)
            })
            .min_by_key(|(index, ..)| *index)
            .map(|(_, point, entity, _)| (point, entity))
    }

    fn clear_target(&mut self) {
        self.traverse = default();
        self.return_fire = false;
        self.last_shot = None;
        self.player_locked = None;
        self.reported = None;
        self.mine = None;
        self.unit_target = None;
        self.resident_attacker = None;
        self.awareness = 0;
        self.wait = 0;
    }

    fn stand_down(&mut self) {
        self.clear_target();
        self.state = self.state.min(1);
    }

    pub(crate) fn player_vanished(&mut self, id: PlayerId) {
        if self.player_locked == Some(id) {
            self.stand_down();
        }
    }

    fn sleep(&mut self) {
        self.clear_target();
        self.state = 0;
        self.watch = 0;
        self.recoil = 0.;
        if !self.chassis.rigid {
            self.aim(DOWN, 0.1);
        }
    }

    fn next_fold(&self) -> u8 {
        // visualTurret0.osn stops on the deployed frame (drawn as separate
        // layers) and on frame 6. The return motion has its own keyframes.
        match self.fold {
            0 if self.state == 0 => 2,
            6 if self.state == 0 => 6,
            2..LAST_FOLD => self.fold + 1,
            _ => 0,
        }
    }

    fn aim(&mut self, direction: f32, speed: f32) {
        self.traverse.target = direction;
        self.traverse.rate = speed.copysign(angle_delta(self.angle, direction));
    }

    fn approach(&mut self, body: u8, direction: f32, speed: f32) -> bool {
        if matches!(body, 0 | 3 | 4) {
            // Take the path inside the bracket even if the blind arc is shorter.
            let (axis, arc) = if body == 3 {
                (self.home, PI / 6.)
            } else {
                (DOWN, 2. * PI / 3.)
            };
            let target = angle_delta(axis, direction).clamp(-arc, arc);
            self.traverse.target = axis + target;
            self.traverse.rate = speed.copysign(target - angle_delta(axis, self.angle));
        } else {
            self.aim(direction, speed);
        }
        self.angle == self.traverse.target
    }

    fn track(
        &mut self,
        body: u8,
        origin: Vec2,
        point: Vec2,
        rival: Option<Offender>,
        stunned: bool,
    ) {
        self.return_fire = false;
        self.reported = None;
        self.approach(body, (point - origin).to_angle(), 0.2);
        if self.state <= 1 {
            self.state = 2;
            self.wait = if self.mine.is_some() {
                5
            } else {
                fastrand::u8(30..40)
            };
        }
        if self.wait > 0 {
            self.wait -= 1;
        } else if !stunned {
            self.traverse.fire = Some((point, rival));
        }
    }

    fn rotate(&mut self, frames: f32) -> bool {
        self.previous_angle = self.angle;
        let step = self.traverse.rate * frames;
        if step == 0. {
            return self.angle == self.traverse.target;
        }
        let target = self.traverse.target;
        if angle_delta(self.angle, target).abs() <= step.abs() {
            self.angle = target;
            self.traverse.rate = 0.;
            true
        } else {
            self.angle = (self.angle + step + PI).rem_euclid(TAU) - PI;
            false
        }
    }

    fn begin_cycle(&mut self, delay: u16, capacity: u16, reload: u16) -> bool {
        if self.cooldown > 0. {
            return false;
        }
        self.cooldown += f32::from(delay);
        if capacity != 0 {
            self.spent += 1;
            if self.spent >= capacity {
                // Weapon.step advances t_reload only once t_attack reaches zero.
                self.spent = 0;
                self.cooldown += f32::from(reload);
            }
        }
        true
    }

    fn advance_clock(&mut self, dt: f32, active: bool) -> bool {
        self.phase += dt * REFERENCE_HZ;
        if self.phase < 1. {
            return false;
        }
        if !active {
            self.phase = 1.;
            return false;
        }
        self.phase -= 1.;
        self.traverse = default();
        true
    }

    fn display_angle(&self, t: f32) -> f32 {
        lerp_angle(self.previous_angle, self.angle, t)
    }

    #[cfg(feature = "client")]
    pub(super) fn visible_muzzle(
        &self,
        spec: &TurretSpec,
        room: &Room,
        feet: Vec2,
        t: f32,
    ) -> Vec2 {
        spec.muzzle(room, feet, self.variant, self.display_angle(t))
    }

    pub(crate) fn resident_action(
        &mut self,
        index: usize,
        center: Vec2,
        field: &mut ResidentField,
        frames: f32,
        pulse: bool,
    ) {
        let obj = &field.room.objects[index];
        let Some(group) = Group::assigned(obj) else {
            return;
        };
        let sleeping = obj.turret_sleeping();
        let mut fire = |gun: &mut Self, aim| {
            gun.emit(
                field.species,
                field.room,
                center,
                field.key,
                group,
                index,
                aim,
                field.commands,
                &mut *field.sound,
            );
        };
        if let Some(aim) = self.advance_barrel(frames)
            && !sleeping
        {
            fire(self, Some(aim));
        }
        if !pulse {
            return;
        }
        let spec = &field.species.turrets[&obj.id];
        let hostile = group.rival(Group::Player);
        self.notice_damage(obj.hp, !sleeping, hostile);
        self.notice_delay = self.notice_delay.saturating_sub(1);
        self.traverse = default();
        let stunned = self.step_timers();
        let origin = Self::origin(center, obj.size[1], spec);
        let hidden = obj
            .actor
            .as_ref()
            .and_then(|a| a.mount)
            .map_or(0, |m| m.concealment);
        if sleeping {
            self.sleep();
        }
        if spec.body == 0 && hidden != 0 {
            self.fold = self.next_fold();
        }
        if sleeping || spec.body == 5 {
            return;
        }
        let check = self.check.is_multiple_of(10);
        self.check = (self.check + 1) % 30;
        let can_scan =
            !stunned && self.notice_delay == 0 && (!hostile || self.resident_attacker.is_some());
        let target = if can_scan {
            let observer = self.observer(spec.body, hidden, origin, center);
            field
                .marks
                .iter()
                .find(|&&mark| self.targets_resident(field.room, spec.body, observer, group, mark))
        } else {
            None
        };
        if let Some(mark) = target {
            self.track(
                spec.body,
                origin,
                mark.center,
                Some(mark.resident()),
                stunned,
            );
            return;
        } else if !self.return_fire || stunned || self.fold != 0 || self.cooldown > 0. {
            self.lost(check, hidden != 0 && hostile, spec.body, origin);
            return;
        }
        self.return_fire = false;
        fire(self, None);
    }

    fn advance_barrel(&mut self, frames: f32) -> Option<(Vec2, Option<Offender>)> {
        // Cooldown starts at discharge, independent of the next AI tick.
        // Carry overshoot only if the next shot fires on this very step.
        self.cooldown = if self.cooldown > 0. {
            self.cooldown - frames
        } else {
            0.
        };
        self.recoil = (self.recoil - frames).max(0.);
        if !self.rotate(frames) || self.stun != 0 || self.cooldown > 0. {
            return None;
        }
        self.traverse.fire.take()
    }

    fn emit(
        &mut self,
        data: &CreatureData,
        scene: &Room,
        center: Vec2,
        room: crate::room::RoomKey,
        group: Group,
        source: usize,
        aim: Option<(Vec2, Option<Offender>)>,
        commands: &mut Commands,
        mut sound: impl FnMut(Vec2, &str),
    ) {
        if let Some((point, _)) = aim {
            self.awareness = MEMORY + 10;
            if self.state == 2 && self.player_locked.is_some() {
                commands.write_message(Alarm::robot_from(center, 750., point, group));
            }
            self.state = 3;
        }
        let shot = &data.turret_shots[&self.variant];
        if !self.begin_cycle(shot.delay, shot.capacity, shot.reload) {
            return;
        }
        // Show the firing bearing with the projectile on its first frame.
        self.previous_angle = self.angle;
        if let Some((point, _)) = aim {
            self.last_shot = Some(point);
        }
        self.expose(Demask::DEFAULT_SHINE);
        self.recoil = f32::from(shot.recoil - 1);
        let spec = &data.turrets[&scene.objects[source].id];
        let feet = center - Vec2::Y * (scene.objects[source].size[1] * 0.5);
        let origin = spec.muzzle(scene, feet, self.variant, self.angle);
        let spread = (fastrand::f32() - 0.5) * shot.spread.to_radians();
        let speed = crate::pulse::launch_speed(shot.speed, shot.gravity, shot.wave) * SPEED;
        sound(origin, &shot.sound);
        commands.spawn(flight::Droplet {
            source: Some(scene.objects[source].offender(source)),
            damage: shot.damage * (1. + self.level * 0.12),
            splash: shot.splash,
            precision: shot.precision,
            critical: Critical::weapon(shot.crit, shot.crit_damage, self.level),
            variant: self.variant,
            age: 0.,
            start: origin,
            visible_from: origin,
            stream: crate::pulse::Stream::from_kind(shot.stream),
            travel: ballistics::Travel::launched(false, aim.and_then(|(_, rival)| rival)),
            tail: None,
            linger: None,
            kind: shot.id.clone(),
            room,
            previous: origin,
            position: origin,
            velocity: Vec2::from_angle(self.angle + spread) * speed,
            group,
        });
    }
}

type Resident<'a> = (
    Entity,
    &'a Position,
    &'a Health,
    &'a Prop,
    Option<&'a Brain>,
);
type Targets<'w, 's> =
    Query<'w, 's, Resident<'static>, (Without<Intangible>, Or<(With<Brain>, With<Turret>)>)>;

type Turrets<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Prop,
        &'static Position,
        &'static Health,
        &'static mut Turret,
        Option<&'static mut Emergence>,
        Has<ScriptedShot>,
    ),
>;

pub(super) fn update(
    mut commands: Commands,
    (room, data, time): (Res<Room>, Res<CreatureData>, Res<Time<Fixed>>),
    (story, mut journey): (Res<crate::story::StoryState>, ResMut<crate::play::Journey>),
    mut players: Query<(Entity, &PlayerId, &Player, &Vitals, &mut Senses)>,
    population: Res<opponents::Population>,
    targets: Targets,
    companion: crate::play::summon::Companion,
    mut actors: Turrets,
    mut sounds: MessageWriter<SpatialCue>,
) {
    let at = journey.scene.at;
    let guests = players.iter().any(|(_, &id, ..)| id != PlayerId::HOST);
    let defeated = !guests && story.defeat > 0.;
    let protected = |id| guests && story.controls(id);
    for (entity, prop, position, health, mut turret, emergence, scripted) in &mut actors {
        if scripted {
            commands.entity(entity).remove::<ScriptedShot>();
        }
        let obj = &room.objects[prop.0];
        let spec = &data.turrets[&obj.id];
        let group = Group::assigned(obj);
        let hostile = group.is_some_and(|side| side.rival(Group::Player));
        let sleeping = !obj.enabled || obj.turret_sleeping();
        let mut targets_player = false;
        for (target, &id, _, vitals, mut senses) in &mut players {
            if !vitals.active() || protected(id) {
                turret.player_vanished(id);
            }
            let enemy = hostile && !protected(id) && turret.can_target_player(id, vitals, &senses);
            targets_player |= enemy;
            if !enemy || !health.alive() || sleeping {
                senses.suspicion.remove(&Some(entity));
            }
            if enemy && spec.damage > 0. && senses.take_counter(entity) {
                commands.write_message(raider::Attack::touch(target, position.0, spec));
            }
        }
        let neutral = hostile && !targets_player;
        if !health.alive() {
            if emergence.is_some() {
                commands.entity(entity).remove::<Emergence>();
            }
            if turret.last_hp > 0. {
                if obj.breakaway_turret() {
                    commands.entity(entity).remove::<(
                        avian2d::prelude::Collider,
                        avian2d::prelude::RigidBody,
                        crate::play::Falling,
                    )>();
                }
                if matches!(turret.death, None | Some(Death::Physical | Death::Shatter)) {
                    sounds.write(SpatialCue(Cue(spec.sound.clone(), 1.), position.0));
                    #[cfg(feature = "client")]
                    for name in ["miniexpl", "metal", "metal", "metal", "metal"] {
                        commands.write_message(view::StatusParticle {
                            source: entity,
                            position: position.0,
                            name,
                        });
                    }
                }
                turret.last_hp = 0.;
            }
            continue;
        }
        if let Some(mut timer) = emergence {
            if timer.finished(time.delta_secs()) {
                commands.entity(entity).remove::<Emergence>();
            }
            continue;
        }
        // A torn mount still needs the destruction path above.
        let Some(group) = group else { continue };
        let controller = obj.actor.as_ref().unwrap();
        let hidden = controller.mount.expect("turret mount").concealment;
        turret.notice_damage(health.0, !room.base && !sleeping, hostile);
        let origin = Turret::origin(position.0, obj.size[1], spec);
        let mut fire = |turret: &mut Turret, commands: &mut Commands, aim| {
            turret.emit(
                &data,
                &room,
                position.0,
                at,
                group,
                prop.0,
                aim,
                commands,
                |point, sample| {
                    sounds.write(SpatialCue(Cue(sample.into(), 1.), point));
                },
            );
        };
        let active = guests || story.control || sleeping || room.base;
        let aim = if active {
            turret.advance_barrel(time.delta_secs() * REFERENCE_HZ)
        } else {
            turret.previous_angle = turret.angle;
            turret.traverse = default();
            None
        };
        // A switch can fire the mounted weapon without a hostile target.
        if scripted && obj.enabled && !room.base {
            fire(&mut turret, &mut commands, None);
        } else if aim.is_some() && !sleeping && !room.base && !(hostile && defeated) {
            fire(&mut turret, &mut commands, aim);
        }
        if !turret.advance_clock(time.delta_secs(), active) {
            continue;
        }
        if obj.enabled {
            turret.notice_delay = turret.notice_delay.saturating_sub(1);
        }
        let stunned = turret.step_timers();
        #[cfg(feature = "client")]
        if stunned && turret.stun.is_multiple_of(10) {
            discharge_particles(&mut commands, entity, position.0);
        }
        // A terminal disables actions immediately, but the pose still
        // returns to rest, including during a scripted loss of input.
        if sleeping {
            turret.sleep();
        }
        if spec.body == 0 && hidden != 0 {
            turret.fold = turret.next_fold();
        }
        if sleeping {
            continue;
        }
        // Safe areas suppress targeting and firing, not the powered
        // mount's idle sweep. Security shutdown still takes priority.
        if hostile && defeated {
            turret.stand_down();
            continue;
        }
        if room.base {
            if neutral {
                turret.return_fire = false;
                turret.unit_target = None;
            }
            if !stunned && turret.state != 0 {
                turret.scan(spec.body);
            }
            continue;
        }
        // UnitTurret.control checks a target every ten reference frames.
        // Other steps may lose line of sight but cannot accumulate detection.
        let check = turret.check.is_multiple_of(10);
        let check_lift = !stunned && turret.check.is_multiple_of(15);
        let observer = turret.observer(spec.body, hidden, origin, position.0);
        let retaliate = if hostile && spec.body != 5 && (check || turret.unit_target.is_some()) {
            let scan = |id| check || turret.unit_target == Some(id);
            turret
                .resident_attacker
                .and_then(|who| population.visible_actor(who))
                .filter(|&(id, mark)| {
                    scan(id) && turret.targets_resident(&room, spec.body, observer, group, mark)
                })
                .map(|(id, mark)| (mark.center, id))
                .or_else(|| {
                    players
                        .iter()
                        .filter_map(|(_, &owner, _, stats, _)| {
                            let (id, point, _) = companion.target(&room, (owner, stats))?;
                            (scan(id)
                                && turret.hostility.hostile_to(Offender::Companion(id))
                                && turret.sees_unit(&room, spec.body, observer, point))
                            .then_some((point, id))
                        })
                        .min_by_key(|(point, id)| {
                            (
                                bevy::math::FloatOrd(observer.eye.distance_squared(*point)),
                                *id,
                            )
                        })
                })
        } else {
            None
        };
        // UnitTurret.control only gives priority to a suspended mine. Seeing
        // one is independent of how visible its owner is, even when cloaked.
        let mine = players
            .iter()
            .filter_map(|(_, &id, _, vitals, senses)| {
                let lift = senses.carried?;
                let entity = lift.enemy_mine(4)?;
                (spec.body != 5
                    && targets_player
                    && !protected(id)
                    && turret.can_target_player(id, vitals, senses)
                    && retaliate.is_none()
                    && (turret.mine == Some(entity) || turret.state <= 1 && check_lift)
                    && lift.visible(
                        position.0,
                        obj.size[1],
                        observer.facing,
                        observer.vision,
                        |a, b| room.line_open(a, b),
                    )
                    && turret.sector(spec.body, (lift.center - origin).to_angle())
                    && room.line_open(origin, lift.center))
                .then_some((lift.center, entity))
            })
            .min_by_key(|(center, id)| {
                (
                    turret.mine != Some(*id),
                    center.distance_squared(origin).to_bits(),
                )
            });
        // A short circuit blocks firing immediately, but only drops an
        // existing lock (and its contact attack) on the next sight check.
        let mut acquired = None;
        let target = if stunned && check || !targets_player && turret.notice_delay != 0 {
            None
        } else if let Some((point, id)) = retaliate {
            Some((point, Some(id)))
        } else if !hostile {
            turret
                .reprogrammed_target(&targets, &room, group, spec.body, observer, check)
                .map(|(point, entity)| (point, Some(entity)))
        } else if neutral {
            None
        } else if let Some((center, entity)) = mine {
            Some((center, Some(entity)))
        } else {
            // UnitTurret.findCel gives the workshop's scripted device its
            // target directly. The projectile still collides with the map.
            acquired = players
                .iter_mut()
                .filter_map(|(target, &id, actor, vitals, mut senses)| {
                    if protected(id) || !turret.can_target_player(id, vitals, &senses) {
                        return None;
                    }
                    senses.observer = Some(entity);
                    let lock = spec.body == 5
                        || (check || turret.player_locked == Some(id))
                            && turret.sees_player(
                                spec.body,
                                observer,
                                &room,
                                actor,
                                &vitals.bonuses,
                                &mut senses,
                            );
                    lock.then(|| (target, id, player_target(&room, actor)))
                })
                .min_by_key(|(_, id, at)| {
                    (
                        turret.player_locked != Some(*id),
                        at.distance_squared(origin).to_bits(),
                        *id,
                    )
                });
            acquired.map(|(_, _, at)| (at, None))
        };
        turret.unit_target = target
            .and_then(|(_, entity)| entity)
            .filter(|_| mine.is_none());
        turret.check = (turret.check + 1) % 30;
        // Losing the mine cannot transfer its lock or short delay to the player.
        if turret.mine.is_some() && mine.is_none() {
            turret.state = 1;
            turret.wait = 0;
            turret.awareness = 0;
        }
        let Some((point, target_id)) = target else {
            turret.mine = None;
            // A hit can provoke one unaimed response along the current
            // barrel. It never supplies a target or the player's position.
            if turret.return_fire
                && hostile
                && !stunned
                && turret.fold == 0
                && turret.cooldown <= 0.
            {
                turret.return_fire = false;
                fire(&mut turret, &mut commands, None);
            }
            turret.lost(check, hidden != 0 && hostile, spec.body, origin);
            continue;
        };
        turret.mine = mine.map(|(_, entity)| entity);
        turret.player_locked = acquired.map(|(_, id, _)| id);
        if let Some((target, id, _)) = acquired {
            if !stunned {
                journey.spotted(id, spec.combat_track.as_ref());
            }
            if spec.damage > 0. {
                let (_, _, actor, _, mut senses) = players.get_mut(target).unwrap();
                let (center, size) = actor.bounds(&room);
                if (position.0 - center)
                    .abs()
                    .cmple((size + Vec2::from(obj.size)) * 0.5)
                    .all()
                    && senses.take_contact()
                {
                    commands.write_message(raider::Attack::touch(target, position.0, spec));
                }
            }
        }
        let rival = target_id.and_then(|id| {
            let (_, _, _, prop, _) = targets.get(id).ok()?;
            Some(room.objects[prop.0].offender(prop.0))
        });
        turret.track(spec.body, origin, point, rival, stunned);
    }
}

#[cfg(feature = "client")]
mod render;
#[cfg(feature = "client")]
pub(super) use render::install_view;

#[test]
fn patrol_sweep_stays_uniform_across_physics_and_control_steps() {
    let start = 15_f32.to_radians();
    let mut gun = Turret {
        angle: start,
        previous_angle: start,
        ..default()
    };
    let hz = crate::SIMULATION_HZ as f32;
    let mut step = 0;
    for frame in 0..200 {
        let time = frame as f32 / 240.;
        while step < (time * hz) as u32 {
            gun.rotate(REFERENCE_HZ / hz);
            if gun.advance_clock(1. / hz, true) {
                gun.scan(1);
            }
            step += 1;
        }
        let first = (hz / REFERENCE_HZ).ceil();
        let expected = start + 0.1 * REFERENCE_HZ * (time - (first + 1.) / hz).max(0.);
        assert!((gun.display_angle((time * hz).fract()) - expected).abs() < 1e-5);
    }
}

#[test]
fn moving_lock_can_fire_between_control_ticks_without_overshooting() {
    let mut gun = Turret {
        state: 3,
        ..default()
    };
    let step = REFERENCE_HZ / crate::SIMULATION_HZ as f32;
    for n in 1..=8 {
        let target = Vec2::from_angle(n as f32 * 0.1);
        gun.track(2, Vec2::ZERO, target, None, false);
        for _ in 0..2 {
            let from = gun.angle;
            assert!(gun.advance_barrel(step).is_none());
            assert!((gun.angle - from - 0.2 * step).abs() < 1e-5);
        }
        assert_eq!(gun.advance_barrel(step), Some((target, None)));
        assert!((gun.angle - target.to_angle()).abs() < 1e-6);
        assert!(gun.advance_barrel(step).is_none());
    }
}

#[test]
fn rapid_fire_keeps_its_period_when_the_barrel_arrives_on_an_ai_tick() {
    let mut gun = Turret {
        state: 3,
        ..default()
    };
    let target = Vec2::from_angle(0.16);
    let dt = 1. / crate::SIMULATION_HZ as f32;
    let mut shots = Vec::new();
    for tick in 1..=crate::SIMULATION_HZ {
        if gun.advance_barrel(dt * REFERENCE_HZ).is_some() {
            assert!(gun.begin_cycle(2, 90, 60));
            gun.recoil = 2.;
            shots.push(tick);
        }
        if gun.advance_clock(dt, true) {
            let stunned = gun.step_timers();
            gun.track(2, Vec2::ZERO, target, None, stunned);
        }
        if tick == 9 {
            assert_eq!(gun.recoil, 2.);
        }
    }
    assert_eq!(shots[0], 9);
    assert_eq!(shots.len(), 14);
    assert!(shots.windows(2).all(|w| matches!(w[1] - w[0], 8 | 9)));
}

#[test]
fn blocked_shot_wakes_a_powered_mount_without_a_lock_or_blind_return_fire() {
    let mut gun = Turret {
        last_hp: 10.,
        hit_alarm: true,
        ..default()
    };
    gun.notice_damage(10., false, true);
    gun.notice_damage(10., true, true);
    assert!(!gun.in_combat());
    gun.hit_alarm = true;
    gun.notice_damage(10., true, true);
    assert!(gun.in_combat() && gun.tracked_player().is_none() && !gun.return_fire);
    gun.notice_damage(9., true, true);
    assert!(gun.return_fire);
}

#[test]
fn turret_short_circuit_refreshes_without_stopping_the_weapon_clock() {
    let mut turret = Turret {
        player_locked: Some(PlayerId::HOST),
        cooldown: 5.,
        recoil: 2.,
        ..default()
    };
    turret.short_circuit();
    assert!(turret.step_timers() && turret.player_locked.is_some());
    turret.short_circuit();
    for remaining in (0..75).rev() {
        assert!(turret.advance_barrel(1.).is_none());
        assert!(turret.step_timers());
        assert_eq!(turret.stun, remaining);
    }
    assert_eq!((turret.cooldown, turret.recoil), (0., 0.));
    assert!(!turret.step_timers());
}

#[test]
fn floor_mount_spots_a_lower_target_on_patrol_and_rechecks_after_cover() {
    let mut room = super::tests::arena();
    let actor = Player::new(vec2(6., 1.));
    let eye = vec2(1., 1. + 60. / TILE);
    let mut npc = Turret {
        state: 1,
        angle: poses(1, false, None)[0].to_radians(),
        ..default()
    };
    let mut senses = Senses::default();
    let sees = |npc: &Turret, room: &Room, senses: &mut Senses| {
        npc.sees_player(
            1,
            npc.observer(1, 0, eye, eye),
            room,
            &actor,
            &Bonuses::default(),
            senses,
        )
    };
    assert!(actor.feet.y + actor.height(&room) * 0.6 < eye.y);
    for frame in 0..=40 {
        npc.check = frame % 30;
        assert_eq!(sees(&npc, &room, &mut senses), frame == 40);
    }
    assert_eq!(senses.observed(), SPOTTED);
    npc.state = 3;
    npc.player_locked = Some(PlayerId::HOST);
    npc.awareness = MEMORY + 10;
    npc.check = 1;
    room.tiles[2 * 8 + 3].solid = true;
    assert!(!sees(&npc, &room, &mut senses));
    npc.lost(false, false, 1, eye);
    assert_eq!(npc.state, 4);
    room.tiles[2 * 8 + 3].solid = false;
    assert!(!sees(&npc, &room, &mut senses));
    npc.check = 10;
    assert!(sees(&npc, &room, &mut senses));
    for _ in 0..MEMORY + 10 {
        npc.lost(true, false, 1, eye);
    }
    assert_eq!(npc.state, 1);
}

#[test]
fn direct_return_retains_deployment_and_combat_but_reacquires_targets() {
    let mut turret = Turret {
        state: 3,
        awareness: 12,
        unit_target: Some(Entity::PLACEHOLDER),
        check: 9,
        fold: 8,
        angle: -0.7,
        cooldown: 6.,
        armor_hp: 37.,
        ..default()
    };
    let back = turret.for_return();
    assert_eq!((back.fold, back.angle, back.cooldown), (8, -0.7, 6.));
    assert_eq!((back.state, back.awareness, back.armor_hp), (3, 12, 37.));
    assert!(back.unit_target.is_none() && back.check == 0);

    turret.unit_target = None;
    turret.mine = Some(Entity::PLACEHOLDER);
    turret.state = 2;
    turret.wait = 4;
    let back = turret.for_return();
    assert!(back.mine.is_none());
    assert_eq!((back.state, back.awareness, back.wait), (1, 0, 0));
}

#[test]
fn taking_control_clears_old_locks_without_snapping_the_mount() {
    let mut turret = Turret {
        state: 3,
        wait: 5,
        awareness: 8,
        player_locked: Some(PlayerId::HOST),
        mine: Some(Entity::PLACEHOLDER),
        angle: 0.65,
        cooldown: 4.,
        ..default()
    };
    turret.reprogram();
    assert!(turret.player_locked.is_none() && turret.mine.is_none());
    assert_eq!((turret.state, turret.awareness, turret.wait), (1, 0, 0));
    assert_eq!((turret.angle, turret.cooldown), (0.65, 4.));
}

#[test]
fn wall_sweeps_follow_the_room_reflection_only_during_patrol() {
    use TurretSweep::*;
    assert_eq!(poses(2, false, None).len(), 4);
    for (sweep, reflected, axis) in [
        (Down, Down, DOWN),
        (Up, Up, FRAC_PI_2),
        (Left, Right, PI),
        (Right, Left, 0.),
    ] {
        assert_eq!(sweep.reflected(), reflected);
        let arc = poses(2, false, Some(sweep));
        assert_eq!(arc.len(), 2);
        let mut mount = Turret {
            angle: arc[0].to_radians(),
            sweep: Some(sweep),
            ..default()
        };
        for _ in 0..240 {
            mount.scan(2);
            mount.rotate(1.);
            assert!(angle_delta(axis, mount.angle).abs() <= PI * 0.25 + 1e-6);
        }
        let goal = axis + FRAC_PI_2;
        mount.approach(2, goal, 0.2);
        assert!((0..20).any(|_| mount.rotate(1.)));
    }
}

#[test]
fn ceiling_mount_turns_under_its_bracket_and_rests_after_a_full_cycle() {
    let mut mount = Turret {
        angle: 30_f32.to_radians(),
        ..default()
    };
    for _ in 0..26 {
        let old = mount.angle;
        mount.approach(4, 120_f32.to_radians(), 0.2);
        mount.rotate(1.);
        assert!(angle_delta(old, mount.angle).abs() <= 0.20001);
        assert!(mount.angle.sin() <= 0.50001);
    }
    assert!((mount.angle.cos() - 150_f32.to_radians().cos()).abs() < 1e-6);
    for _ in 0..4 {
        assert!(mount.begin_cycle(25, 5, 30));
        assert_eq!(mount.cooldown, 25.);
        assert!(!mount.begin_cycle(25, 5, 30));
        mount.cooldown = 0.;
    }
    assert!(mount.begin_cycle(25, 5, 30));
    assert_eq!((mount.cooldown, mount.spent), (55., 0));
}

#[test]
fn turret_returns_from_outside_its_idle_arc_and_sleeps_facing_down() {
    let mut npc = Turret {
        angle: -5_f32.to_radians(),
        home: DOWN,
        state: 3,
        wait: 3,
        awareness: 8,
        ..default()
    };
    for _ in 0..15 {
        let previous = npc.angle;
        npc.scan(0);
        npc.rotate(1.);
        assert!(npc.angle < previous);
    }
    for _ in 0..20 {
        let previous = npc.angle;
        npc.sleep();
        npc.rotate(1.);
        assert!(angle_delta(previous, npc.angle).abs() <= 0.10001);
    }
    assert_eq!((npc.state, npc.wait, npc.awareness), (0, 0, 0));
    assert_eq!(npc.angle, DOWN);
    npc.sleep();
    assert_eq!(npc.angle, DOWN);
}

#[test]
fn turret_combat_turns_twice_as_fast_but_cannot_snap_or_overshoot() {
    let mut npc = Turret::default();
    let eye = vec2(9., 3.);
    let point = eye + Vec2::Y;
    npc.alarm(Some(point));
    assert_eq!(npc.angle, 0.);
    npc.lost(true, false, 2, eye);
    npc.rotate(1.);
    assert!((npc.angle - 0.2).abs() < 1e-6);
    assert!(npc.player_locked.is_none() && npc.reported == Some(point));
    npc.approach(2, 0.25, 0.2);
    npc.rotate(1.);
    assert_eq!(npc.angle, 0.25);
    npc.sleep();
    npc.rotate(1.);
    assert!(npc.reported.is_none());
    assert!((npc.angle - 0.15).abs() < 1e-6);

    npc.alarm(Some(point));
    for frame in 0..=10 {
        npc.lost(frame % 10 == 0, false, 2, eye);
        npc.rotate(1.);
    }
    assert!((npc.angle - FRAC_PI_2).abs() < 1e-6);
    assert!(npc.player_locked.is_none() && npc.reported.is_none());
    npc.lost(false, false, 2, eye);
    npc.rotate(1.);
    assert_ne!(npc.angle, FRAC_PI_2);
}

#[test]
fn turret_turns_across_the_wrap_and_stops_on_its_pose() {
    let start = 165_f32.to_radians();
    let end = -start;
    let mut gun = Turret {
        angle: start,
        ..default()
    };
    gun.aim(end, 0.1);
    for _ in 0..6 {
        gun.rotate(1.);
        assert!(gun.angle.cos() < -0.96);
    }
    assert_eq!(gun.angle, end);
    gun.rotate(1.);
    assert_eq!(gun.angle, end);
}

#[test]
fn hidden_mount_finishes_each_animation_and_waits_in_cover() {
    let mut mount = Turret::default();
    for frame in [2, 3, 4, 5, 6, 6] {
        mount.fold = mount.next_fold();
        assert_eq!(mount.fold, frame);
    }
    mount.alarm(None);
    for frame in [7, 8, 9, 10, 11, 12, 0, 0] {
        mount.fold = mount.next_fold();
        assert_eq!(mount.fold, frame);
    }
}

#[test]
fn ordinary_mount_requires_a_visible_direct_attacker() {
    let mut room = super::tests::arena();
    let mut turret = Turret::default();
    let observer = Observer::test_at(vec2(1.5, 2.5), Some(1.));
    let mut guard = ResidentMark {
        index: 2,
        generation: 1,
        group: Group::Player,
        center: vec2(5.5, 2.5),
        half: Vec2::splat(0.5),
        vx: 0.,
    };
    let targets = |gun: &Turret, room: &Room, mark| {
        gun.targets_resident(room, 2, observer, Group::Turrets, mark)
    };
    turret.hostility.remember(guard.resident(), false);
    assert!(!targets(&turret, &room, guard));
    turret.attacked_by(guard.resident());
    assert!(targets(&turret, &room, guard));
    room.tiles[2 * 8 + 3].solid = true;
    assert!(!targets(&turret, &room, guard));
    room.tiles[2 * 8 + 3].solid = false;
    guard.group = Group::Robots;
    assert!(!targets(&turret, &room, guard));
    guard.group = Group::Player;
    guard.generation += 1;
    assert!(!targets(&turret, &room, guard));
}

#[test]
#[ignore = "requires the compiled tutorial mounts"]
fn reprogrammed_mount_retains_a_hostile_device_but_never_a_new_ally() {
    let intro: crate::room::Region = crate::content::test_game().decode("region").unwrap();
    let template = intro
        .rooms
        .values()
        .flat_map(|r| &r.objects)
        .find(|o| o.is_turret())
        .unwrap();
    let mut room = super::tests::arena();
    room.objects = vec![template.clone(); 3];
    let mut world = World::new();
    let ids = [6., 4., 1.]
        .into_iter()
        .enumerate()
        .map(|(i, x)| {
            room.objects[i].enabled = true;
            world
                .spawn((
                    Turret::default(),
                    Prop(i),
                    Position(vec2(x, 2.)),
                    Health(1.),
                ))
                .id()
        })
        .collect::<Vec<_>>();
    room.objects[0].enabled = false;
    room.objects[2].actor.as_mut().unwrap().ai = "ally".into();
    let mut state = bevy::ecs::system::SystemState::<(Targets, Turrets)>::new(&mut world);
    let (targets, mut actors) = state.get_mut(&mut world).unwrap();
    let mut npc = actors.get_mut(ids[2]).unwrap().4;
    npc.reprogram();
    let observer = npc.observer(0, 0, vec2(1., 2.), vec2(1., 2.));
    let detect = |npc: &Turret, room: &Room| {
        let group = Group::of(&room.objects[2]).unwrap();
        npc.reprogrammed_target(&targets, room, group, 0, observer, true)
            .map(|(_, target)| target)
    };
    npc.unit_target = detect(&npc, &room);
    assert_eq!(npc.unit_target, Some(ids[1]));
    room.objects[0].enabled = true;
    assert_eq!(detect(&npc, &room), Some(ids[1]));
    room.tiles[2 * 8 + 3].solid = true;
    assert_eq!(detect(&npc, &room), Some(ids[1]));
    room.objects[1].actor.as_mut().unwrap().ai = "ally".into();
    assert_eq!(detect(&npc, &room), None);
    room.tiles[2 * 8 + 3].solid = false;
    assert_eq!(detect(&npc, &room), Some(ids[0]));
    npc.unit_target = Some(ids[0]);
    room.objects[0].power_down_turret();
    assert_eq!(detect(&npc, &room), None);
}

#[test]
#[ignore = "requires the compiled workshop and creature tables"]
fn workshop_mounts_keep_their_profiles_and_scale_once() {
    let data = &crate::content::CREATURES;
    let workshop = crate::content::test_land("workshop");
    let mut profiles = std::collections::BTreeSet::new();
    for room in workshop.rooms.values() {
        for obj in room.objects.iter().filter(|o| o.is_turret()) {
            let spec = &data.turrets[&obj.id];
            if !profiles.insert(spec.body) {
                continue;
            }
            let mut resident = obj.clone();
            resident.actor.as_mut().unwrap().campaign = -1;
            resident.initialize_unit(None);
            let mut turret = Turret::mounted(&resident, spec, &room.name, resident.hp);
            assert_eq!(resident.hp, resident.leveled_health(obj.hp));
            assert!((18.0..=28.).contains(&turret.level));
            match spec.body {
                0 => {
                    assert_eq!(turret.fold, 6);
                    assert!(!spec.resistance(&resident).available_for_lift());
                    resident.enabled = true;
                    let mut world = World::new();
                    let entity = world
                        .spawn((Prop(0), Position(Vec2::ONE), Health(resident.hp), turret))
                        .id();
                    let mut targets = world.query::<crate::play::TargetBody>();
                    assert!(
                        targets
                            .get(&world, entity)
                            .unwrap()
                            .pose(&resident)
                            .is_none()
                    );
                    world.get_mut::<Turret>(entity).unwrap().alarm(None);
                    assert!(
                        targets
                            .get(&world, entity)
                            .unwrap()
                            .pose(&resident)
                            .is_some()
                    );
                }
                3 => {
                    let side = Vec2::X * turret.home.cos();
                    let front = turret.defend(spec, 100., 0, -side, 1., 0.);
                    let back = turret.defend(spec, 100., 0, side, 1., 0.);
                    assert!((back.amount - front.amount - 25.).abs() < 0.001);
                    let at = |distance: f32| {
                        Turret::melee_approach(Vec2::ZERO, side * (-distance / TILE))
                    };
                    assert_eq!(turret.defend(spec, 100., 0, at(25.), 1., 0.), front);
                    assert_eq!(turret.defend(spec, 100., 0, at(26.), 1., 0.), back);
                }
                5 => {
                    assert_eq!(spec.damage_taken(100., 0), 0.);
                }
                _ => unreachable!(),
            }
        }
    }
    assert_eq!(profiles, [0, 3, 5].into());
}

#[test]
#[ignore = "requires the compiled turret profiles and artwork"]
fn turret_muzzles_follow_the_head_extent_and_respect_cover() {
    let data = &crate::content::CREATURES;
    let mut room = crate::creature::tests::arena();
    let pivot = vec2(3.5, 2.75);
    for &variant in data.turret_shots.keys() {
        let half = TurretSpec::head_half_size(variant);
        #[cfg(feature = "client")]
        {
            let key = format!("creatures/turrets/head{variant}/1");
            let size = Vec2::from(crate::content::VECTOR.sizes[&key].map(|v| v as f32));
            assert_eq!(half, size / (4. * TILE), "{key}");
        }
        for spec in data.turrets.values() {
            let feet = pivot - spec.pivot();
            for angle in [0., FRAC_PI_2, PI, DOWN] {
                let muzzle = spec.muzzle(&room, feet, variant, angle);
                let expected = pivot + Vec2::from_angle(angle) * (half.x - 1. / TILE);
                assert!(
                    muzzle.distance(expected) < 0.001,
                    "{} {variant} {angle} {muzzle:?}",
                    spec.id
                );
            }
        }
    }
    let spec = &data.turrets["turret2"];
    room.tiles[2 * 8 + 4].solid = true;
    assert_eq!(spec.muzzle(&room, pivot - spec.pivot(), 2, 0.), pivot);
}

#[test]
#[ignore = "requires the compiled buttons trial and creature tables"]
fn timed_gates_and_sweeping_mount_can_reach_their_switches() {
    use crate::room::Effect;

    let mut room = crate::content::LIBRARIES["random_plant"]
        .templates
        .iter()
        .find(|t| t.name == "buttons1")
        .unwrap()
        .room
        .clone();
    let data = &crate::content::CREATURES;
    let linked = room
        .objects
        .iter()
        .flat_map(|o| &o.actions)
        .find_map(|event| match event {
            Effect::Shoot(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let source = room.objects.iter().find(|o| &o.uid == linked).unwrap();
    let spec = &data.turrets[&source.id];
    let mut mount = Turret::mounted(source, spec, &room.name, source.hp);
    let origin = Turret::origin(source.center.into(), source.size[1], spec);
    let target = room.objects.iter().find(|o| o.uid == "buttons1F1").unwrap();
    let point = Vec2::from(target.center);
    assert!(
        target
            .impact
            .unwrap()
            .accepts(target, data.turret_shots[&mount.variant].kind)
    );
    assert!(room.line_open(origin, point));
    assert!((0..4 * 121).any(|_| {
        mount.scan(spec.body);
        mount.rotate(1.);
        let feet = Vec2::from(source.center) - Vec2::Y * source.size[1] * 0.5;
        let muzzle = spec.muzzle(&room, feet, mount.variant, mount.angle);
        let reach = Vec2::from_angle(mount.angle) * muzzle.distance(point);
        flight::entry_fraction(muzzle - point, reach, Vec2::from(target.size) * 0.5).is_some()
    }));

    let start = room
        .objects
        .iter()
        .find(|o| o.all_action == "open" && o.kind == Kind::Button)
        .unwrap();
    let from = Vec2::from(start.center);
    let to = room
        .objects
        .iter()
        .find(|o| o.uid == "buttons1F2")
        .map(|o| Vec2::from(o.center))
        .unwrap();
    let gates: Vec<_> = room
        .objects
        .iter()
        .enumerate()
        .filter_map(|(id, o)| (o.kind == Kind::Door && o.group == start.group).then_some(id))
        .collect();
    assert_eq!(gates.len(), 3);
    assert!(!room.line_open(from, to));
    for &index in &gates {
        assert_eq!(room.objects[index].auto_close, 60. / REFERENCE_HZ);
        room.set_door(index, true);
    }
    assert!(room.line_open(from, to));
    assert!(
        room.tiles
            .iter()
            .any(|tile| tile.solid && !room.blocks_ray(*tile))
    );
    room.set_door(gates[0], false);
    assert!(!room.line_open(from, to));
}

#[test]
#[ignore = "requires the compiled tutorial and creature tables"]
fn ceiling_mount_sees_a_walker_cross_below_in_the_tutorial() {
    let pack = crate::content::test_game();
    let region: crate::room::Region = pack.decode("region").unwrap();
    let data = &crate::content::CREATURES;
    let room = &region.rooms[&[0, 3, 0]];
    let source = room.objects.iter().find(|o| o.id == "turret0").unwrap();
    let spec = &data.turrets[&source.id];
    let eye = Turret::origin(source.center.into(), source.size[1], spec);
    for pose in poses(spec.body, false, None) {
        let mut gun = Turret::mounted(source, spec, &room.name, source.hp);
        gun.angle = pose.to_radians();
        let mut senses = Senses::default();
        for i in 0..=4 {
            let player = Player::new(vec2(eye.x - 2. + i as f32, room.rows as f32 - 8.));
            gun.check = (i * 10) % 30;
            let seen = gun.sees_player(
                spec.body,
                gun.observer(spec.body, 0, eye, source.center.into()),
                room,
                &player,
                &Bonuses::default(),
                &mut senses,
            );
            assert_eq!(
                seen,
                i == 4,
                "pose {pose}, tick {i}, meter {}",
                senses.observed()
            );
        }
        let behind_floor = Player::new(vec2(eye.x, room.rows as f32 - 13.));
        gun.check = 0;
        assert!(!gun.sees_player(
            spec.body,
            gun.observer(spec.body, 0, eye, source.center.into()),
            room,
            &behind_floor,
            &Bonuses::default(),
            &mut senses
        ));
    }
}

#[test]
fn turret_remembers_fire_direction_without_an_occluded_lock() {
    let mut gun = Turret {
        player_locked: Some(PlayerId::HOST),
        awareness: MEMORY + 2,
        last_shot: Some(Vec2::X * 10.),
        ..default()
    };
    gun.lost(true, false, 1, Vec2::ZERO);
    assert!(gun.player_locked.is_none() && gun.last_shot.is_some());
    gun.lost(true, false, 1, Vec2::ZERO);
    assert!(gun.last_shot.is_none());
}
