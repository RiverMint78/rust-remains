//! Player and allied effects share trajectory, contact and visual timing.
//! Only their input, origin, and cost differ.
use super::{
    strike::{Avoidance, Blow, Contacts, HitEffects, Impact, Reaction, WeaponStats},
    swing::samples,
    *,
};
use crate::{
    catalog::Id,
    creature::{Disturbance, Incoming, Level, Passed},
    magazine::{AttackError, FirePhase},
    pip_data::{Entry, RangedSpec},
    pulse::{PulseData, PulseFx},
};

#[derive(Component, Default, Clone)]
pub(crate) struct Aim {
    // UnitPlayer.actions advances the equipped weapon and both quick hands.
    // A weapon also bound to a shortcut has just one clock and one pose.
    hands: [WeaponAim; 3],
    // Only a new pull needs permission. A committed burst or swing
    // keeps advancing when the primary hand is blocked.
    pull: Option<(usize, Action)>,
}

#[derive(Default, Clone)]
pub(crate) struct WeaponAim {
    pub id: Option<Id>,
    pub previous: Vec2,
    pub origin: Vec2,
    pub angle: f32,
    pub side: f32,
    center: Vec2,
    bearing: f32,
    recoil: f32,
    climb: f32,
    release: f32,
    cycle: Cycle,
}

/// The gun owns its remaining shots even after a key release or a
/// cancelled S.A.T.S. order. Never spend a different order on them.
#[derive(Clone, Copy)]
struct Series {
    left: std::num::NonZeroU8,
    order: Option<sats::OrderId>,
}

#[derive(Default, Clone)]
struct Cycle {
    charge: f32,
    series: Option<Series>,
    recovery: f32,
    sound_tick: f32,
    #[cfg(any(feature = "client", test))]
    flash: Option<Flash>,
}

#[cfg(any(feature = "client", test))]
#[derive(Clone)]
struct Flash {
    age: f32,
    length: f32,
}

impl Cycle {
    // Weapon.shoot restarts the same clip when t_shoot <= 1, then sets
    // t_shoot to 3. The next eligible shot is two source frames later.
    #[cfg(any(feature = "client", test))]
    fn flash(&mut self, frames: usize, dt: f32) {
        // Rapid fire carries the fractional cooldown across fixed steps.
        // Its second shot can land just under one step before frame two.
        if self.flash.as_ref().is_none_or(|fx| fx.age + dt > 2.) {
            self.flash = Some(Flash {
                age: 0.,
                length: frames as f32,
            });
        }
    }

    fn tick(&mut self, selected: bool, dt: f32) {
        #[cfg(any(feature = "client", test))]
        if let Some(fx) = &mut self.flash {
            fx.age += dt;
            if fx.age >= fx.length.max(2.) {
                self.flash = None;
            }
        }
        self.recovery = (self.recovery - dt).max(0.);
        if !selected {
            self.charge = (self.charge - dt).max(0.);
            self.sound_tick = 0.;
        }
    }

    // Both the firing check and WMagic's recovery use t_prep before
    // Weapon.actions spends a frame. Even an instant cast starts at two.
    fn pull_charge(&self, warmup: u16) -> f32 {
        if self.charge < f32::from(warmup) + 10. {
            self.charge + 2.
        } else {
            self.charge
        }
    }

    fn prepare(&mut self, held: bool, warmup: u16, dt: f32) -> bool {
        let threshold = f32::from(warmup);
        let ready = self.pull_charge(warmup) >= threshold;
        self.charge = if held {
            (self.charge + dt).min(threshold + 10.)
        } else {
            (self.charge - dt).max(0.)
        };
        held && (ready || self.charge >= threshold)
    }

    fn accepts_pull(
        &self,
        input: &mut Controls,
        action: Action,
        latched: bool,
        casting: bool,
    ) -> bool {
        if !latched && self.recovery == 0. {
            return true;
        }
        // WMagic.attack returns false while locked. UnitPlayer only
        // checks that return value on the main trigger, never the quick hand.
        if casting && action == Action::Attack {
            input.consume(&[action]);
        }
        false
    }

    // Weapon.actions runs once per reference frame. One request per
    // reference frame sustains the sample without allocating on every tick.
    fn preparation(
        &mut self,
        owner: PlayerId,
        sample: &str,
        position: Vec2,
        charge: Option<f32>,
        dt: f32,
    ) -> Option<MotorCue> {
        let Some(charge) = charge else {
            self.sound_tick = 0.;
            return None;
        };
        let start = self.sound_tick == 0.;
        let before = self.sound_tick.floor();
        self.sound_tick += dt;
        (start || before < self.sound_tick.floor()).then(|| MotorCue {
            owner,
            sample: sample.to_owned(),
            position,
            // Weapon.actions spends one reference frame after attack
            // added two, before seeking the sound at t_prep * 30 ms.
            start_charge: start.then_some((charge - 1.).max(0.)),
        })
    }

