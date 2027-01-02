//! Bullet.run uses one ordered path for guns, turrets and creature attacks.
//! Select a contact before spending a shield, rolling a block or dealing damage.
use super::*;
use crate::{
    play::{TeleGuard, devices, hazards, health::ResolvedHit, summon::Defenses, toss},
    pulse::{PulseFx, dissipates_in_water},
    room::ImpactSwitch,
};
use avian2d::prelude::Rotation;

pub(super) type VictimBody<'a> = (
    &'a PlayerId,
    &'a mut Player,
    &'a mut Vitals,
    &'a mut Inventory,
    &'a mut crate::play::Focus,
);

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Victims<'w, 's>(pub Query<'w, 's, VictimBody<'static>>);

impl Victims<'_, '_> {
    pub fn living(&self) -> impl Iterator<Item = (PlayerId, &Player, &crate::play::Focus)> {
        self.0.iter().filter_map(|(&id, actor, stats, _, focus)| {
            stats.active().then_some((id, actor, focus))
        })
    }

    // Every local actor carries the same campaign difficulty, even in
    // an occupied room with no host.
    pub fn campaign(&self) -> &Vitals {
        self.0.iter().next().expect("occupied room").2
    }

    pub fn get(&mut self, id: PlayerId) -> VictimBody<'_> {
        let (id, actor, stats, bag, focus) =
            self.0.iter_mut().find(|(key, ..)| **key == id).unwrap();
        (
            id,
            actor.into_inner(),
            stats.into_inner(),
            bag.into_inner(),
            focus.into_inner(),
        )
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Passed {
    Player(PlayerId),
    Held(Entity),
    Prop(usize, u32),
    Body(toss::Body),
}

impl Passed {
    // Room slots can name unrelated objects on the far side. A charge
    // falling through the same opening still belongs to the same throw.
    pub(crate) fn survives_crossing(&self) -> bool {
        matches!(self, Self::Body(toss::Body::Charge(_)) | Self::Player(_))
    }
}

#[derive(Default, Clone)]
pub(super) struct Travel {
    // Only the intended target may override neutrality. Keep the lock when
    // its room changes simulation mode, but drop it on a physical crossing.
    pub rival: Option<Offender>,
    // Live creature volleys have a guidance entity. Resolve it on their
    // first sweep, before the room can retire its entities.
    pending: Option<Entity>,
    // Bullet.udar records a dodge too. Retry the unused part of that
    // segment without letting the same target roll again next tick.
    // A revisit keeps the slot and generation. A replacement in a nest only keeps its slot.
    pub passed: Vec<Passed>,
    splashed: bool,
    leaving_wall: bool,
}

impl Travel {
    pub(super) fn launched(from_wall: bool, rival: Option<Offender>) -> Self {
        Self {
            rival,
            leaving_wall: from_wall,
            ..default()
        }
    }

    pub(super) fn with_live_target(mut self, target: Option<Entity>) -> Self {
        self.pending = target;
        self
    }

    // Retiring an ECS world keeps the room's slots, but a new world can
    // reuse any Entity value for an unrelated pet, guard or target.
    #[cfg(feature = "coop")]
    pub(super) fn retire(&mut self, world: &World) {
        if let Some(target) = self.pending.take() {
            self.rival = world
                .get::<Prop>(target)
                .map(|p| world.resource::<Room>().objects[p.0].offender(p.0));
        }
        if matches!(self.rival, Some(Offender::Companion(_))) {
            self.rival = None;
        }
        self.passed
            .retain(|p| matches!(p, Passed::Prop(..)) || p.survives_crossing());
    }
}

pub(super) struct Shot {
    pub from: Vec2,
    pub to: Vec2,
    pub faction: i32,
    pub group: Option<Group>,
    pub precision: f32,
    pub anti_precision: f32,
    pub pierce: f32,
    pub distance: f32,
    pub kind: u8,
    pub damage: f32,
    pub knock: f32,
    pub effects: crate::play::HitEffects,
}

#[derive(Clone, Copy)]
pub(crate) struct ResidentRound {
    // Only a piercing contact needs the armor result before delivery.
    pub wound: Option<crate::play::Wound>,
    pub damage: f32,
    pub kind: u8,
    pub effects: crate::play::HitEffects,
    pub direction: Vec2,
    pub knock: f32,
}

#[derive(Clone, Copy)]
pub(crate) struct Penetration<'a> {
    pub power: f32,
    pub pierce: f32,
    pub stats: &'a Vitals,
    pub data: &'a PipData,
    pub catalog: &'a Catalog,
    pub actors: &'a CreatureData,
}

// Finish the preceding world's unspent segment before integrating this
// world's fixed step. A normal projectile only has the fresh step.
pub(super) fn segments<T>(tail: Option<T>) -> impl Iterator<Item = Option<T>> {
    tail.into_iter().map(Some).chain([None])
}

pub(super) enum Approach {
    Flying,
    Entered(f32),
    Stopped,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Contact {
    Clear,
    Outside,
    Steam,
    Wall(u8),
    Switch(usize),
    Body(Entity, u8),
    Player(PlayerId),
    Surface(u8),
}

#[derive(Clone, Copy)]
pub(super) struct Hit {
    pub at: Vec2,
    pub contact: Contact,
    pub fraction: f32,
}

// Overlapping actors must resolve the same way after a change of archetype.
// The ID is a player slot or a room object index, independent of query order.
fn contact_order<K: Ord, T>(a: &(f32, K, T), b: &(f32, K, T)) -> std::cmp::Ordering {
    a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))
}

impl Hit {
    /// The hit owns the solid cell for decals and damage. Start the wave on
    /// the incoming face, just outside the half-open bounds of that cell.
    pub(super) fn blast_origin(self, shot: &Shot, room: &Room) -> Vec2 {
        if !matches!(self.contact, Contact::Wall(_)) || self.fraction == 0. {
            return self.at;
        }
        let lo = self.at.floor();
        let cut = room.tile(lo.x as i32, lo.y as i32).cut;
        let hi = lo + vec2(1., 1. - f32::from(cut) * 0.25);
        let distance = (shot.from.clamp(lo, hi) - shot.from).abs();
        let delta = (shot.to - shot.from).abs();
        // The last slab entered is the contact face. Cross multiplication
        // keeps axis-aligned shots free of divisions by zero.
        let axis = usize::from(distance.x == 0. || distance.y * delta.x > distance.x * delta.y);
        let mut origin = self.at;
        origin[axis] = if shot.to[axis] > shot.from[axis] {
            lo[axis].next_down()
        } else {
            hi[axis]
        };
        origin
    }

    fn reaches(&self, t: f32) -> bool {
        t < self.fraction || t == self.fraction && self.contact == Contact::Clear
    }

    fn consider(&mut self, shot: &Shot, t: f32, contact: Contact) {
        if self.reaches(t) {
            *self = Self {
                at: shot.from.lerp(shot.to, t),
                contact,
                fraction: t,
            };
        }
    }
}