    fn order(&self, sats: &sats::Sats) -> Option<sats::OrderId> {
        sats.current_order()
            .filter(|id| self.series.is_none_or(|series| series.order == Some(*id)))
    }

    fn next(&self, burst: u8, order: Option<sats::OrderId>) -> (Option<Series>, f32) {
        let count = self.series.map_or(burst, |series| series.left.get());
        let next =
            std::num::NonZeroU8::new(count.saturating_sub(1)).map(|left| Series { left, order });
        // Weapon.actions has a silent final interval on a timed burst.
        (next, if count == 1 { 2. } else { 1. })
    }
}

struct Volley {
    wear: f32,
    drift: f32,
    index: u8,
    radius: f32,
}

mod allied;
pub(crate) use allied::{AlliedCycle, Discharge};
mod contact;
pub(crate) use contact::remaining;
pub(super) use contact::{Segment, Sweep};
pub(super) mod trajectory;
pub(crate) use trajectory::{Trajectory, WaterContact, ballistic_step, fan};

#[derive(Resource, Default)]
pub(crate) struct Flights {
    ordinary: Vec<Flight>,
    through: Vec<Flight>,
}

impl Flights {
    #[cfg(feature = "client")]
    pub(crate) fn paths(&self) -> impl Iterator<Item = &Trajectory> {
        self.ordinary
            .iter()
            .chain(&self.through)
            .map(|shot| &shot.path)
    }

    fn launch(&mut self, shot: Flight) {
        // Piercing contact must finish Unit.damage before the next sample.
        // Explosions, on the other hand, feed burst::resolve before strike.
        if shot.pierce > 0. && shot.damage > 0. && shot.blast.is_none() {
            self.through.push(shot);
        } else {
            self.ordinary.push(shot);
        }
    }

    pub(crate) fn support(
        &mut self,
        level: Level,
        action: &crate::story::data::Support,
        spec: &RangedSpec,
        round: Option<&Entry>,
        marker: Vec2,
        aim: WeaponAim,
    ) {
        let mut stats = WeaponStats::support(action.scale);
        stats.skill = level.skill();
        stats.precision = (1. + stats.skill) * 0.5;
        stats.effects.critical = strike::Critical::weapon(spec.crit, spec.crit_damage, level.value);
        self.allied(&action.symbol, spec, aim, marker, stats, round);
    }

    pub(super) fn companion(
        &mut self,
        (owner, entity): (PlayerId, Entity),
        symbol: &str,
        spec: &RangedSpec,
        origin: Vec2,
        angle: f32,
    ) {
        let aim = WeaponAim {
            origin,
            angle,
            ..default()
        };
        let mut stats = WeaponStats::support(1.);
        stats.effects.companion = Some(entity);
        stats.effects.owner = owner;
        stats.effects.critical = strike::Critical::weapon(spec.crit, spec.crit_damage, 0.);
        self.allied(symbol, spec, aim, Vec2::ZERO, stats, None);
    }

    fn allied(
        &mut self,
        symbol: &str,
        spec: &RangedSpec,
        aim: WeaponAim,
        marker: Vec2,
        stats: WeaponStats,
        round: Option<&Entry>,
    ) {
        // Flight::new copies the owner to both direct and splash damage.
        let drift = fastrand::f32() - 0.5;
        for index in 0..spec.count {
            let mut flight = Flight::new(
                symbol,
                &aim,
                marker,
                spec,
                &stats,
                Volley {
                    wear: 0.,
                    drift,
                    index,
                    radius: 1.,
                },
            );
            flight.path.gunner = stats
                .effects
                .companion
                .map_or(crate::pulse::Gunner::Fixed, crate::pulse::Gunner::Companion);
            flight.apply_round(spec, round, 0.);
            self.launch(flight);
        }
    }
}

pub(super) type IncomingShot = Flight;

pub(super) enum ShotTarget {
    Object(usize, Vec2),
    Switch(usize),
    Charge(usize, toss::TossId),
}

pub(super) enum ShotStep {
    Flying,
    Candidate(ShotTarget, f32),
    Wall(IVec2, Vec2),
    Stopped(Option<burst::Burst>),
}

pub(super) struct Flight {
    pub(super) noise: f32,
    path: Trajectory,
    blast: Option<burst::Burst>,
    pub(super) damage: f32,
    pierce: f32,
    pub(super) force: f32,
    knock: f32,
    pub(super) kind: u8,
    confidence: f32,
    precision: f32,
    anti_precision: f32,
    pub(super) effects: HitEffects,
    designated: Option<Entity>,
    crossed: Vec<Passed>,
    transit: Option<Box<contact::Transit>>,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Effects<'w, 's> {
    journey: Option<Res<'w, Journey>>,
    avoidance: Avoidance<'w, 's>,
    mounts: Query<'w, 's, &'static crate::creature::Turret>,
    bodies: toss::Bodies<'w, 's>,
    fx: MessageWriter<'w, PulseFx>,
    hits: MessageWriter<'w, Blow>,
    bursts: MessageWriter<'w, burst::Burst>,
    signals: MessageWriter<'w, Disturbance>,
    preparation: MessageWriter<'w, MotorCue>,
}

pub(crate) fn anchor(
    player: &Player,
    room: &Room,
    cursor: Vec2,
    retract: bool,
    near: bool,
) -> Vec2 {
    let feet = player.feet;
    let height = player.height(room);
    if retract {
        return feet + Vec2::Y * height * 0.5;
    }
    let mut base = feet + Vec2::Y * height * if near { 0.4 } else { 0.7 };
    let facing = f32::from(player.facing);
    let width = player.size(room).x;
    if !near && player.ladder == 0 && (cursor.x - feet.x) * facing > width * 0.5 {
        let front = base + Vec2::X * width * facing;
        let tip = front + Vec2::X * (15. / TILE) * facing;
        if room.ray_blocker(front).is_none() && room.ray_blocker(tip).is_none() {
            base = front;
        }
    }
    if player.raised() && room.ray_blocker(base + Vec2::Y).is_none() {
        base.y += 1.;
    }
    base
}

impl Aim {
    #[cfg(feature = "client")]
    pub(crate) fn preparing(&self) -> bool {
        self.hands.iter().any(|hand| hand.cycle.sound_tick > 0.)
    }

    pub(crate) fn primary(&self) -> &WeaponAim {
        &self.hands[0]
    }

    #[cfg(feature = "client")]
    pub(crate) fn poses(&self) -> &[WeaponAim; 3] {
        &self.hands
    }

    fn equip(&mut self, mut ids: [Option<Id>; 3], center: Vec2) {
        for i in 1..ids.len() {
            if ids[..i].contains(&ids[i]) {
                ids[i] = None;
            }
        }
        if self.hands.iter().map(|hand| hand.id).eq(ids) {
            return;
        }
        let mut old = std::mem::take(&mut self.hands);
        self.hands = ids.map(|id| {
            if let Some(hand) = old.iter_mut().find(|hand| hand.id == id) {
                return std::mem::take(hand);
            }
            WeaponAim {
                id,
                previous: center,
                origin: center,
                center,
                ..default()
            }
        });
    }

    pub(super) fn primary_pull(&self) -> bool {
        self.pull == Some((0, Action::Attack))
    }

    // A quick slot can alias the equipped weapon. Resolve the physical
    // hand only after selecting G or T, so it keeps one pose and clock.
    fn shortcut(
        &self,
        keys: [Option<Id>; 3],
        owner: Option<Id>,
        input: &Controls,
    ) -> Option<(usize, Action)> {
        if input.attacking()
            || owner.is_some() && owner == self.primary().id
            || self.primary().cycle.series.is_some()
        {
            return None;
        }
        for (id, action) in [(keys[1], Action::Throw), (keys[2], Action::Magic)] {
            if let Some(id) = id
                && input.active(action)
                && owner.is_none_or(|source| source == id)
                && let Some(hand) = self.hands.iter().position(|h| h.id == Some(id))
            {
                return Some((hand, action));
            }
        }
        None
    }

    pub(super) fn translate(&mut self, delta: Vec2, sats: &mut sats::Sats) {
        let burst = self
            .primary()
            .cycle
            .series
            .and_then(|s| Some((s.order?, s.left.get())));
        sats.cross_room(delta, burst);
        for hand in &mut self.hands {
            hand.center += delta;
            hand.origin += delta;
            hand.previous += delta;
        }
    }

    pub(super) fn stop_firing(&mut self) {
        // Weapon.setNull clears t_attack (and therefore pending dkol
        // shots), not t_auto, t_prep or WMagic.t_rel.
        self.pull = None;
        for hand in &mut self.hands {
            hand.cycle.series = None;
        }
    }

    pub(super) fn move_to(&mut self, center: Vec2) {
        self.stop_firing();
        for hand in &mut self.hands {
            hand.center = center;
            hand.origin = center;
            hand.previous = center;
        }
    }
}

impl RangedSpec {
    fn turn_rate(&self, active: bool) -> f32 {
        if active && self.turn_active > 0. {
            self.turn_active
        } else {
            self.turn
        }
        .to_radians()
    }
}

// Weapon.actions turns through the shorter arc. A zero rate means an
// unrestricted mount, not a fixed barrel.
fn turn_to(bearing: &mut f32, delta: Vec2, step: f32) -> bool {
    // A target directly on the pivot has no bearing.
    if delta == Vec2::ZERO {
        return true;
    }
    let change = Vec2::from_angle(*bearing).angle_to(delta);
    if step <= 0. || change.abs() <= step {
        *bearing = delta.to_angle();
        true
    } else {
        *bearing += change.signum() * step;
        false
    }
}

impl WeaponAim {
    pub(crate) fn mounted(origin: Vec2, angle: f32, left: bool) -> Self {
        Self {
            origin,
            angle,
            side: if left { -1. } else { 1. },
            ..default()
        }
    }