type Resident<'a, B = &'a Brain, M = &'a Turret> = (
    Entity,
    &'a Position,
    &'a Prop,
    &'a Health,
    Option<B>,
    Option<&'a LowProfile>,
    Option<M>,
    Option<&'a Remains>,
    Option<&'a Rotation>,
);

type Residents<'w, 's> = Query<
    'w,
    's,
    Resident<'static, &'static mut Brain, &'static mut Turret>,
    (
        Without<Intangible>,
        Or<(
            With<Brain>,
            With<Turret>,
            With<hazards::Clock>,
            With<devices::Clock>,
        )>,
    ),
>;

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Obstacles<'w, 's> {
    defenses: Defenses<'w, 's>,
    rules: Rules<'w>,
    guard: TeleGuard<'w, 's>,
    units: Residents<'w, 's>,
    bodies: toss::Bodies<'w, 's>,
    switches: Query<'w, 's, (&'static Prop, &'static Position, &'static ImpactSwitch)>,
}

#[derive(bevy::ecs::system::SystemParam)]
struct Rules<'w> {
    data: Res<'w, PipData>,
    catalog: Res<'w, Catalog>,
    actors: Res<'w, CreatureData>,
}

impl Shot {
    // UnitDamager has a trap faction, not a resident that can acquire a
    // personal rival. Its bullets still collide with other factions.
    fn can_hit_living(
        &self,
        index: usize,
        obj: &crate::room::Object,
        rival: Option<Offender>,
        actors: &CreatureData,
    ) -> bool {
        if obj.severed() {
            return true;
        }
        if let Some(device) = &obj.device {
            return device.faction != self.faction;
        }
        if let Some(group) = self.group
            && !obj.mechanical_trap()
        {
            return Group::assigned(obj).is_some_and(|target| {
                group.can_attack(target, rival == Some(obj.offender(index)))
            });
        }
        obj.fuse_profile(actors)
            .is_some_and(|(side, ..)| side != self.faction)
    }

    // The exit belongs to the sweep, not to the current player location.
    // Rebase only the unspent segment. Local actor references stop here.
    pub(super) fn cross(
        &mut self,
        key: &mut crate::room::RoomKey,
        journey: &mut crate::play::Journey,
        active: Option<&Room>,
        state: &mut Travel,
        hit: Hit,
    ) -> bool {
        let room = if let Some(active) = active.filter(|_| *key == journey.scene.at) {
            active
        } else {
            let Some(room) = journey.land.region.rooms.get(key) else {
                return false;
            };
            room
        };
        let limit = vec2(room.columns as f32, room.rows as f32);
        let edge = hit.at.clamp(Vec2::ZERO, limit);
        let delta = self.to - self.from;
        let axis = |i: usize| {
            if hit.at[i] >= limit[i] && delta[i] > 0. {
                1
            } else if hit.at[i] <= 0. && delta[i] < 0. {
                -1
            } else {
                0
            }
        };
        let dir = ivec2(axis(0), axis(1));
        let Some((to, entry)) = journey.projectile_passage(active, *key, edge, dir) else {
            return false;
        };
        self.distance += delta.length() * hit.fraction;
        self.from = entry;
        self.to = entry + delta * (1. - hit.fraction);
        self.effects.resident_attacker = None;
        state.passed.retain(Passed::survives_crossing);
        *state = Travel {
            passed: std::mem::take(&mut state.passed),
            ..default()
        };
        *key = to;
        journey.land.accept_round(to);
        true
    }

    /// Trace each background segment with the same tile traversal as a visible shot.
    /// Defer damage until the room's fixed step, never target the active player's
    /// coordinates or emit the hidden segment's graphics there.
    pub(super) fn approach(
        &mut self,
        key: &mut crate::room::RoomKey,
        journey: &mut crate::play::Journey,
        active: Option<&Room>,
        state: &mut Travel,
        destroy: f32,
        (obstacles, vitals): (&Obstacles, &Vitals),
    ) -> Approach {
        let rules = &obstacles.rules;
        let mut remaining = 1.;
        loop {
            // Only the owning world can see its players and their defenses.
            if active.is_some() && journey.occupied(*key) {
                return Approach::Entered(1. - remaining);
            }
            let Some(room) = journey.land.region.rooms.get(key) else {
                return Approach::Stopped;
            };
            let mut hit = Hit {
                at: self.to,
                contact: Contact::Clear,
                fraction: 1.,
            };
            let device = journey
                .land
                .resident_devices(*key, self.faction, self.kind)
                .filter(|(target, _)| !state.passed.contains(&target.passed()))
                .filter_map(|(target, rect)| {
                    Some((target, self.entry(rect.center(), rect.half_size())?))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1));
            self.terrain(room, &mut hit, &mut None, state);
            let origin = hit.blast_origin(self, room);
            let device = device.filter(|&(_, t)| hit.reaches(t));
            loop {
                let room = &journey.land.region.rooms[key];
                let next = journey
                    .land
                    .resident_targets(*key, &rules.actors, |i, obj| {
                        self.can_hit_living(i, obj, state.rival, &rules.actors)
                    })
                    .filter(|(i, ..)| {
                        !state
                            .passed
                            .contains(&Passed::Prop(*i, room.objects[*i].generation()))
                    })
                    .filter_map(|(i, rect, brain, gun)| {
                        let obj = &room.objects[i];
                        let t = self.resident_entry(obj, rect, || Rotation::radians(obj.angle))?;
                        (hit.reaches(t)
                            && device.is_none_or(|(d, limit)| (t, i) < (limit, d.order())))
                        .then_some((i, t, brain, gun))
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
                let Some((i, t, brain, gun)) = next else {
                    break;
                };
                let point = self.from.lerp(self.to, t);
                let obj = &room.objects[i];
                let target = Passed::Prop(i, obj.generation());
                if self.damage > 0. && obj.hp > 0. && !rules.connects(self, obj, brain, gun, point)
                {
                    state.passed.push(target);
                    continue;
                }
                if self.damage > 0. {
                    let left = journey.land.resident_impact(
                        *key,
                        i,
                        self.resident_round(),
                        rules.penetration(self, vitals),
                    );
                    if left > 0. {
                        self.damage = left;
                        state.passed.push(target);
                        continue;
                    }
                }
                self.to = point;
                return Approach::Stopped;
            }
            if let Some((target, t)) = device {
                let left = journey.land.hit_resident_device(
                    *key,
                    target,
                    self.resident_round(),
                    &rules.data,
                    rules.penetration(self, vitals),
                );
                if left > 0. {
                    self.damage = left;
                    state.passed.push(target.passed());
                    continue;
                }
                self.to = self.from.lerp(self.to, t);
                return Approach::Stopped;
            }
            match hit.contact {
                Contact::Clear => return Approach::Flying,
                Contact::Outside if self.cross(key, journey, active, state, hit) => {
                    remaining *= 1. - hit.fraction;
                }
                _ => {
                    if matches!(hit.contact, Contact::Wall(_)) && destroy > 0. {
                        journey.land.resident_wall(
                            *key,
                            crate::breakable::WallHit {
                                impulse: self.direction() * self.knock * SPEED,
                                decal: self.effects.decal,
                                cell: hit.at.floor().as_ivec2(),
                                point: Some(hit.at),
                                damage: destroy,
                                audible: false,
                            },
                        );
                    }
                    self.to = origin;
                    return Approach::Stopped;
                }
            }
        }
    }

    pub(super) fn contact(
        &self,
        commands: &mut Commands,
        at: Vec2,
        material: u8,
        wall_force: Option<f32>,
    ) {
        crate::play::projectile_contact(
            commands,
            at,
            material,
            self.kind,
            self.effects.decal,
            self.damage,
            wall_force,
        );
    }

    fn resident_round(&self) -> ResidentRound {
        let (damage, effects) = self.impact_damage();
        ResidentRound {
            wound: None,
            damage,
            kind: self.kind,
            effects,
            direction: self.direction(),
            knock: self.knock,
        }
    }

    fn impact_damage(&self) -> (f32, crate::play::HitEffects) {
        // Losing a local shooter across a doorway must not turn allied
        // gunfire into a player hit. Fixed guns have no resident group.
        if self.faction == 100 && (self.group.is_none() || !self.effects.credits_player()) {
            (self.damage, self.effects)
        } else {
            (damage_roll(self.damage), self.effects.rival())
        }
    }

    fn entry(&self, center: Vec2, half: Vec2) -> Option<f32> {
        entry_fraction(self.from - center, self.to - self.from, half)
    }

    fn resident_entry(
        &self,
        obj: &crate::room::Object,
        rect: Rect,
        rotation: impl FnOnce() -> Rotation,
    ) -> Option<f32> {
        if obj.severed() {
            obj.outline_entry(rect.center(), rotation(), self.from, self.to)
        } else {
            self.entry(rect.center(), rect.half_size())
        }
    }

    /// Visit each crossed tile once, including both endpoints. A long beam
    /// can enter and leave a water cell entirely within one fixed tick.
    fn terrain(
        &self,
        room: &Room,
        hit: &mut Hit,
        splash: &mut Option<(Vec2, bool)>,
        state: &mut Travel,
    ) {
        let mut wet = None;
        let mut leaving = state.leaving_wall;
        let mut path = crate::terrain::cells(self.from, self.to).peekable();
        while let Some(span) = path.next() {
            if span.enter > hit.fraction {
                break;
            }
            let cell = span.cell;
            let stop = |t, contact| Hit {
                at: span.point(self.from.lerp(self.to, t)),
                contact,
                fraction: t,
            };
            if cell.x < 0 || cell.x >= room.columns || cell.y < 0 || cell.y >= room.rows {
                *hit = stop(span.enter, Contact::Outside);
                break;
            }
            let tile = room.tile(cell.x, cell.y);
            if tile.water && dissipates_in_water(self.kind) {
                *hit = stop(span.enter, Contact::Steam);
                break;
            }
            if self.kind <= 2
                && wet.replace(tile.water).is_some_and(|old| old != tile.water)
                && splash.is_none()
            {
                *splash = Some((span.point(self.from.lerp(self.to, span.enter)), tile.water));
            }
            // Weapon.fromWall ignores only the material enclosing the
            // muzzle. Even a gap above a cut tile ends the exemption.
            if leaving {
                let inside = |t| {
                    room.ray_blocker(span.point(self.from.lerp(self.to, t)))
                        .is_some()
                };
                if inside(span.enter) {
                    if tile.cut > 0 && self.to.y > self.from.y {
                        leaving = inside(path.peek().map_or(1., |next| next.enter));
                    }
                    continue;
                }
                leaving = false;
            }
            if room.blocks_ray(tile)
                && let Some(t) = span.solid_entry(self.from, self.to, tile.cut)
                && t <= hit.fraction
            {
                *hit = stop(t, Contact::Wall(tile.mat));
                break;
            }
        }
        // A missed body can retry this same segment from its original start.
        if hit.contact == Contact::Clear {
            state.leaving_wall = leaving;
        }
    }

    pub fn direction(&self) -> Vec2 {
        (self.to - self.from).normalize_or_zero()
    }
}

// Pers.setParameters skips both the armor bonus and the no-armor bonus
// while transformed. Alicorn dexterity is already in Vitals.
fn equipment_bonus(stats: &Vitals, gear: &Protection) -> f32 {
    if stats.alicorn || stats.rat_form() {
        0.
    } else {
        gear.dodge()
    }
}

pub(super) fn dexterity(stats: &Vitals, gear: &Protection) -> f32 {
    stats.parameter("dexter") + equipment_bonus(stats, gear)
}

// Unit.udarBullet checks base dexterity before adding UnitPlayer.dexterPlus.
// Cover replaces the crouch bonus. Dash affects dodge, never gun accuracy.
pub(crate) fn projectile_dexterity(player: &Player, stats: &Vitals, gear: &Protection) -> f32 {
    shot_dexterity(player, dexterity(stats, gear))
}

fn shot_dexterity(player: &Player, base: f32) -> f32 {
    if base <= 0. {
        0.
    } else if player.in_cover() {
        base + 2.
    } else if player.crouched {
        base + 0.3
    } else {
        base
    }
}

fn contact_chance(player: &Player, dodge_plus: f32, undodge: f32) -> f32 {
    (dodge_plus + f32::from(player.evading()) - undodge).clamp(0., 1.)
}

pub(super) fn dodges_contact(
    player: &Player,
    stats: &Vitals,
    gear: &Protection,
    undodge: f32,
) -> bool {
    let bonus = stats
        .bonuses
        .value("dodgePlus", equipment_bonus(stats, gear));
    let chance = contact_chance(player, bonus, undodge);
    chance >= 1. || chance > 0. && fastrand::f32() < chance
}

// Unit.udarBullet rolls damage at impact, including magic barriers.
pub(crate) fn damage_roll(raw: f32) -> f32 {
    raw * (0.7 + 0.6 * fastrand::f32())
}

pub(super) fn push(protection: &Protection, player: &mut Player, dir: Vec2, knock: f32) {
    if knock > 0. {
        protection.knockback(player, dir * (knock * SPEED));
    }
}

// Each weapon rolls its hit and applies its own status effects. Keep the
// armor cost from this impact, even if it destroys the worn outfit.
pub(crate) fn hit_player(
    (&id, actor, stats, bag, focus): VictimBody,
    protection: &Protection,
    hit: DirectHit,
    (at, direction, knock): (Vec2, Vec2, f32),
    (time, _room, _commands): (f64, &Room, &mut Commands),
) -> (ResolvedHit, CombatNumber) {
    let result = protection.resolve_hit(actor, stats, hit, bag, focus);
    push(protection, actor, direction, knock);
    let number = CombatNumber {
        center: at,
        kind: hit.number(id),
        amount: result.wound.amount(),
        time,
    };
    #[cfg(feature = "client")]
    HitFx::projectile(
        _commands,
        HitFx::body(actor, stats, _room),
        at,
        direction,
        hit,
        number.amount,
    );
    (result, number)
}

impl ResolvedHit {
    pub(crate) fn projectile_material(&self) -> u8 {
        if self.wound.amount() > 0. { 10 } else { 1 }
    }

    pub(super) fn remaining_power(self, power: f32, pierce: f32, victim: &Vitals) -> f32 {
        crate::play::ranged::remaining(
            power,
            pierce,
            self.armor,
            self.wound.amount(),
            victim.max_health,
        )
    }
}

// The same crouching box is used for collision, trajectory guidance
// and damage. Invisible actors can still be hit, phased ones cannot.
fn bounds(
    room: &Room,
    (_, pos, prop, hp, brain, low, _, remains, _): Resident<'_>,
) -> Option<Rect> {
    let obj = &room.objects[prop.0];
    if !obj.combat_target() || brain.is_some_and(Brain::collapsing) {
        return None;
    }
    if !hp.alive() {
        let body = remains.filter(|r| r.intact())?;
        return Some(body.shot_bounds(pos.0));
    }
    let (center, size) = obj.impact_bounds((pos, low), Some(hp), None)?;
    Some(Rect::from_center_size(center, size))
}

impl Rules<'_> {
    fn penetration<'a>(&'a self, shot: &Shot, stats: &'a Vitals) -> Option<Penetration<'a>> {
        (shot.pierce > 0.).then_some(Penetration {
            power: shot.damage,
            pierce: shot.pierce,
            stats,
            data: &self.data,
            catalog: &self.catalog,
            actors: &self.actors,
        })
    }

    fn connects(
        &self,
        shot: &Shot,
        obj: &crate::room::Object,
        brain: Option<&Brain>,
        mount: Option<&Turret>,
        at: Vec2,
    ) -> bool {
        if shot.precision <= 0. {
            return true;
        }
        let mut dexterity = self.data.targets.get(&obj.id).map_or(1., |p| p.dexterity);
        if let Some(brain) = brain
            && let Some(species) = self.actors.entries.get(&obj.id)
        {
            dexterity = brain.target_dexterity(&species.stats, dexterity);
        } else if mount.is_some_and(|gun| gun.retracted(obj)) {
            dexterity = 10.;
        }
        let distance = shot.distance + shot.from.distance(at);
        crate::play::ranged::bullet_hits(shot.precision, shot.anti_precision, distance, dexterity)
    }
}

impl Obstacles<'_, '_> {
    pub(super) fn aim(&self, room: &Room, group: Group, target: Entity) -> Option<Vec2> {
        let unit = self.units.get(target).ok()?;
        if !unit.3.alive() {
            return None;
        }
        let obj = &room.objects[unit.2.0];
        group
            .can_attack(Group::of(obj)?, true)
            .then_some(bounds(room, unit)?.center())
    }