    #[cfg(feature = "client")]
    pub(crate) fn gun_action(&self) -> (f32, bool) {
        let firing = self.cycle.flash.as_ref().is_some_and(|fx| fx.age < 2.);
        (self.cycle.charge, firing)
    }

    #[cfg(feature = "client")]
    pub(crate) fn flash_frame(&self, spec: &RangedSpec) -> Option<usize> {
        if !spec.cast.is_empty() && spec.warmup != 0 {
            // WMagic.animate seeks the same timeline in reverse on release.
            (self.cycle.charge as usize).checked_sub(2)
        } else {
            self.cycle
                .flash
                .as_ref()
                .filter(|fx| fx.age < fx.length)
                .map(|fx| fx.age as usize)
        }
    }

    fn track(&mut self, player: &Player, room: &Room, cursor: Vec2, retract: bool, dt: f32) {
        let target = anchor(player, room, cursor, retract, false);
        self.center = self.center.lerp(target, 1. - 0.8_f32.powf(dt));
        self.previous = self.origin;
        self.recoil = (self.recoil - dt).max(0.);
        self.climb = if self.climb > 5. {
            self.climb * 0.9_f32.powf(dt)
        } else {
            (self.climb - 0.5 * dt).max(0.)
        };
        self.release = (self.release - dt).max(0.);
    }

    // Recoil is a separate displacement and must not change the turn rate.
    fn point(&mut self, cursor: Vec2, step: f32) -> bool {
        let delta = cursor - self.center;
        self.side = if delta.x < 0. { -1. } else { 1. };
        let ready = turn_to(&mut self.bearing, delta, step);
        self.angle = self.bearing + self.side * self.climb.to_radians();
        self.origin = self.center - Vec2::X * (2. * self.recoil * self.side / TILE);
        ready
    }

    fn impulse(&mut self, recoil: f32, multiplier: f32) {
        self.recoil = (recoil * multiplier).round();
        if recoil > 3. {
            self.recoil = self.recoil.max(3.);
        }
        let rise = (recoil * 0.5).trunc() * multiplier;
        self.climb += rise;
        self.angle += self.side * rise.to_radians();
        self.origin = self.center - Vec2::X * (2. * self.recoil * self.side / TILE);
    }
}

// Unit.udarBullet and Bullet.accuracy use the same range and dexterity
// for both sides. S.A.T.S. rounds an estimate separately for its labels.
pub(crate) fn bullet_hits(precision: f32, anti_precision: f32, distance: f32, dexter: f32) -> bool {
    if precision <= 0. || dexter <= 0. {
        return true;
    }
    let accuracy = if distance < anti_precision {
        distance / anti_precision * 0.75 + 0.25
    } else {
        precision / distance
    };
    fastrand::f32() < accuracy / (dexter + 0.05)
}

impl Flight {
    fn new(
        symbol: &str,
        aim: &WeaponAim,
        marker: Vec2,
        spec: &RangedSpec,
        bonus: &WeaponStats,
        volley: Volley,
    ) -> Self {
        let pos = aim.origin + Vec2::from_angle(aim.angle).rotate(marker * vec2(1., aim.side));
        let deviation = spec.deviation;
        let Volley {
            wear,
            drift,
            index,
            radius,
        } = volley;
        let dispersion = (deviation * (1. + wear * 2.) / bonus.confidence / (bonus.skill + 0.01)
            + bonus.mazil)
            * bonus.deviation;
        let offset =
            drift * dispersion.to_radians() + fan(index, spec.count) * deviation.to_radians();
        let angle = aim.angle + aim.side * (aim.climb / 50. - aim.climb.to_radians());
        let mut effects = bonus.effects;
        effects.decal = spec.decal;
        effects.penetration += spec.penetration;
        effects.inflict(spec.status, spec.chance, spec.power);
        let dir = Vec2::from_angle(angle + offset);
        let knock = spec.knock * bonus.knock;
        Self {
            path: Trajectory::launch(
                crate::pulse::Gunner::Player(effects.owner),
                symbol,
                spec,
                pos,
                dir,
                bonus.speed,
                index,
            ),
            blast: (spec.splash > 0.).then(|| burst::Burst {
                area: crate::pip_data::TossArea::Blast,
                repeat: false,
                visual: if spec.custom_blast {
                    burst::BlastFx::Impact
                } else {
                    burst::BlastFx::Standard
                },
                attached: None,
                center: pos,
                radius: spec.radius * radius / TILE,
                damage: bonus.damage(spec.splash) * (1. - wear * 0.3),
                knock,
                force: spec.destroy,
                kind: spec.kind,
                effects,
            }),
            damage: if spec.damage > 0. {
                bonus.damage(spec.damage) * (1. - wear * 0.3)
            } else {
                0.
            },
            pierce: spec.pierce,
            force: spec.destroy,
            knock,
            kind: spec.kind,
            confidence: bonus.confidence,
            precision: spec.precision * bonus.precision,
            anti_precision: spec.anti_precision,
            effects,
            designated: None,
            crossed: Vec::new(),
            noise: spec.noise,
            transit: None,
        }
    }