    fn bodies(&self, room: &Room, shot: &Shot, state: &Travel, hit: &mut Hit) {
        // At identical entry points use the stable room order, independent
        // of ECS archetypes or when an actor turned into a corpse.
        let units = self.units.iter().filter_map(|unit| {
            let (entity, _, prop, hp, ..) = unit;
            let rect = bounds(room, unit)?;
            let obj = &room.objects[prop.0];
            let t = shot.resident_entry(obj, rect, || unit.8.copied().unwrap_or_default())?;
            if !hit.reaches(t)
                || state
                    .passed
                    .contains(&Passed::Prop(prop.0, obj.generation()))
                || hp.alive() && !shot.can_hit_living(prop.0, obj, state.rival, &self.rules.actors)
            {
                return None;
            }
            let material = if obj.kind == Kind::Mine { 1 } else { obj.mat };
            Some((t, prop.0, Contact::Body(entity, material)))
        });
        let switches = self.switches.iter().filter_map(|(prop, position, switch)| {
            let obj = &room.objects[prop.0];
            if !switch.accepts(obj, shot.kind) {
                return None;
            }
            let t = shot.entry(position.0, Vec2::from(obj.size) * 0.5)?;
            Some((t, prop.0, Contact::Switch(prop.0)))
        });
        if let Some((t, _, contact)) = units.chain(switches).min_by(contact_order) {
            hit.consider(shot, t, contact);
        }
        for (entity, bounds, body) in toss::living(&self.bodies) {
            if body.faction() != shot.faction
                && !state.passed.contains(&Passed::Body(body))
                && let Some(t) = shot.entry(bounds.center(), bounds.half_size())
            {
                hit.consider(shot, t, Contact::Body(entity, body.material()));
            }
        }
    }

    pub fn trace(
        &mut self,
        room: &Room,
        shot: &mut Shot,
        state: &mut Travel,
        players: &mut Victims,
        commands: &mut Commands,
    ) -> Hit {
        loop {
            let hit = self.first_contact(room, shot, state, players, commands);
            let Contact::Body(entity, _) = hit.contact else {
                return hit;
            };
            if shot.damage <= 0. {
                return hit;
            }
            let unit = self.units.get_mut(entity).ok();
            if let Some((_, _, prop, hp, brain, _, mount, ..)) = &unit
                && hp.alive()
                && !self.rules.connects(
                    shot,
                    &room.objects[prop.0],
                    brain.as_deref(),
                    mount.as_deref(),
                    hit.at,
                )
            {
                state
                    .passed
                    .push(Passed::Prop(prop.0, room.objects[prop.0].generation()));
                continue;
            }
            let mut round = shot.resident_round();
            let Some(pen) = self.rules.penetration(shot, players.campaign()) else {
                round.deliver(commands, entity, hit.at);
                return hit;
            };
            let (passed, left) = if let Some((_, _, prop, hp, brain, _, mount, ..)) = unit {
                let left = pen.through(
                    room,
                    (prop.0, hp.0),
                    brain.map(Mut::into_inner),
                    mount.map(Mut::into_inner),
                    &mut round,
                );
                (
                    Passed::Prop(prop.0, room.objects[prop.0].generation()),
                    left,
                )
            } else {
                let (_, _, (charge, _)) = self.bodies.get(entity).unwrap();
                match charge {
                    Some(charge) => (
                        Passed::Body(toss::Body::Charge(charge.id)),
                        pen.through_charge(room, charge, &round),
                    ),
                    None => (Passed::Body(toss::Body::Phoenix(entity)), 0.),
                }
            };
            if round.wound.is_some() || matches!(passed, Passed::Body(_)) {
                round.deliver(commands, entity, hit.at);
            }
            if left > 0. {
                shot.damage = left;
                state.passed.push(passed);
                continue;
            }
            return hit;
        }
    }