    fn apply_round(&mut self, spec: &RangedSpec, round: Option<&Entry>, bypass: f32) {
        self.effects.apply_round(round, bypass);
        if let Some(round) = round {
            // The 40 mm launchers have no direct damage. Apply the listed
            // multiplier once, to the only damage channel they have.
            if spec.damage == 0.
                && let Some(blast) = &mut self.blast
            {
                blast.damage *= round.ammo_damage;
            } else {
                self.damage *= round.ammo_damage;
            }
            self.knock *= round.ammo_knock;
            self.precision *= round.ammo_prec.unwrap_or(1.);
            self.pierce = (self.pierce + round.ammo_through.unwrap_or_default()).clamp(0., 1.);
            if let Some(kind) = round.ammo_kind {
                self.kind = kind;
                if kind == 8 {
                    self.force = 0.;
                    self.knock = 0.;
                }
            }
        }
        if let Some(blast) = &mut self.blast {
            blast.kind = self.kind;
            blast.knock = self.knock;
            blast.force = self.force;
            blast.effects.incendiary = self.effects.incendiary;
            blast.effects.penetration = self.effects.penetration;
        }
    }

    // UnitPlayer.actions skips stance modifiers in both cover and queued actions.
    fn apply_stance(&mut self, actor: &Player, side: f32, stats: &Vitals) {
        if actor.in_cover() {
            return;
        }
        let speed = actor.velocity.abs();
        if speed.max_element() > 10. * SPEED_UNIT {
            self.precision *= 1. - stats.bonuses.value("runPenalty", 0.5);
        }
        if actor.support.is_none() {
            self.precision *= 1. - stats.bonuses.value("jumpPenalty", 0.3);
        } else if speed.x < SPEED_UNIT {
            self.precision *= 1. + stats.bonuses.value("stayBonus", 0.3);
        }
        if side != f32::from(actor.facing) {
            self.precision *= 1. - stats.bonuses.value("backPenalty", 0.4);
        }
    }

    // Unit.udarBullet and Bullet.accuracy roll proficiency and evasion
    // independently. Sats.getPrec's 95% cap belongs only to the preview.
    fn hits(&self, distance: f32, dexter: f32) -> bool {
        if self.confidence < 1. && fastrand::f32() <= 1. - self.confidence {
            return false;
        }
        bullet_hits(self.precision, self.anti_precision, distance, dexter)
    }
}

pub(super) fn primary_open(actor: &Player, bag: &Inventory) -> bool {
    !bag.is_switching() && actor.strike.is_none()
}

/// Resolve the trigger once. UnitPlayer.control checks the quick hands
/// before defense and the main weapon after it, including manual melee.
pub(super) fn route(
    mut players: Query<(
        &Player,
        &Inventory,
        &Vitals,
        &mut Aim,
        &swing::Swing,
        &mut Controls,
        &mut sats::Sats,
    )>,
    (catalog, data): (Res<Catalog>, Res<crate::pip_data::PipData>),
    room: Res<Room>,
) {
    for (actor, bag, vitals, mut aim, swing, mut input, mut sats) in &mut players {
        let torso = actor.center(&room);
        if !vitals.active() || bag.rat_form() {
            aim.equip([None; 3], torso);
            aim.pull = None;
            continue;
        }
        let held = bag.held();
        let keys = {
            let primary = held.filter(|&id| {
                let name = catalog.get(id).name.as_ref();
                data.ranged.contains_key(name) || data.toss.contains_key(name)
            });
            // Both quick hands can hold a throw or a spell. Only WMagic rejects
            // a hidden entry, so leave that check to the weapon below.
            let quick = |slot| {
                bag.slot(slot)
                    .filter(|&id| Inventory::accepts_slot(&catalog, &data, id, slot))
            };
            [primary, quick(29), quick(30)]
        };
        aim.equip(keys, torso);

        // UnitPlayer.atkWeapon lets a recovering hand keep its own input.
        // WClub owns the hand until its stroke ends or the weapon detaches.
        let owner = swing
            .attacking()
            .filter(|&id| held == Some(id))
            .or_else(|| bag.firing_weapon());
        // A reload locks G/T but leaves the primary available for preparation.
        // A kick or a switch does the opposite. Empty shortcuts cancel nothing.
        aim.pull = if !bag.reloading()
            && let Some(quick) = aim.shortcut(keys, owner, &input)
        {
            sats.clear();
            input.consume(&[Action::Defend]);
            Some(quick)
        } else if primary_open(actor, bag) && held.is_some() && (owner.is_none() || owner == held) {
            Some((0, Action::Attack))
        } else {
            None
        };
    }
}

pub(super) fn advance(
    mut players: Query<(
        (Entity, &PlayerId, &Player, &mut Inventory, &mut Vitals),
        &mut Aim,
        &mut sats::Sats,
        &mut Controls,
        &Pointer,
        &mut Focus,
    )>,
    mut flights: ResMut<Flights>,
    mut tick: AttackInput,
    (catalog, art): (Res<Catalog>, Res<PulseData>),
    room: Res<Room>,
    props: Contacts<'_, '_>,
    (mut commands, mut out): (Commands, Effects),
) {
    let data = &*tick.data;
    let world_dt = tick.time.delta_secs() * REFERENCE_HZ;
    for (
        (_, &owner, actor, mut bag, mut vitals),
        mut aim,
        mut sats,
        mut input,
        pointer,
        mut focus,
    ) in &mut players
    {
        let primary_dt = aim.hands[0]
            .id
            .map_or(world_dt, |id| sats.weapon_frames(id, world_dt));
        let torso = actor.center(&room);
        let can_start = aim.pull.is_some();
        let (selected, action) = aim.pull.unwrap_or((0, Action::Attack));
        let press = input.press_edge(action);
        let trigger =
            press.is_some() || input.held(action) || action == Action::Attack && input.automatic();
        let order = if action == Action::Attack
            && aim.hands[selected].id.is_some_and(|id| sats.for_weapon(id))
        {
            aim.hands[selected].cycle.order(&sats)
        } else {
            None
        };
        let queued = order.is_some();
        let cursor = pointer.weapon_cursor(
            &input,
            press,
            order.and(sats.aiming_at()),
            torso + Vec2::X * f32::from(actor.facing) * actor.size(&room).x,
        );
        let hands = &mut aim.hands;
        let mut active = None;
        for (index, hand) in hands.iter_mut().enumerate() {
            let Some(id) = hand.id else { continue };
            let dt = if index == 0 { primary_dt } else { world_dt };
            hand.track(actor, &room, cursor, bag.selected() != Some(id), dt);
            hand.cycle.tick(index == selected, dt);
            let def = catalog.get(id);
            if let Some((spec, symbol)) = data.ranged_emitter(def) {
                let casting = !spec.cast.is_empty();
                if casting {
                    hand.center = tick.origins.position(actor, &room);
                }
                let turn =
                    spec.turn_rate(hand.cycle.charge > 0. || bag.firing_weapon() == Some(id));
                let handling = if casting {
                    1.
                } else {
                    vitals.bonuses.value("drotMult", 1.)
                };
                let aligned = hand.point(cursor, turn * handling * dt);
                if index == selected {
                    active = art
                        .emit(symbol)
                        .map(|marker| (id, spec, symbol, marker, data.entry(def), aligned));
                }
            } else {
                hand.origin = hand.center;
                hand.side = f32::from(actor.facing);
            }
        }
        let aim = &mut hands[selected];
        let dt = if selected == 0 { primary_dt } else { world_dt };
        // A physical release rearms the trigger even when the next press is
        // collected in the same fixed step. The weapon still owns its cooldown.
        if !queued && (!trigger || press.is_some()) {
            aim.release = 0.;
        }
        if let Some((id, spec, symbol, marker, entry, aligned)) = active {
            let casting = !spec.cast.is_empty();
            // WMagic.attack(true) skips Weapon.ready. A charged ray keeps
            // firing along its current bearing as it turns toward a S.A.T.S. mark.
            let trying = if queued {
                sats.ready() && (casting || aligned)
            } else {
                trigger
            };
            let variant = catalog.get(id).variant;
            let mag = entry.magazine(variant);
            // Weapon.actions emits the other dkol rounds itself. Releasing the
            // trigger or queuing a reload does not cancel a committed series.
            let empty = (trying || aim.cycle.series.is_some()) && mag.needs_reload(bag.loaded(id));
            let jammed = bag.jammed(id);
            if empty || jammed || bag.held() != Some(id) {
                aim.cycle.series = None;
            }
            let follow_up = aim.cycle.series.is_some();
            let quick_spell = casting && action != Action::Attack;
            // A continuous semi-automatic pull cannot prepare another shot.
            let latched = !queued
                && !spec.repeat
                && !bag.alicorn()
                && trying
                && aim.release > 0.
                && !follow_up;
            if latched {
                aim.release = 3.;
            }
            let holding = follow_up
                || trying
                    && can_start
                    && aim.cycle.accepts_pull(&mut input, action, latched, casting);
            let disabled = casting && spell::Cost::disabled(&vitals);
            let hidden = casting && bag.hidden(id);
            let restriction = if disabled {
                Some("info/noSpells")
            } else if hidden {
                Some("info/disSpell")
            } else {
                entry.weapon_restriction(&vitals.progress, None)
            };
            let condition = bag.durability(id).unwrap_or(1.);
            let preparing = trying
                && holding
                && restriction.is_none()
                && !empty
                && !jammed
                && (casting || condition > 0.);
            let charge = aim.cycle.pull_charge(spec.warmup);
            if !spec.prepare.is_empty() {
                let origin = aim.origin;
                if let Some(cue) = aim.cycle.preparation(
                    owner,
                    &spec.prepare,
                    origin,
                    preparing.then_some(charge),
                    dt,
                ) {
                    out.preparation.write(cue);
                }
            }
            let ready = aim.cycle.prepare(preparing, spec.warmup, dt);
            // Weapon.attack checks the holder before t_reload. An empty
            // attempt releases the trigger, but a partial magazine can spool
            // up while waiting. Never retarget a pending ammunition swap.
            if holding && empty && bag.reloading() {
                input.consume(&[action]);
            } else if holding && (ready || !preparing) {
                let wear = (1. - 2. * condition).max(0.);
                if let Some(reason) = restriction {
                    if (disabled || hidden) && press.is_some() {
                        sound_at(&mut tick.spatial, aim.origin, "nomagic", 1.);
                    }
                    if !quick_spell {
                        input.consume(&[action]);
                    }
                    if !quick_spell || press.is_some() {
                        let notice = focus.notify(reason);
                        if disabled {
                            notice.at = Some(aim.origin);
                        }
                    }
                    aim.cycle.series = None;
                    sats.clear();
                } else {
                    let (series, recovery) = aim.cycle.next(spec.burst, order);
                    let cost = spell::Cost::new(&vitals, spec.magic, spec.mana);
                    let attempt = if casting {
                        if bag.attack_cooldown() > 0. {
                            Err(AttackError::Busy)
                        } else if let Some(reason) =
                            cost.blocked(&vitals, spell::Cost::WEAPON_LIMIT)
                        {
                            // WMagic.attack spends three frames of recovery per
                            // frame of accumulated charge after an exhausted cast.
                            aim.cycle.recovery = charge * 3.;
                            focus.notify(reason).at = Some(aim.origin);
                            sound_at(&mut tick.spatial, aim.origin, "nomagic", 1.);
                            Err(AttackError::Disabled)
                        } else {
                            bag.reserve_cast(id, spec.rapid * recovery)
                        }
                    } else {
                        bag.try_attack(
                            &catalog,
                            data,
                            id,
                            if follow_up {
                                FirePhase::FollowUp(spec.rapid * recovery)
                            } else {
                                FirePhase::Pull(spec.rapid * recovery)
                            },
                            room.practice(),
                            &vitals.bonuses,
                        )
                    };
                    match attempt {
                        Ok(()) => {
                            let empty =
                                (series.is_some() || queued) && mag.needs_reload(bag.loaded(id));
                            aim.cycle.series = match series {
                                Some(rest) if empty => {
                                    bag.finish_empty_burst(rest.left, spec.rapid);
                                    None
                                }
                                _ => series,
                            };
                            let mut bonus = WeaponStats::new(&vitals, entry, None);
                            bonus.effects.owner = owner;
                            bonus.effects.critical.apply_player_weapon(
                                spec.kind,
                                spec.crit,
                                spec.crit_damage,
                            );
                            if casting {
                                cost.pay(&mut vitals, room.practice());
                            }
                            // One action pays the cost once. Each member of its
                            // volley rolls and travels independently.
                            let round = bag.ammo_id(id).map(|ammo| data.entry(catalog.get(ammo)));
                            let profile = art.variant(symbol, variant);
                            let profile = art.shot_profile(profile, bag.alicorn());
                            let drift = fastrand::f32() - 0.5;
                            let radius = vitals.bonuses.value("explRadMult", 1.);
                            let bypass = WeaponStats::bypass_chance(&vitals, spec.crit);
                            for index in 0..spec.count {
                                let volley = Volley {
                                    wear,
                                    drift,
                                    index,
                                    radius,
                                };
                                let mut flight =
                                    Flight::new(profile, aim, marker, spec, &bonus, volley);
                                flight.apply_round(spec, round, bypass);
                                if queued {
                                    flight.designated = sats.aimed_entity();
                                } else {
                                    // A deliberate hull shot bypasses the stray-fire gate.
                                    // It still has to cross the moving damage rectangle.
                                    flight.designated = focus.selected.filter(|&id| {
                                        props.get(id).is_ok_and(|target| {
                                            room.objects[target.prop.0].id == "thunderhead"
                                        })
                                    });
                                    flight.apply_stance(actor, aim.side, &vitals);
                                }
                                flights.launch(flight);
                            }
                            if let Some(order) = order {
                                sats.used(
                                    order,
                                    !empty
                                        && (series.is_some() || !bag.reloading())
                                        && bag.durability(id) != Some(0.),
                                );
                            }
                            let visual = &art.visuals[symbol];
                            if !casting && visual.shell {
                                // Cases leave the receiver on every shot, even
                                // while the previous muzzle flash is still playing.
                                out.fx.write(PulseFx::shell(aim.origin, aim.side));
                            }
                            #[cfg(any(feature = "client", test))]
                            if !casting || spec.warmup == 0 {
                                // The weapon body runs t_shoot even if there is no muzzle light.
                                aim.cycle
                                    .flash(visual.flash.map_or(0, |clip| clip.count), dt);
                            }
                            out.signals.write(Disturbance {
                                owner,
                                noise: spec.noise,
                                shine: spec.shine,
                            });
                            if spec.sound != spec.prepare {
                                sound_at(&mut tick.spatial, aim.origin, &spec.sound, 1.);
                            }
                            aim.impulse(spec.recoil, vitals.bonuses.value("recoilMult", 1.));
                            aim.release = 3.;
                        }
                        Err(AttackError::Busy) => {}
                        Err(error @ (AttackError::Misfire | AttackError::Jammed)) => {
                            // Weapon.shoot kicks the receiver without raising
                            // the barrel. A fresh jam leaves the trigger live
                            // for weaponAttack to start clearing it.
                            aim.cycle.series = if error == AttackError::Jammed {
                                None
                            } else {
                                series
                            };
                            if !jammed {
                                aim.recoil = 2.;
                            }
                        }
                        Err(error) => {
                            aim.cycle.series = None;
                            if !casting || error != AttackError::Disabled {
                                input.consume(&[action]);
                            }
                            if error != AttackError::Reloading {
                                sats.clear();
                            }
                        }
                    }
                }
            }
        } else if let Some(id) = aim.id
            && let def = catalog.get(id)
            && let Some(spec) = data.toss.get(def.name.as_ref())
            && let Some(stack) = catalog.find(GoodKind::Item, &def.name, 0)
        {
            let shortcut = action != Action::Attack;
            let fire = can_start && if queued { sats.ready() } else { trigger };
            // UnitPlayer consumes a quick throw on the attempt, even while
            // WThrow is still recovering. It must not fire on a later tick.
            if fire && shortcut {
                input.consume(&[action]);
            }
            if fire && !queued && !bag.alicorn() && aim.release > 0. {
                aim.release = 3.;
                input.consume(&[action]);
            } else if fire {
                let mut modifiers = WeaponStats::new(&vitals, data.entry(def), Some(spec));
                modifiers.effects.owner = owner;
                if modifiers.confidence <= 0. {
                    focus.notify("info/weaponSkillLevel");
                    input.consume(&[action]);
                    sats.clear();
                } else {
                    match bag.try_toss(id, stack, spec.rapid, room.practice()) {
                        Ok(()) => {
                            let start = if spec.motion.placed()
                                && !toss::can_place(&room, aim.origin, spec)
                            {
                                torso
                            } else {
                                aim.origin
                            };
                            let item = toss::Toss::new(
                                id,
                                spec,
                                &vitals,
                                &modifiers,
                                start,
                                cursor,
                                press.map_or_else(
                                    || input.held(Action::Run),
                                    |e| e.held(Action::Run),
                                ),
                            );
                            let mut projectile = commands.spawn((Terrain, item));
                            if spec.motion.placed() {
                                projectile.insert(Health(data.entry(def).max_hp as f32));
                            }
                            if let Some(order) = order {
                                sats.used(order, bag.quantity(stack) > 0);
                            }
                            sound_at(&mut tick.spatial, aim.origin, &spec.sound, 1.);
                            aim.release = 3.;
                        }
                        Err(AttackError::Busy) => {}
                        Err(_) => {
                            input.consume(&[action]);
                            sats.clear();
                        }
                    }
                }
            }
        }
    }
    if flights.ordinary.is_empty() {
        return;
    }
    out.avoidance
        .sample_team(&room, Some(&catalog), players.iter().map(|(p, ..)| p));
    flights
        .ordinary
        .retain_mut(|shot| shot.travel(world_dt, &room, &props, &mut out));
}

#[cfg(test)]
#[path = "../../tests/unit/play/ranged.rs"]
mod tests;