    fn first_contact(
        &mut self,
        room: &Room,
        shot: &Shot,
        state: &mut Travel,
        players: &mut Victims,
        commands: &mut Commands,
    ) -> Hit {
        let mut hit = Hit {
            at: shot.to,
            contact: Contact::Clear,
            fraction: 1.,
        };
        let hostile = shot
            .group
            .map_or(shot.faction != 100, |group| group.rival(Group::Player));
        if hostile
            && let Some((t, _, contact)) = players
                .living()
                .filter_map(|(id, actor, _)| {
                    if state.passed.contains(&Passed::Player(id)) {
                        return None;
                    }
                    let (center, size) = actor.bounds(room);
                    let t = shot.entry(center, size * 0.5)?;
                    Some((t, id, Contact::Player(id)))
                })
                .min_by(contact_order)
        {
            hit.consider(shot, t, contact);
        }
        if let Some(id) = state.pending.take() {
            state.rival = self
                .units
                .get(id)
                .ok()
                .map(|(_, _, prop, ..)| room.objects[prop.0].offender(prop.0));
        }
        self.bodies(room, shot, state, &mut hit);
        let mut splash = None;
        shot.terrain(room, &mut hit, &mut splash, state);
        let shield = hostile
            .then(|| {
                players
                    .0
                    .iter()
                    .filter_map(|(&id, _, stats, ..)| {
                        let (t, entity) =
                            self.defenses
                                .contact(room, (id, stats), shot.from, shot.to)?;
                        hit.reaches(t).then_some((t, id, entity))
                    })
                    .min_by(contact_order)
            })
            .flatten();
        // A failed block never hides the next contact and is not rerolled
        // on the following fixed step while the pellet is still inside.
        let mut blocked = false;
        while let Some((t, owner, entity)) = players
            .living()
            .filter_map(|(id, _, focus)| {
                let held = focus
                    .carried
                    .filter(|&e| !state.passed.contains(&Passed::Held(e)))?;
                let (t, entity) = self.guard.contact(room, Some(held), shot.from, shot.to)?;
                Some((t, id, entity))
            })
            .min_by(contact_order)
            && hit.reaches(t)
            && shield.is_none_or(|(limit, ..)| t < limit)
        {
            state.passed.push(Passed::Held(entity));
            if let Some((mat, impulse)) =
                self.guard.block(room, entity, shot.direction(), shot.knock)
            {
                players.get(owner).2.guard_recoil(impulse);
                hit.consider(shot, t, Contact::Surface(mat));
                blocked = true;
                break;
            }
        }
        if !blocked && let Some((t, owner, entity)) = shield {
            hit.consider(shot, t, Contact::Surface(1));
            if !room.unit_immunity(&self.rules.data, shot.kind) {
                self.defenses.absorb(
                    room,
                    players.get(owner).2,
                    (entity, hit.at),
                    DirectHit::projectile(damage_roll(shot.damage), shot.kind, shot.effects),
                    shot.direction() * shot.knock,
                );
            }
        }
        if !state.splashed
            && let Some((at, entering)) = splash
            && shot.from.distance_squared(at) <= shot.from.distance_squared(hit.at)
        {
            state.splashed = true;
            commands.write_message(PulseFx::splash(at, shot.direction(), shot.damage, entering));
            shot.contact(commands, at, 11, None);
        }
        match hit.contact {
            Contact::Steam => {
                commands.write_message(PulseFx::Particle {
                    name: "steam",
                    at: hit.at,
                });
            }
            Contact::Switch(index) => {
                ImpactSwitch::contact(commands, index, hit.at, shot.kind, room.objects[index].mat);
            }
            _ => {}
        }
        hit
    }
}

#[cfg(test)]
pub(super) fn empty_range() -> (
    World,
    bevy::ecs::system::SystemState<Obstacles<'static, 'static>>,
) {
    use crate::catalog::Role;
    let mut world = World::new();
    world.init_resource::<CreatureData>();
    world.init_resource::<PipData>();
    world.insert_resource(Catalog::fixture(&[("caps", Role::Stack)]));
    let state = bevy::ecs::system::SystemState::<Obstacles>::new(&mut world);
    (world, state)
}

#[cfg(test)]
pub(super) fn test_shot(
    from: Vec2,
    to: Vec2,
    faction: i32,
    group: Option<Group>,
    kind: u8,
) -> Shot {
    Shot {
        from,
        to,
        faction,
        group,
        kind,
        precision: 0.,
        anti_precision: 0.,
        pierce: 0.,
        distance: 0.,
        damage: 10.,
        effects: crate::play::HitEffects::plain(),
        knock: 0.,
    }
}

#[test]
#[ignore = "requires the compiled Fort Rocks map"]
fn fort_rocks_guards_ally_with_security_without_sharing_robot_sight() {
    use Group::*;
    let (journey, entry) =
        crate::play::Journey::enter(crate::content::test_land("art"), None).unwrap();
    let placements = std::iter::once(&entry)
        .chain(journey.land.region.rooms.values())
        .flat_map(|room| &room.objects);
    for species in [Zebras, Rangers] {
        let guard = placements
            .clone()
            .find(|o| Group::of_id(&o.id) == Some(species))
            .unwrap();
        let group = Group::of(guard).unwrap();
        assert_eq!(group, FortGuard);
        assert!(group.rival(Group::Player));
        for security in [Robots, Turrets] {
            assert!(security.allied(group));
            assert!(!security.shares_sight_with(group));
            let shot = test_shot(Vec2::ZERO, Vec2::X, 4, Some(security), 0);
            assert!(!shot.can_hit_living(
                0,
                guard,
                Some(guard.offender(0)),
                &crate::content::CREATURES
            ));
        }
    }
    assert!(Zebras.rival(Rangers));
}

#[test]
fn incoming_fire_reaches_the_facing_edge_only_after_clearing_both_rooms() {
    let (mut world, mut state) = empty_range();
    let obstacles = state.get_mut(&mut world).unwrap();
    let rules = (&obstacles, &Vitals::new(default()));
    let mut active = super::tests::arena();
    active.tiles.fill(default());
    let mut journey = crate::play::Journey::default();
    let mut shot = test_shot(Vec2::ZERO, Vec2::ZERO, 2, Some(Group::Raiders), 0);
    for (mut key, edge, direction, opposite) in [
        ([-1, 0, 0], vec2(8., 2.5), Vec2::X, vec2(0., 2.5)),
        ([1, 0, 0], vec2(0., 2.5), Vec2::NEG_X, vec2(8., 2.5)),
        ([0, -1, 0], vec2(3.5, 0.), Vec2::NEG_Y, vec2(3.5, 5.)),
        ([0, 1, 0], vec2(3.5, 5.), Vec2::Y, vec2(3.5, 0.)),
    ] {
        journey.land.region.rooms.insert(key, active.clone());
        shot.from = edge - direction * 0.25;
        shot.to = edge + direction * 0.75;
        shot.effects.resident_attacker = Some(Offender::Resident(3, 12));
        let mut state = Travel {
            passed: vec![Passed::Prop(1, 0), Passed::Player(PlayerId::HOST)],
            rival: Some(Offender::Resident(1, 0)),
            ..default()
        };
        let Approach::Entered(t) =
            shot.approach(&mut key, &mut journey, Some(&active), &mut state, 0., rules)
        else {
            panic!("missed passage from {key:?}");
        };
        assert!((t - 0.25).abs() < 1e-5);
        assert!(matches!(
            &state.passed[..],
            [Passed::Player(PlayerId::HOST)]
        ));
        assert!(state.rival.is_none());
        assert!(shot.effects.resident_attacker.is_none());
        assert!(shot.from.distance(opposite) < 2. / TILE);
        assert!(shot.to.distance(shot.from + direction * 0.75) < 1e-5);
    }
    let advance = |shot: &mut Shot,
                   current: &mut crate::room::RoomKey,
                   journey: &mut crate::play::Journey,
                   active: &Room| {
        shot.approach(current, journey, Some(active), &mut default(), 0., rules)
    };
    let left = [-1, 0, 0];
    let far = [-2, 0, 0];
    journey.land.region.rooms.insert(far, active.clone());
    let mut current = far;
    shot.from = vec2(7.75, 2.5);
    shot.to = vec2(8.75, 2.5);
    assert!(matches!(
        advance(&mut shot, &mut current, &mut journey, &active),
        Approach::Flying
    ));
    assert_eq!(current, left);
    assert!(journey.simulating(left));
    assert!(!journey.simulating(far));
    assert!((shot.to.x - shot.from.x - 0.75).abs() < 1e-5);
    journey.land.region.rooms.remove(&far);
    shot.from = vec2(3., 2.5);
    shot.to = vec2(6., 2.5);
    assert!(matches!(
        advance(&mut shot, &mut current, &mut journey, &active),
        Approach::Flying
    ));
    for (end, old_wall, new_wall) in [(-1., false, false), (9., true, false), (9., false, true)] {
        journey.land.region.rooms.get_mut(&left).unwrap().tiles[2 * 8 + 5].solid = old_wall;
        active.tiles[2 * 8].solid = new_wall;
        shot.to.x = end;
        assert!(matches!(
            advance(&mut shot, &mut current, &mut journey, &active),
            Approach::Stopped
        ));
    }
}

#[test]
fn crossing_an_allied_round_never_reassigns_the_hit_to_the_player() {
    let (mut world, mut state) = empty_range();
    let obstacles = state.get_mut(&mut world).unwrap();
    let rules = (&obstacles, &Vitals::new(default()));
    let mut room = super::tests::arena();
    room.tiles.fill(default());
    let mut journey = crate::play::Journey::default();
    let mut key = [-1, 0, 0];
    journey.land.region.rooms.insert(key, room.clone());
    let mut shot = test_shot(vec2(7.5, 2.), vec2(8.5, 2.), 100, Some(Group::Player), 2);
    shot.effects.resident_attacker = Some(Offender::Resident(3, 12));
    let (raw, local) = shot.impact_damage();
    assert_eq!(raw, shot.damage);
    assert_eq!(local.resident_attacker, Some(Offender::Resident(3, 12)));
    assert!(matches!(
        shot.approach(
            &mut key,
            &mut journey,
            Some(&room),
            &mut default(),
            0.,
            rules
        ),
        Approach::Entered(_)
    ));
    let remote = shot.resident_round();
    assert!(remote.effects.resident_attacker.is_none());
    assert!(!remote.effects.credits_player());
    assert!((7.0..=13.0).contains(&remote.damage));
}

#[test]
#[ignore = "uses compiled tutorial object definitions"]
fn offscreen_round_hits_the_first_eligible_device_before_a_wall() {
    use crate::room::Kind;
    let game = crate::content::test_game();
    let region: crate::room::Region = game.decode("region").unwrap();
    let mut room = super::tests::arena();
    let mut mine = region.encounters["mine"].clone();
    mine.enabled = true;
    mine.hp = 20.;
    mine.size = [1., 1.];
    mine.center = [2.5, 1.5];
    let mut switch = mine.clone();
    switch.kind = Kind::Button;
    switch.hp = 0.;
    switch.center = [5.5, 1.5];
    switch.impact = Some(ImpactSwitch {
        damage_type: Some(3),
    });
    let side = mine.mine_faction();
    room.objects = vec![mine, switch];
    let mut journey = crate::play::Journey::default();
    let active = super::tests::arena();
    let key = [-1, 0, 0];
    journey.land.region.rooms.insert(key, room);
    journey.land.accept_round(key);
    let (catalog, pip) = game.test_inventory();
    let pierce = pip.ranged["rail"][0].pierce;
    let mut world = World::new();
    world.insert_resource(catalog);
    world.insert_resource(pip);
    world.init_resource::<CreatureData>();
    let mut state = bevy::ecs::system::SystemState::<Obstacles>::new(&mut world);
    let obstacles = state.get_mut(&mut world).unwrap();
    let rules = (&obstacles, &Vitals::new(default()));
    let fire = |journey: &mut crate::play::Journey, faction, kind| {
        let mut shot = test_shot(vec2(1., 1.5), vec2(7., 1.5), faction, None, kind);
        shot.approach(
            &mut [-1, 0, 0],
            journey,
            Some(&active),
            &mut default(),
            0.,
            rules,
        );
        shot.to.x
    };
    for (faction, kind, x) in [(100, 3, 2.), (side, 3, 5.), (side, 2, 7.)] {
        assert!((fire(&mut journey, faction, kind) - x).abs() < 1e-5);
    }
    // A penetrating round spends power on the mine, then reaches the
    // switch in the very same sweep. A second roll here would vary the loss.
    {
        let mut shot = Shot {
            pierce,
            ..test_shot(vec2(1., 1.5), vec2(7., 1.5), 1, Some(Group::Rodents), 3)
        };
        let mut travel = Travel::default();
        shot.approach(
            &mut [-1, 0, 0],
            &mut journey,
            Some(&active),
            &mut travel,
            0.,
            rules,
        );
        assert!((shot.to.x - 5.).abs() < 1e-5);
        assert!((shot.damage - 4.).abs() < 1e-5);
        assert!(matches!(travel.passed.as_slice(), [Passed::Prop(0, 0)]));
    }
    journey
        .land
        .region
        .rooms
        .get_mut(&[-1, 0, 0])
        .unwrap()
        .tiles[8 + 3]
        .solid = true;
    assert!((fire(&mut journey, side, 3) - 3.).abs() < 0.01);
}

#[test]
#[ignore = "uses compiled tutorial resident definitions"]
fn rival_shots_cross_allies_but_not_walls_or_the_nearest_opponent() {
    use bevy::ecs::system::SystemState;
    let game = crate::content::test_game();
    let region: crate::room::Region = game.decode("region").unwrap();
    let mut room = super::tests::arena();
    let mut world = World::new();
    let (catalog, pip) = game.test_inventory();
    world.insert_resource(pip);
    world.insert_resource(catalog);
    world.insert_resource(game.decode::<CreatureData>("creatures").unwrap());
    let mut spawn = |id: &str, x: f32| {
        let mut obj = region.encounters[id].clone();
        obj.enabled = true;
        obj.size = [0.5, 1.];
        let slot = room.objects.len();
        room.objects.push(obj);
        world
            .spawn((
                Prop(slot),
                Position(vec2(x, 2.)),
                Health(10.),
                Brain::default(),
            ))
            .id()
    };
    spawn("molerat", 2.);
    let far = spawn("scorp1", 6.);
    let near = spawn("scorp1", 4.);
    world.entity_mut(near).insert(LowProfile(0.25));
    let mut downed = Vitals::new(default());
    downed.health = 0.;
    world.spawn((
        PlayerId(1),
        Player::new(vec2(1.75, 1.)),
        downed,
        Inventory::default(),
    ));
    world.spawn((
        PlayerId(2),
        Player::new(vec2(6.8, 1.)),
        Vitals::new(default()),
        Inventory::default(),
    ));
    world.spawn((
        Player::new(vec2(6.8, 1.)),
        Vitals::new(default()),
        Inventory::default(),
    ));
    let mut state = SystemState::<(Obstacles, Commands, Victims)>::new(&mut world);
    let (mut obstacles, mut commands, mut players) = state.get_mut(&mut world).unwrap();
    let mut shot = test_shot(vec2(1., 1.6), vec2(7., 1.6), 1, Some(Group::Rodents), 0);
    let mut trace = |room: &Room, shot: &Shot, state: &mut Travel| {
        obstacles
            .first_contact(room, shot, state, &mut players, &mut commands)
            .contact
    };
    assert!(matches!(trace(&room, &shot, &mut default()), Contact::Body(e, _) if e == near));
    let mut travel = Travel::default();
    travel.passed.push(Passed::Prop(2, 0));
    assert!(matches!(trace(&room, &shot, &mut travel), Contact::Body(e, _) if e == far));
    let next = room.objects[2].clone();
    room.install_spawn(next, Some(2));
    assert!(matches!(trace(&room, &shot, &mut travel), Contact::Body(e, _) if e == near));
    room.tiles[8 + 3].solid = true;
    assert!(matches!(
        trace(&room, &shot, &mut default()),
        Contact::Wall(_)
    ));
    room.tiles[8 + 3].solid = false;
    shot.from.y = 2.;
    shot.to.y = 2.;
    assert!(matches!(trace(&room, &shot, &mut default()), Contact::Body(e, _) if e == far));
    room.objects[1].kind = Kind::Npc;
    assert_eq!(
        trace(&room, &shot, &mut default()),
        Contact::Player(PlayerId::HOST)
    );
    let mut through = Travel::default();
    through.passed.push(Passed::Player(PlayerId::HOST));
    assert_eq!(
        trace(&room, &shot, &mut through),
        Contact::Player(PlayerId(2))
    );
    // A neutral bystander does not intercept a shot at the provoking slime.
    room.objects[0].id = "slime".into();
    room.objects[2].id = "slime".into();
    shot.from.y = 1.6;
    shot.to.y = 1.6;
    assert_eq!(
        trace(&room, &shot, &mut default()),
        Contact::Player(PlayerId::HOST)
    );
    let mut reply = Travel::default().with_live_target(Some(near));
    assert!(matches!(trace(&room, &shot, &mut reply), Contact::Body(e, _) if e == near));
    // On leaving the room, the same shot keeps exactly this target,
    // even though the entity will no longer exist in the cached room.
    let mut journey = crate::play::Journey::default();
    let mut key = [-1, 0, 0];
    for (i, x) in [(0, 2.), (2, 4.)] {
        room.objects[i].hp = 10.;
        room.objects[i].center = [x, 2.];
    }
    journey.land.region.rooms.insert(key, room.clone());
    journey.land.accept_round(key);
    let end = shot.to;
    let rules = (&obstacles, players.campaign());
    assert!(matches!(
        shot.approach(&mut key, &mut journey, Some(&room), &mut reply, 0., rules),
        Approach::Stopped
    ));
    assert_eq!(shot.to.x, 3.75);
    shot.to = end;
    let replacement = &mut journey.land.region.rooms.get_mut(&key).unwrap().objects[2];
    replacement.actor.as_mut().unwrap().generation += 1;
    assert!(matches!(
        shot.approach(&mut key, &mut journey, Some(&room), &mut reply, 0., rules),
        Approach::Flying
    ));
}

#[test]
#[ignore = "uses compiled creature and object definitions"]
fn an_intact_body_can_intercept_but_cannot_guide_an_enemy_round() {
    use bevy::ecs::system::SystemState;
    let game = crate::content::test_game();
    let region: crate::room::Region = game.decode("region").unwrap();
    let data: CreatureData = game.decode("creatures").unwrap();
    let mut room = super::tests::arena();
    let mut actor = region.encounters["molerat"].clone();
    actor.enabled = true;
    actor.size = [1., 1.];
    let mut switch = actor.clone();
    switch.kind = Kind::Button;
    switch.actor = None;
    let mut opponent = actor.clone();
    opponent.id = "scorp1".into();
    room.objects = vec![actor, switch.clone(), switch, opponent.clone(), opponent];

    let mut app = App::new();
    app.add_plugins(crate::play::PlayPlugin);
    let world = app.world_mut();
    let (catalog, pip) = game.test_inventory();
    world.insert_resource(pip);
    world.insert_resource(catalog);
    let mut brain = Brain::default();
    let (mut body, _, _) = Death::Physical
        .body_parts(Vec2::ZERO, &data.entries["molerat"], &mut brain, 0.)
        .unwrap();
    world.insert_resource(data);
    body.size = Vec2::splat(0.25);
    body.selection = Rect::from_center_size(Vec2::Y * 0.5, Vec2::ONE);
    let at = Position(vec2(4., 2.));
    // Reverse spawn order so a query's order cannot settle a tie.
    world.spawn((Prop(4), at, Health(10.), Brain::default()));
    let live = world
        .spawn((Prop(3), at, Health(10.), Brain::default()))
        .id();
    for slot in [2, 1] {
        world.spawn((
            Prop(slot),
            at,
            ImpactSwitch {
                damage_type: Some(3),
            },
        ));
    }
    let corpse = world
        .spawn((Prop(0), Position(vec2(4., 1.5)), Health(0.), brain, body))
        .id();
    world.spawn((
        Player::new(vec2(6., 1.)),
        Vitals::new(default()),
        Inventory::default(),
    ));
    let mut state = SystemState::<(Obstacles, Commands, Victims)>::new(world);
    let mut shot = test_shot(vec2(1., 2.), vec2(7., 2.), 1, Some(Group::Rodents), 3);
    let trace = |obstacles: &Obstacles, shot: &Shot| {
        let mut hit = Hit {
            at: shot.to,
            contact: Contact::Clear,
            fraction: 1.,
        };
        obstacles.bodies(&room, shot, &default(), &mut hit);
        hit.contact
    };
    {
        let (mut obstacles, mut commands, mut players) = state.get_mut(world).unwrap();
        assert!(obstacles.aim(&room, Group::Scorpions, corpse).is_none());
        assert!(matches!(trace(&obstacles, &shot), Contact::Body(e, _) if e == corpse));
        // The piercing turret's beam crosses the corpse and both opponents
        // at the same entry point, then reaches the player in one sweep.
        let beam = &obstacles.rules.actors.turret_shots[&7];
        shot.kind = beam.kind;
        shot.damage = beam.damage;
        shot.pierce = beam.pierce;
        let mut travel = Travel::default();
        let hit = obstacles.trace(&room, &mut shot, &mut travel, &mut players, &mut commands);
        assert_eq!(hit.contact, Contact::Player(PlayerId::HOST));
        assert!(matches!(
            travel.passed.as_slice(),
            [Passed::Prop(0, 0), Passed::Prop(3, 0), Passed::Prop(4, 0)]
        ));
        shot.kind = 3;
    }
    state.apply(world);
    // Disintegration closes the body before deferred removal. A switch
    // and a living rival remain at exactly the same entry point.
    assert_eq!(
        world
            .get_mut::<Remains>(corpse)
            .unwrap()
            .hit(10., 6, 10., false),
        Some(Death::Liquid)
    );
    let (obstacles, _, _) = state.get_mut(world).unwrap();
    assert_eq!(trace(&obstacles, &shot), Contact::Switch(1));
    shot.kind = 2;
    assert!(matches!(trace(&obstacles, &shot), Contact::Body(e, _) if e == live));
}

#[test]
fn posture_changes_bullet_accuracy_but_dash_only_changes_melee_dodge() {
    let mut room = super::tests::arena();
    let mut player = Player::new(vec2(6., 1.));
    player.support = Some(crate::terrain::Support::Ground);
    player.crouched = true;
    assert_eq!(shot_dexterity(&player, 1.), 1.3);
    player.crouched = false;
    room.tiles[8 + 5].cover = true;
    room.tiles[8 + 6].cover = true;
    player.try_cover(&room, &default());
    assert_eq!(shot_dexterity(&player, 1.), 3.);
    assert_eq!(shot_dexterity(&player, 0.), 0.);
    assert_eq!(contact_chance(&player, 0.25, 0.), 0.25);
    player.kinetic_dash(Vec2::X, 10.);
    assert_eq!(shot_dexterity(&player, 1.), 1.);
    assert_eq!(contact_chance(&player, 0.25, 1.), 0.25);
    assert_eq!(contact_chance(&player, -0.25, 0.), 0.75);
}

#[test]
#[ignore = "requires the compiled stable challenge and weapons"]
fn stable_guardian_plasma_drills_both_sides_of_real_cover() {
    let camp = crate::content::test_land("rbl");
    let mut room = camp
        .rooms
        .into_values()
        .find(|r| r.trial.as_ref().is_some_and(|t| t.id == "bossultra1"))
        .unwrap();
    let data = &crate::content::CREATURES;
    for (model, side, count) in [("robogatp", -1., 160), ("robogatp2", 1., 80)] {
        let gun = data.entries["bossultra"]
            .projectiles
            .iter()
            .find(|p| p.model == model)
            .unwrap();
        let index = room
            .tiles
            .iter()
            .enumerate()
            .position(|(i, t)| {
                t.hp == 8000.
                    && (i as i32 % room.columns - room.columns / 2) as f32 * side > 0.
                    && !room.tiles[(i as i32 - side as i32) as usize].solid
            })
            .unwrap() as i32;
        let cell = ivec2(index % room.columns, index / room.columns);
        let to = cell.as_vec2() + Vec2::splat(0.5);
        let shot = Shot {
            damage: gun.damage,
            knock: gun.knock,
            ..test_shot(to - Vec2::X * side, to, 4, Some(Group::Robots), gun.kind)
        };
        let mut hit = Hit {
            at: to,
            contact: Contact::Clear,
            fraction: 1.,
        };
        shot.terrain(&room, &mut hit, &mut None, &mut Travel::default());
        assert!(matches!(hit.contact, Contact::Wall(_)));
        let hit = gun.wall_hit(hit.at, shot.direction()).unwrap();
        assert_eq!(hit.cell, cell);
        for n in 1..=count {
            assert_eq!(crate::breakable::apply_hit(&mut room, &hit), n == count);
        }
        assert!(!room.tile(cell.x, cell.y).solid);
    }
}

#[test]
fn a_beam_stops_in_the_first_wet_cell_and_rounds_reach_the_cut_face() {
    let mut room = super::tests::arena();
    room.tiles[2 * 8 + 3].water = true;
    let wall = &mut room.tiles[8 + 3];
    wall.solid = true;
    wall.cut = 2;
    wall.mat = 3;
    let mut shot = Shot {
        damage: 12.,
        knock: 1.,
        ..test_shot(vec2(3.5, 4.), vec2(3.5, 0.5), 4, Some(Group::Turrets), 5)
    };
    room.tiles[8 + 1].solid = true;
    room.tiles[8 + 1].mat = 1;
    let trace = |shot: &Shot, state: &mut Travel| {
        let mut hit = Hit {
            at: shot.to,
            contact: Contact::Clear,
            fraction: 1.,
        };
        let mut splash = None;
        shot.terrain(&room, &mut hit, &mut splash, state);
        (hit, splash)
    };
    let mut state = Travel::default();
    let (hit, splash) = trace(&shot, &mut state);
    assert_eq!(hit.contact, Contact::Steam);
    assert!(room.wet(hit.at) && splash.is_none());
    shot.kind = 0;
    let (hit, splash) = trace(&shot, &mut state);
    assert_eq!(hit.contact, Contact::Wall(3));
    assert_eq!(hit.at, vec2(3.5, 1.5));
    assert_eq!(hit.blast_origin(&shot, &room), vec2(3.5, 1.5));
    for (from, to, outside) in [(2.5, 3.5, 3_f32.next_down()), (4.5, 3.5, 4.)] {
        shot.from = vec2(from, 1.25);
        shot.to = vec2(to, 1.25);
        let impact = trace(&shot, &mut Travel::default()).0;
        assert_eq!(impact.at.floor(), vec2(3., 1.));
        assert_eq!(impact.blast_origin(&shot, &room), vec2(outside, 1.25));
    }
    assert!(splash.is_some_and(|(at, entering)| room.wet(at) && entering));
    shot.from = vec2(6.5, 1.25);
    shot.to = vec2(1.5, 1.25);
    assert_eq!(trace(&shot, &mut state).0.at.floor(), vec2(3., 1.));

    // An alicorn casting while phasing may leave the first wall over
    // several fixed steps, but cannot fire through the next wall.
    shot.from = vec2(3.8, 1.25);
    shot.to = vec2(3.3, 1.25);
    assert_eq!(trace(&shot, &mut state).0.contact, Contact::Wall(3));
    let mut state = Travel::launched(true, None);
    assert_eq!(trace(&shot, &mut state).0.contact, Contact::Clear);
    shot.from = shot.to;
    shot.to = vec2(1.5, 1.25);
    assert_eq!(trace(&shot, &mut state).0.contact, Contact::Wall(1));
}
