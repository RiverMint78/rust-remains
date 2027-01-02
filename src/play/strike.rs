//! WKick samples horizontal sweeps in a particular order. A closed panel
//! absorbs the blow even when too strong to damage. A grate leaves it clear.
mod damage;
pub(crate) use damage::Wound;
pub(super) use damage::{Attack, Victim};

use super::{events::Operator, *};
#[cfg(test)]
use crate::content::LIBRARIES;
use crate::{
    breakable::WallHit,
    creature::{
        Ailments, Alarm, Brain, CreatureData, Death, Group, Intangible, LowProfile, Offender,
        Provocation, Remains,
    },
    motor::{HoofStroke, Strike},
    pip_data::{Affliction, Entry, TossSpec},
    room::{ImpactSwitch, Object},
};

#[derive(QueryData)]
#[query_data(mutable)]
pub(super) struct ContactTarget {
    pub(super) entity: Entity,
    pub(super) prop: &'static Prop,
    position: &'static mut Position,
    low: Option<&'static LowProfile>,
    pub(super) rotation: Option<&'static Rotation>,
    pub(super) health: Option<&'static mut Health>,
    switch: Option<&'static ImpactSwitch>,
    pub(super) remains: Option<&'static mut Remains>,
}

// Both the read-only sweeps and damage resolution exclude scenery and phasing units.
pub(super) type Contacts<'w, 's, Q = ContactTargetReadOnly> = Query<
    'w,
    's,
    Q,
    (
        Without<Intangible>,
        Or<(With<Health>, With<ImpactSwitch>, With<Remains>)>,
    ),
>;

pub(super) enum HitArea {
    Body,
    Silhouette,
}

impl HitArea {
    /// A fallen pose may extend beyond the compact seated collider. Use it
    /// for aimed shots and melee sweeps, never for the blast or a moving box.
    pub(super) fn bounds(
        self,
        obj: &Object,
        pose: (&Position, Option<&LowProfile>),
        health: Option<&Health>,
        remains: Option<&Remains>,
    ) -> Option<(Vec2, Vec2)> {
        let (center, size) = obj.impact_bounds(pose, health, remains)?;
        match (self, remains) {
            (Self::Silhouette, Some(body)) => {
                let bounds = body.shot_bounds(center);
                Some((bounds.center(), bounds.size()))
            }
            _ => Some((center, size)),
        }
    }
}

impl ContactTargetReadOnlyItem<'_, '_> {
    pub(super) fn melee_target(&self, obj: &Object) -> bool {
        self.health.is_some() && (self.remains.is_some() || obj.direct_player_target())
    }

    pub(super) fn bounds(&self, obj: &Object, area: HitArea) -> Option<(Vec2, Vec2)> {
        area.bounds(obj, (self.position, self.low), self.health, self.remains)
    }

    pub(super) fn sample(
        &self,
        obj: &Object,
        area: HitArea,
        from: Vec2,
        to: Vec2,
    ) -> Option<(Vec2, Vec2)> {
        let (center, size) = self.bounds(obj, area)?;
        let contact = obj
            .hit_shape(size)
            .contact(center, self.rotation, from, to)?;
        Some((center, contact))
    }

    pub(super) fn activates(&self, obj: &Object, kind: u8) -> bool {
        self.switch.is_some_and(|s| s.accepts(obj, kind))
    }
}

/// A solid creature can receive a physical contact independently of attack
/// targeting. Each source chooses its contact point and whether to hit remains.
#[derive(QueryData)]
#[query_data(mutable)]
pub(super) struct ImpactBody {
    pub(super) entity: Entity,
    pub(super) prop: &'static Prop,
    pub(super) position: &'static Position,
    pub(super) low: Option<&'static LowProfile>,
    pub(super) remains: Option<&'static Remains>,
    pub(super) health: &'static mut Health,
    pub(super) brain: &'static mut Brain,
}

pub(super) type ImpactBodies<'w, 's, F = ()> = Query<'w, 's, ImpactBody, (Without<Intangible>, F)>;

impl ImpactBodyItem<'_, '_> {
    pub(super) fn at<'a>(
        &'a mut self,
        center: Vec2,
        room: &'a Room,
        species: &'a crate::creature::Species,
        weapons: (&'a crate::pip_data::PipData, &'a Catalog),
    ) -> crate::creature::ImpactTarget<'a> {
        crate::creature::ImpactTarget {
            object: &room.objects[self.prop.0],
            species,
            weapons,
            entity: self.entity,
            prop: self.prop.0,
            center,
            health: &mut self.health,
            brain: &mut self.brain,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Teammate {
    pub id: PlayerId,
    pub entity: Entity,
    pub bounds: Rect,
    pub dexterity: f32,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Avoidance<'w, 's> {
    party: Option<(
        Res<'w, PartyRules>,
        Option<Res<'w, StoryState>>,
        Local<'s, Vec<Teammate>>,
    )>,
    actors: Query<'w, 's, &'static mut Brain>,
    creatures: Res<'w, CreatureData>,
    data: Res<'w, crate::pip_data::PipData>,
    numbers: MessageWriter<'w, CombatNumber>,
    clock: Res<'w, Time<Fixed>>,
}

pub(super) enum Reaction {
    Ordinary { dexter: f32, material: u8 },
    Sidestep,
    Immune,
    Transparent,
}

impl Reaction {
    pub(super) fn assess(
        obj: &Object,
        brain: Option<&mut Brain>,
        data: &crate::pip_data::PipData,
        creatures: &CreatureData,
        kind: u8,
        direction: Vec2,
        attack: crate::creature::Incoming,
    ) -> Self {
        let ordinary = |dexter, warded| Reaction::Ordinary {
            dexter,
            material: if obj.mechanical_trap() || obj.is_turret() {
                obj.mat
            } else {
                hit_material(obj.mat, warded)
            },
        };
        let dexter = data
            .targets
            .get(obj.combat_profile())
            .map_or(1., |target| target.dexterity);
        let Some(unit) = creatures.entries.get(&obj.id) else {
            return ordinary(dexter, false);
        };
        if unit.stats.rig == crate::creature::Rig::Necros && unit.stats.damage_taken(1., kind) == 0.
        {
            return Reaction::Immune;
        }
        let Some(brain) = brain else {
            return ordinary(dexter, false);
        };
        if unit.stats.rig == crate::creature::Rig::Thunderhead {
            if !brain.hull_hit(attack) {
                return Reaction::Transparent;
            }
        } else if unit.stats.rig == crate::creature::Rig::Dron
            && brain.evade(&unit.stats, direction, attack)
        {
            return Reaction::Sidestep;
        }
        ordinary(brain.target_dexterity(&unit.stats, dexter), brain.warded())
    }
}

impl Avoidance<'_, '_> {
    // Sample the stance at the sweep, including after a blink. Only bullets
    // need the armor and dodge calculation; a melee sweep uses bounds alone.
    pub(super) fn sample_team<'a>(
        &mut self,
        room: &Room,
        projectiles: Option<&Catalog>,
        players: impl Iterator<Item = (Entity, &'a PlayerId, &'a Player, &'a Inventory, &'a Vitals)>,
    ) {
        let Some((rules, story, team)) = &mut self.party else {
            return;
        };
        team.clear();
        if !rules.friendly_fire || room.protects_player() {
            return;
        }
        for (entity, &id, actor, bag, stats) in players {
            if !stats.active() || story.as_ref().is_some_and(|s| s.controls(id)) {
                continue;
            }
            team.push(Teammate {
                entity,
                id,
                bounds: actor.rect(room),
                dexterity: projectiles.map_or(0., |catalog| {
                    let gear = health::Protection::equipped(bag, catalog, &self.data);
                    crate::creature::projectile_dexterity(actor, stats, &gear)
                }),
            });
        }
        team.sort_unstable_by_key(|p| p.id);
    }

    fn team(&self) -> &[Teammate] {
        self.party
            .as_ref()
            .map_or(&[], |(_, _, team)| team.as_slice())
    }

    pub(super) fn teammates(&self, owner: PlayerId) -> impl Iterator<Item = Teammate> + Clone {
        self.team().iter().copied().filter(move |p| p.id != owner)
    }

    /// Unit.udarBullet runs once per crossed target, including a WClub
    /// sweep. Neither an immune swarm nor a sidestep stops that sweep.
    pub(super) fn assess(
        &mut self,
        entity: Entity,
        obj: &Object,
        kind: u8,
        direction: Vec2,
        attack: crate::creature::Incoming,
    ) -> Reaction {
        Reaction::assess(
            obj,
            self.actors.get_mut(entity).ok().as_deref_mut(),
            &self.data,
            &self.creatures,
            kind,
            direction,
            attack,
        )
    }

    pub(super) fn miss(&mut self, entity: Entity, position: Vec2) {
        if self.actors.get(entity).ok().is_none_or(Brain::can_point) {
            self.numbers.write(CombatNumber {
                kind: NumberKind::CreatureMiss(entity),
                center: position,
                amount: 0.,
                time: self.clock.elapsed_secs_f64(),
            });
        }
    }
}

pub(super) enum ContainerHit {
    Ignored,
    Intact,
    Broken,
}

pub(super) enum HitShape<'a> {
    Rect(Vec2),
    Outline(&'a Object),
}

impl HitShape<'_> {
    /// Preserve point sampling for rectangular units. A thin compound part
    /// can fit between two samples, so intersect the whole step against it.
    pub(super) fn contact(
        &self,
        center: Vec2,
        rotation: Option<&Rotation>,
        from: Vec2,
        to: Vec2,
    ) -> Option<Vec2> {
        match self {
            Self::Rect(size) => {
                crate::physics::inside_rect(to - center, *size, rotation).then_some(to)
            }
            Self::Outline(obj) => {
                obj.outline_contact(center, rotation.copied().unwrap_or_default(), from, to)
            }
        }
    }

    fn horizontal_hit(
        &self,
        offset: Vec2,
        rotation: Option<&Rotation>,
        dir: f32,
        near: f32,
        far: f32,
    ) -> Option<f32> {
        match self {
            Self::Rect(size) => {
                crate::physics::horizontal_hit(offset, *size, rotation, dir, near, far)
            }
            Self::Outline(_) => {
                let direction = Vec2::X * dir;
                self.contact(
                    Vec2::ZERO,
                    rotation,
                    offset + direction * near,
                    offset + direction * far,
                )
                .map(|point| (point.x - offset.x) * dir)
            }
        }
    }
}

impl Object {
    pub(super) fn hit_shape(&self, size: Vec2) -> HitShape<'_> {
        if self.kind == Kind::Training || self.severed() {
            HitShape::Outline(self)
        } else {
            HitShape::Rect(size)
        }
    }

    pub(crate) fn outline_contact(
        &self,
        center: Vec2,
        rotation: Rotation,
        from: Vec2,
        to: Vec2,
    ) -> Option<Vec2> {
        self.outline_entry(center, rotation, from, to)
            .map(|t| from.lerp(to, t))
    }

    /// Fraction along the segment, so enemy fire can order a hit against cover.
    /// The mount's damage rectangle clips the muzzle even at zero rotation.
    pub(crate) fn outline_entry(
        &self,
        center: Vec2,
        rotation: Rotation,
        from: Vec2,
        to: Vec2,
    ) -> Option<f32> {
        let assembled;
        let shape = if self.kind == Kind::Training {
            boxes::training::collider(self)
        } else {
            let bounds = self.body_bounds(rotation);
            if (from.min(to) - center).cmpgt(bounds.max).any()
                || (from.max(to) - center).cmplt(bounds.min).any()
            {
                return None;
            }
            assembled = self.complete_collider();
            &assembled
        };
        let delta = to - from;
        let length = delta.length();
        if length <= f32::EPSILON {
            return shape.contains_point(center, rotation, to).then_some(0.);
        }
        shape
            .cast_ray(center, rotation, from, delta / length, length, true)
            .map(|(d, _)| d / length)
    }

    // The active room supplies ECS health. A sleeping room owns its saved HP.
    pub(super) fn damage_container(&mut self, hp: &mut Health, force: f32) -> ContainerHit {
        if self.prize || self.broken || self.opened {
            return ContainerHit::Ignored;
        }
        hp.hurt((force - self.threshold).max(0.));
        if hp.alive() {
            return ContainerHit::Intact;
        }
        self.broken = true;
        self.opened = true;
        self.sign = false;
        self.lock.level = 0;
        ContainerHit::Broken
    }

    /// Keep the physical seated box distinct from the wider hover silhouette.
    /// Switches have no Health. A dead unit is solid to hits only while its
    /// remains are intact, even if its last particles are still visible.
    pub(crate) fn impact_bounds(
        &self,
        (pos, low): (&Position, Option<&LowProfile>),
        health: Option<&Health>,
        remains: Option<&Remains>,
    ) -> Option<(Vec2, Vec2)> {
        if health.is_some_and(|h| !h.alive()) {
            return remains
                .filter(|body| body.intact())
                .map(|body| (pos.0, body.size));
        }
        Some(self.stance_bounds(pos.0, low))
    }

    pub(crate) fn stance_bounds(&self, mut center: Vec2, low: Option<&LowProfile>) -> (Vec2, Vec2) {
        let mut size = Vec2::from(self.size);
        if let Some(height) = low {
            center.y -= (size.y - height.0) * 0.5;
            size.y = height.0;
        }
        (center, size)
    }
}

impl ImpactSwitch {
    pub(crate) fn accepts(self, obj: &Object, damage_type: u8) -> bool {
        obj.enabled && !obj.broken && self.damage_type.is_none_or(|d| d == damage_type)
    }

    /// CreatureStep runs after hit. Resolve this room-local index in the
    /// late trigger pass, before a transition can replace its owner.
    pub(crate) fn contact(commands: &mut Commands, index: usize, at: Vec2, kind: u8, mat: u8) {
        if let Some((sample, volume)) = impact_sound(mat, kind) {
            commands.write_message(SpatialCue(Cue(sample.into(), volume), at));
        }
        commands.write_message(Trigger::Use(index, PlayerId::HOST));
    }
}

#[derive(Clone, Copy)]
pub(super) enum Impact {
    Surface(Vec2, u8),
    Creature {
        entity: Entity,
        contact: Vec2,
        direction: Vec2,
        // A piercing round may already have resolved armor in flight.
        wound: Option<Wound>,
    },
    // A leftward kick touches the right edge of the struck cell.
    // Rounding the contact point down would select its neighbour.
    Wall(IVec2, Vec2),
    Container(Entity, Vec2),
    Switch(usize, Vec2),
}

impl Impact {
    pub(super) fn creature(entity: Entity, contact: Vec2, direction: Vec2) -> Self {
        Self::Creature {
            entity,
            contact,
            direction,
            wound: None,
        }
    }
}

const LOW_LEVELS: [f32; 3] = [10., 5., 20.];
const FRONT_LEVELS: [f32; 3] = [30., 40., 50.];

impl Strike {
    /// Low strikes move diagonally, but the contact sweep still uses the
    /// entire horizontal reach. Scenery and unit attacks share this geometry.
    pub(super) fn horizontal(self) -> f32 {
        f32::from(self.facing) * if self.rear() { -1. } else { 1. }
    }

    pub(super) fn impulse(self, power: f32) -> Vec2 {
        self.direction() * power * 5. * SPEED_UNIT * if self.rear() { 1.5 } else { 1. }
    }
}

// Choose the stroke once when winding up. The sweep at frame eight
// resolves actual contacts independently, including an intervening wall.
pub(super) fn aim_front(actor: &mut Player, room: &Room, props: &Contacts) {
    let Some(strike) = &mut actor.strike else {
        return;
    };
    if strike.rear() || strike.stroke == HoofStroke::Crouched {
        return;
    }
    let dir = f32::from(strike.facing);
    let mut low_only = false;
    let mut closest = None;
    for target in props {
        let obj = &room.objects[target.prop.0];
        if !target.melee_target(obj) {
            continue;
        }
        let Some((center, size)) = target.bounds(obj, HitArea::Silhouette) else {
            continue;
        };
        let rotation = target.rotation;
        let shape = obj.hit_shape(size);
        let delta = center - actor.feet;
        if dir * delta.x < 0. {
            continue;
        }
        let bounds = match shape {
            HitShape::Rect(_) => {
                Rect::from_center_size(Vec2::ZERO, crate::physics::rotated_size(size, rotation))
            }
            HitShape::Outline(_) => obj.body_bounds(rotation.copied().unwrap_or_default()),
        };
        if dir * delta.x - bounds.min.x.abs().max(bounds.max.x.abs()) > strike.reach() {
            continue;
        }
        let reachable = |levels: &[f32], near: f32| {
            levels
                .iter()
                .filter_map(|dy| {
                    let start = actor.feet + Vec2::Y * (*dy / TILE);
                    let d = shape.horizontal_hit(
                        start - center,
                        rotation,
                        dir,
                        near,
                        strike.reach(),
                    )?;
                    room.line_open(start, start + Vec2::X * dir * d)
                        .then_some(d)
                })
                .min_by(f32::total_cmp)
        };
        match (
            reachable(&LOW_LEVELS, 0.),
            reachable(&FRONT_LEVELS, 20. / TILE),
        ) {
            (Some(_), None) => low_only = true,
            (None, Some(_)) => {
                strike.stroke = HoofStroke::Front;
                return;
            }
            (Some(low), Some(high)) => {
                // Clip to hoof height so a raised or partly buried target aims naturally.
                let bottom = ((delta.y + bounds.min.y) * TILE).max(0.);
                let top = ((delta.y + bounds.max.y) * TILE).min(FRONT_LEVELS[2]);
                let prefer_low = bottom + top < LOW_LEVELS[2] + FRONT_LEVELS[0];
                let candidate = (low.min(high), target.prop.0, prefer_low);
                if closest.is_none_or(|old| candidate < old) {
                    closest = Some(candidate);
                }
            }
            (None, None) => {}
        }
    }
    strike.stroke = if low_only || closest.is_some_and(|(_, _, low)| low) {
        HoofStroke::Low
    } else {
        HoofStroke::Front
    };
}

pub(super) fn hoof_levels(room: &Room, origin: Vec2, strike: Strike) -> impl Iterator<Item = f32> {
    let dir = strike.horizontal();
    let threshold = |dy: f32| {
        room.ray_blocker(origin + vec2(dir * 60., dy) / TILE)
            .map_or(0., |tile| tile.threshold)
    };
    let high_first = || threshold(50.) < threshold(30.);
    let levels: &[f32] = match strike.stroke {
        HoofStroke::Low | HoofStroke::Crouched => &LOW_LEVELS,
        HoofStroke::Rear if high_first() => &[50., 30.],
        HoofStroke::Rear => &[30., 50.],
        HoofStroke::Front if high_first() => &[50., 30., 10., 20., 40.],
        HoofStroke::Front => &[30., 40., 50., 10., 20.],
    };
    levels.iter().map(move |dy| origin.y + dy / TILE)
}

// Hooves and melee weapons can also hit bodies without a room object slot.
pub(super) fn melee_bodies<'a>(
    bodies: &'a toss::Bodies,
    teammates: impl Iterator<Item = Teammate> + 'a,
) -> impl Iterator<Item = (Entity, Rect)> + 'a {
    toss::living(bodies)
        .map(|(e, bounds, _)| (e, bounds))
        .chain(teammates.map(|p| (p.entity, p.bounds)))
}

fn contact<'a>(
    actor: &Player,
    strike: Strike,
    room: &'a Room,
    props: &Contacts<'_, '_>,
    bodies: &toss::Bodies<'_, '_>,
    teammates: impl Iterator<Item = Teammate> + Clone,
) -> Vec<Impact> {
    let dir = strike.horizontal();
    let reach = strike.reach();
    let origin = actor.feet;
    for y in hoof_levels(room, origin, strike) {
        let mut hits = Vec::new();
        let mut probe = |entity, index, switch, center, shape: HitShape<'a>, rotation| {
            let Some(at) = shape.horizontal_hit(
                vec2(origin.x, y) - center,
                rotation,
                dir,
                strike.near(),
                reach,
            ) else {
                return;
            };
            let contact = vec2(origin.x + dir * at, y);
            hits.push((
                at,
                index,
                shape,
                center,
                rotation,
                if switch {
                    Impact::Switch(index, contact)
                } else {
                    Impact::creature(entity, contact, Vec2::X * dir)
                },
            ));
        };
        for target in props {
            let obj = &room.objects[target.prop.0];
            let switch = target.activates(obj, 2);
            if !switch && !target.melee_target(obj) {
                continue;
            }
            if let Some((center, size)) = target.bounds(obj, HitArea::Silhouette) {
                probe(
                    target.entity,
                    target.prop.0,
                    switch,
                    center,
                    obj.hit_shape(size),
                    target.rotation,
                );
            }
        }
        for (entity, bounds) in melee_bodies(bodies, teammates.clone()) {
            probe(
                entity,
                usize::MAX,
                false,
                bounds.center(),
                HitShape::Rect(bounds.size()),
                None,
            );
        }
        let start = (origin.x + dir * strike.near()).floor() as i32;
        let end = (origin.x + dir * reach).floor() as i32;
        for i in 0..=start.abs_diff(end) {
            let cell = ivec2(start + dir as i32 * i as i32, y.floor() as i32);
            let t = room.tile(cell.x, cell.y);
            if room.blocks_ray(t) && y.fract() < 1. - f32::from(t.cut) * 0.25 {
                let edge = cell.x as f32 + if dir < 0. { 1. } else { 0. };
                hits.retain(|(at, ..)| *at < (edge - origin.x) * dir);
                if hits.is_empty() {
                    return vec![Impact::Wall(cell, vec2(edge, y))];
                }
                break;
            }
        }
        hits.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        if let Some(&(at, _, ref shape, center, rotation, _)) = hits.first() {
            // Only contacts overlapping the first target on this scanline share the kick.
            let far = shape
                .horizontal_hit(
                    vec2(origin.x + dir * reach, y) - center,
                    rotation,
                    -dir,
                    0.,
                    reach - strike.near(),
                )
                .map_or(at, |back| reach - back);
            return hits
                .into_iter()
                .filter_map(|(d, _, _, _, _, hit)| (d <= far.max(at)).then_some(hit))
                .collect();
        }
    }
    Vec::new()
}

#[cfg(all(test, feature = "client"))]
pub(super) fn fallen_target(data: &CreatureData, feet: Vec2) -> (Remains, Position) {
    let (body, pos, _) = Death::Physical
        .body_parts(feet, &data.entries["molerat"], &mut Brain::default(), 0.)
        .unwrap();
    (body, pos)
}

#[cfg(test)]
pub(super) fn spawn_guest(world: &mut World, feet: Vec2) -> Entity {
    let stats = Vitals::new(world.resource::<crate::pip_data::PipData>().physiology);
    world
        .spawn((
            crate::RemotePlayer,
            PlayerId(1),
            Player::new(feet),
            stats,
            Inventory::default(),
        ))
        .id()
}

#[cfg(test)]
pub(super) fn mortal_target() -> (World, Schedule, Entity, Vec2) {
    let factory = &LIBRARIES["random_plant"];
    let mut room = factory.templates[0].room.clone();
    room.objects.clear();
    let game = crate::content::test_game();
    let (catalog, pip) = game.test_inventory();
    let mut world = World::new();
    world.spawn((
        Player::new(Vec2::ZERO),
        Vitals::new(pip.physiology),
        Inventory::default(),
    ));
    world.insert_resource(catalog);
    world.insert_resource(pip);
    world.insert_resource(game.decode::<CreatureData>("creatures").unwrap());
    world.insert_resource(room);
    world.init_resource::<Journey>();
    world.init_resource::<Time<Fixed>>();
    world.init_resource::<LootRolls>();
    world.init_resource::<Messages<MotionEvent>>();
    world.init_resource::<Messages<Kick>>();
    world.init_resource::<Messages<crate::creature::Alarm>>();
    #[cfg(feature = "client")]
    {
        world.init_resource::<Messages<crate::creature::view::Metal>>();
        world.init_resource::<Messages<crate::creature::Burst>>();
    }
    world.init_resource::<Messages<Blow>>();
    world.init_resource::<ranged::Flights>();
    world.init_resource::<Messages<crate::pulse::PulseFx>>();
    world.init_resource::<Messages<WallHit>>();
    world.init_resource::<Messages<CombatNumber>>();
    world.init_resource::<Messages<Experience>>();
    world.init_resource::<Messages<quests::Change>>();
    world.init_resource::<Messages<ItemTaken>>();
    world.init_resource::<Messages<Trigger>>();
    world.init_resource::<Messages<SpatialCue>>();
    let pos = vec2(5., 5.);
    let target = spawn_target(&mut world, factory.encounters["molerat"].clone(), pos, 1.);
    let mut step = Schedule::default();
    step.add_systems(hit);
    (world, step, target, pos)
}

#[cfg(test)]
fn spawn_target(world: &mut World, obj: Object, pos: Vec2, hp: f32) -> Entity {
    let mut room = world.resource_mut::<Room>();
    let index = room.objects.len();
    room.objects.push(obj);
    world
        .spawn((Prop(index), Position(pos), Health(hp), Brain::default()))
        .id()
}

#[cfg(test)]
fn resolve_hits(world: &mut World, step: &mut Schedule) {
    world.flush();
    step.run(world);
}

#[cfg(all(test, feature = "client"))]
pub(super) fn kill_target(
    world: &mut World,
    step: &mut Schedule,
    target: Entity,
    pos: Vec2,
) -> Remains {
    support_hit(&mut world.commands(), target, pos, 15., 2);
    resolve_hits(world, step);
    *world.get::<Remains>(target).unwrap()
}

// Material contacts and enemy hearing share the same onset. Breaking a
// container is a change of state and must not manufacture a second sound.
/// Material sets the maximum gain. At ten points of force a hit
/// carries half the sound energy, with no abrupt cutoff for light hits.
pub(crate) fn impact_gain(force: f32) -> f32 {
    let power = force.max(0.);
    (power / (power + 10.)).sqrt()
}

fn scenery_contact(
    target: Impact,
    material: u8,
    kind: u8,
    audible: bool,
) -> Option<(&'static str, f32, bool)> {
    if !audible {
        return None;
    }
    let (sample, volume) = impact_sound(material, kind)?;
    Some((
        sample,
        volume,
        matches!(target, Impact::Wall(..) | Impact::Container(..)),
    ))
}

// Bullet.sound gates all material samples on the same short delay.
pub(crate) fn impact_sound(material: u8, kind: u8) -> Option<(&'static str, f32)> {
    Some(match material {
        1 => ("hit_metal", 0.4),
        2 | 4 | 6 => ("hit_concrete", 0.5),
        3 => ("hit_wood", 0.5),
        5 => ("hit_glass", 0.5),
        7 => ("hit_pole", 0.5),
        10 if kind == 0 => ("hit_bullet", 0.8),
        10 if kind == 1 => ("hit_blade", 0.8),
        10 => ("hit_flesh", 0.5),
        11 => ("hit_water", 0.5),
        12 => ("hit_slime", 0.5),
        _ => return None,
    })
}

// Unit.udarBullet reports blocked hits as metal. Slime keeps its own
// material even for blades and bullets.
fn hit_material(material: u8, blocked: bool) -> u8 {
    match material {
        _ if blocked => 1,
        1 | 12 => material,
        _ => 10,
    }
}

// Weapon.setPers is evaluated when an attack starts. A projectile retains
// its modifiers even if the player changes equipment before contact.
pub(crate) struct WeaponStats {
    pub confidence: f32,
    pub sats_proficiency: f32,
    pub skill: f32,
    #[cfg(feature = "client")]
    pub nominal_precision: f32,
    pub precision: f32,
    pub mazil: f32,
    pub deviation: f32,
    pub speed: f32,
    pub knock: f32,
    pub cost: f32,
    pub effects: HitEffects,
    pub(super) damage_multiplier: f32,
    rank_bonus: f32,
    damage_add: f32,
}

impl WeaponStats {
    // UnitNPC uses the action's own parameters. The player's perks,
    // inventory and damage reflection do not belong to this actor.
    pub(super) fn support(scale: f32) -> Self {
        Self {
            confidence: 1.,
            sats_proficiency: 1.,
            skill: 1.,
            #[cfg(feature = "client")]
            nominal_precision: 1.,
            precision: 1.,
            mazil: 0.,
            deviation: 1.,
            speed: 1.,
            knock: 1.,
            cost: 1.,
            effects: HitEffects::plain(),
            damage_multiplier: scale,
            rank_bonus: 1.,
            damage_add: 0.,
        }
    }

    pub fn new(stats: &Vitals, entry: &Entry, thrown: Option<&TossSpec>) -> Self {
        let b = &stats.bonuses;
        let skill = b.weapon_skill(entry.skill);
        // WMagic overrides resultDamage and resultPrec. Its skill scales
        // damage, but the surplus rank and gun handling bonuses do not apply.
        let (rank_bonus, handling) = if matches!(entry.skill, 6 | 7) {
            (1., 1.)
        } else {
            let excess = (stats.progress.weapon_rank(entry.skill) - entry.rank).max(0);
            (
                1. + 0.1 * excess as f32,
                (1. + (skill - 1.) * 0.5) * b.value("precMultCont", 1.),
            )
        };
        let category = match entry.skill {
            1 => b.value("meleeDamMult", 1.),
            2..=4 => b.value("gunsDamMult", 1.),
            6 | 7 => stats.parameter("spellsDamMult"),
            _ => 1.,
        };
        // The content's perk prefix groups the modifiers of each class.
        let mut key = String::with_capacity(entry.perk.len() + 6);
        key.push_str(&entry.perk);
        let mut modifier = |suffix: &str, fallback: f32| {
            key.truncate(entry.perk.len());
            key.push_str(suffix);
            b.value(&key, fallback)
        };
        let mut effects = HitEffects::new(stats);
        effects.critical.chance += modifier("Critch", 0.);
        effects.penetration = modifier("Pier", 0.);
        effects.stun = modifier("Stun", 0.) as u8;
        // WThrow applies its own penalty to damage and range. Sats.onoff
        // charges for the same throw using ordinary weapon proficiency.
        let confidence = entry.weapon_confidence(&stats.progress, thrown);
        // PipPage.infoStr shows the weapon's range before handling modifiers.
        let nominal_precision = stats.parameter("allPrecMult") * modifier("Prec", 1.);
        Self {
            confidence,
            sats_proficiency: if thrown.is_some() {
                stats.progress.weapon_confidence(entry.skill, entry.rank)
            } else {
                confidence
            },
            skill,
            #[cfg(feature = "client")]
            nominal_precision,
            precision: handling * nominal_precision,
            mazil: stats.dispersion(),
            deviation: modifier("Dev", 1.),
            speed: modifier("Speed", 1.),
            knock: modifier("Knock", 1.),
            cost: b.value("satsMult", 1.) * modifier("Cons", 1.),
            effects,
            damage_multiplier: stats.parameter("allDamMult") * category * modifier("Dam", 1.),
            rank_bonus,
            damage_add: modifier("Det", 0.),
        }
    }

    pub fn damage(&self, base: f32) -> f32 {
        (base + self.damage_add) * self.damage_multiplier * self.skill * self.rank_bonus
    }

    pub(super) fn bypass_chance(stats: &Vitals, crit: f32) -> f32 {
        // Weapon.setBullet uses the weapon's base chance, before character bonuses.
        stats.bonuses.value("modTarget", 0.) * 0.1 * crit
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Infliction {
    pub kind: Affliction,
    pub chance: f32,
    pub power: f32,
}

impl Infliction {
    // Unit.damage checks dopCh on the wounded unit. An explosion or a
    // piercing shot can therefore affect some recipients but not others.
    pub(crate) fn triggered(self) -> bool {
        self.chance >= 1. || self.chance > 0. && fastrand::f32() < self.chance
    }
}

// Weapon.setBullet copies the owner's bonuses. Each unit rolls separately
// on contact, including when multiple targets share an explosion.
#[derive(Clone, Copy, Default)]
pub(crate) struct Critical {
    pub chance: f32,
    pub multiplier: f32,
}

impl Critical {
    // Weapon binds the owner's modifiers before WClub and ranged attacks
    // diverge. NPC weapons and thrown explosives use their own critical rules.
    pub(super) fn apply_player_weapon(&mut self, kind: u8, crit: f32, extra: f32) {
        self.chance += (crit - 1.) * 0.1;
        self.multiplier += extra
            + match kind {
                0 => 0.2,
                6 => -0.2,
                _ => 0.,
            };
    }

    pub(crate) fn weapon(crit: f32, extra: f32, owner_level: f32) -> Self {
        Self {
            chance: 0.1 * crit + 0.01 * owner_level,
            multiplier: 2. + extra,
        }
    }

    // WThrow retains the visual critical roll but overrides its multiplier.
    pub(crate) fn thrown(crit: f32, owner_level: f32) -> Self {
        Self {
            multiplier: 1.,
            ..Self::weapon(crit, 0., owner_level)
        }
    }

    pub(crate) fn roll(self) -> Option<f32> {
        (self.chance > 0. && fastrand::f32() < self.chance).then_some(self.multiplier)
    }
}

/// WKick has a weapon owner, but only WClub has weapon type 1.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PlayerWeapon {
    Hoof,
    Melee,
    Projectile,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct HitEffects {
    pub(crate) owner: PlayerId,
    /// Weapon.tipDecal controls wall marks independently of damage type.
    pub(crate) decal: u8,
    /// Sweep travel is independent of the knockback applied to the target.
    pub(crate) sweep: Option<(Vec2, Option<crate::pip_data::Flare>)>,
    pub(super) source_gear: Option<crate::catalog::Id>,
    pub(crate) resident_attacker: Option<Offender>,
    pub(super) companion: Option<Entity>,
    pub critical: Critical,
    pub armor: f32,
    pub penetration: f32,
    pub affliction: Option<Infliction>,
    pub(super) incendiary: Option<f32>,
    pub bleed: f32,
    pub(super) weapon: Option<PlayerWeapon>,
    pub(super) periodic: Option<Periodic>,
    sneak: f32,
    disintegrate: f32,
    stun: u8,
    stun_chance: f32,
}

impl HitEffects {
    /// Room-local identity survives unloading an entity. Contact also
    /// requires a clear path back to the source, unlike a projectile.
    fn source(
        self,
        victim: Entity,
        contact: Vec2,
        room: &Room,
        props: &Contacts,
    ) -> Option<(Offender, Group)> {
        self.source_in_room(room, contact, |index| {
            props.iter().find_map(|s| {
                (s.prop.0 == index && s.entity != victim && s.health.is_some_and(Health::alive))
                    .then_some(s.position.0)
            })
        })
    }

    pub(in crate::play) fn source_in_room(
        self,
        room: &Room,
        contact: Vec2,
        live: impl FnOnce(usize) -> Option<Vec2>,
    ) -> Option<(Offender, Group)> {
        if let Some(id) = self.companion {
            return Some((Offender::Companion(id), Group::Companions));
        }
        if self.credits_player() {
            return Some((Offender::Player(self.owner), Group::Player));
        }
        let (who, touch) = match self.periodic {
            None
            | Some(Periodic::Rival | Periodic::CreatureBlast(_) | Periodic::CreatureCloud(_)) => {
                (self.resident_attacker?, false)
            }
            Some(
                Periodic::RivalContact(id) | Periodic::SlimeContact(id) | Periodic::SlimeBurn(id),
            ) => (id, true),
            _ => return None,
        };
        let (index, shooter) = who.resident_in(room)?;
        let at = live(index)?;
        if touch && !room.line_open(contact, at) {
            return None;
        }
        Some((who, Group::of(shooter)?))
    }

    pub(crate) fn rival_contact(mut self, source: Offender) -> Self {
        self.periodic = Some(Periodic::RivalContact(source));
        self
    }

    pub(crate) fn slime_contact(mut self, source: Offender) -> Self {
        self.periodic = Some(Periodic::SlimeContact(source));
        self
    }

    pub(super) fn body_contact(self) -> bool {
        matches!(
            self.periodic,
            Some(Periodic::RivalContact(_) | Periodic::SlimeContact(_))
        )
    }

    pub(crate) fn rival(mut self) -> Self {
        self.periodic = Some(Periodic::Rival);
        self
    }

    // Unit.damage takes these modifiers from the projectile's owner.
    // Friendly support and stray enemy shots also use the direct-hit path.
    fn species_multiplier(&self, player: &Vitals, traits: &[String]) -> f32 {
        if self.weapon.is_none() {
            return 1.;
        }
        traits
            .iter()
            .map(|key| player.bonuses.value(key, 1.))
            .product()
    }

    pub(crate) fn plain() -> Self {
        Self {
            armor: 1.,
            ..default()
        }
    }

    pub(crate) fn thrown_by(player: Option<PlayerId>) -> Self {
        match player {
            Some(owner) => Self {
                owner,
                ..Self::plain()
            },
            None => Periodic::Discharge.effects(),
        }
    }

    pub(crate) fn wall_impact(
        self,
        commands: &mut Commands,
        entity: Entity,
        at: Vec2,
        amount: f32,
    ) {
        support_impact(commands, entity, at, Vec2::ZERO, (amount, 2), 0., self);
    }

    // Roll once per projectile or complete WClub stroke. Contacts and the
    // projectile's blast inherit the same exposed weak point.
    pub(super) fn apply_round(&mut self, round: Option<&Entry>, bypass: f32) {
        if let Some(ammo) = round {
            self.armor = ammo.ammo_armor;
            self.penetration += ammo.ammo_pier.unwrap_or_default();
            self.incendiary = ammo.ammo_burn;
        }
        if bypass > 0. && fastrand::f32() < bypass {
            self.penetration = 1000.;
        }
    }

    pub(super) fn inflict(&mut self, status: Option<Affliction>, chance: f32, power: f32) {
        self.affliction = status.map(|kind| Infliction {
            kind,
            chance,
            power,
        });
    }

    pub(crate) fn projectile(
        decal: u8,
        penetration: f32,
        critical: Critical,
        (status, chance, power): (Option<Affliction>, f32, f32),
    ) -> Self {
        let mut effects = Self {
            decal,
            penetration,
            critical,
            ..Self::plain()
        };
        effects.inflict(status, chance, power);
        effects
    }

    pub(crate) fn secretion(spec: &crate::creature::Secretion, critical: Critical) -> Self {
        let status = spec.effect.and_then(|effect| effect.affliction());
        Self::projectile(
            spec.decal,
            spec.penetration,
            critical,
            (status, spec.effect_chance, spec.effect_power),
        )
    }

    fn new(stats: &Vitals) -> Self {
        let b = &stats.bonuses;
        Self {
            weapon: Some(PlayerWeapon::Projectile),
            critical: Critical {
                chance: 0.1 + b.value("critCh", 0.),
                multiplier: b.value("critDamMult", 2.),
            },
            armor: 1.,
            sneak: b.value("critInvis", 0.),
            disintegrate: b.value("desintegr", 0.),
            stun_chance: 1.,
            ..default()
        }
    }
}

#[derive(Message, Clone, Copy)]
pub(crate) struct Kick(pub Entity, pub Strike);

#[derive(Message, Clone, Copy)]
pub(super) struct Blow {
    pub target: Impact,
    pub force: f32,
    pub damage: f32,
    pub impulse: Vec2,
    pub kind: u8,
    pub audible: bool,
    pub effects: HitEffects,
}

/// Kinetic decals use the material's sound. Energy hits carry their own cue.
pub(super) const AUDIBLE_DECALS: std::ops::RangeInclusive<u8> = 1..=6;

/// Bullet.sound uses a single listener cooldown across room boundaries.
#[derive(Default)]
pub(super) struct MaterialSounds(f32);

impl MaterialSounds {
    fn advance(&mut self, frames: f32) {
        self.0 = (self.0 - frames).max(0.);
    }

    pub(super) fn contact(
        &mut self,
        blow: &Blow,
        material: u8,
    ) -> Option<(&'static str, f32, bool)> {
        if self.0 > 0. || !blow.effects.material_impact() {
            return None;
        }
        let (sample, mut gain, scenery) =
            scenery_contact(blow.target, material, blow.kind, blow.audible)?;
        if scenery || matches!(blow.target, Impact::Surface(..) | Impact::Switch(..)) {
            gain *= impact_gain(blow.force.max(blow.damage));
        }
        if gain <= 0. {
            return None;
        }
        self.0 = 3. + fastrand::f32() * 3.;
        Some((sample, gain, scenery))
    }
}

/// Enemy bullets and player shots share one material sound cooldown.
/// Only terrain contacts can break a tile or alert nearby observers.
pub(crate) fn projectile_contact(
    commands: &mut Commands,
    at: Vec2,
    material: u8,
    kind: u8,
    decal: u8,
    damage: f32,
    wall_force: Option<f32>,
) {
    let audible = AUDIBLE_DECALS.contains(&decal);
    if !audible && wall_force.is_none() {
        return;
    }
    commands.write_message(Blow {
        target: if wall_force.is_some() {
            Impact::Wall(at.floor().as_ivec2(), at)
        } else {
            Impact::Surface(at, material)
        },
        force: wall_force.unwrap_or_default(),
        damage,
        impulse: Vec2::ZERO,
        kind,
        audible,
        effects: HitEffects {
            decal,
            ..HitEffects::plain()
        },
    });
}

/// Friendly fire support participates in the normal damage, armor and death pipeline.
pub(crate) fn support_hit(
    commands: &mut Commands,
    entity: Entity,
    contact: Vec2,
    damage: f32,
    kind: u8,
) {
    support_impact(
        commands,
        entity,
        contact,
        Vec2::ZERO,
        (damage, kind),
        0.,
        HitEffects::plain(),
    );
}

pub(crate) fn support_impact(
    commands: &mut Commands,
    entity: Entity,
    contact: Vec2,
    direction: Vec2,
    (damage, kind): (f32, u8),
    knock: f32,
    effects: HitEffects,
) {
    crate::creature::ResidentRound {
        damage,
        kind,
        effects,
        direction,
        knock,
        wound: None,
    }
    .deliver(commands, entity, contact);
}

impl crate::creature::ResidentRound {
    pub(crate) fn deliver(self, commands: &mut Commands, entity: Entity, contact: Vec2) {
        let direction = self.direction;
        commands.write_message(Blow {
            target: Impact::Creature {
                entity,
                contact,
                direction,
                wound: self.wound,
            },
            damage: self.damage,
            force: 0.,
            impulse: direction * (self.knock * SPEED_UNIT),
            kind: self.kind,
            audible: true,
            effects: self.effects,
        });
    }
}

impl Experience {
    /// Only a final enemy death pays. Its cause still matters to aggro and
    /// weapon objectives, but never changes the XP or its recipient.
    pub(crate) fn defeat(obj: &Object, center: Option<Vec2>) -> Option<Self> {
        if obj.xp == 0
            || obj.turret_xp_claimed()
            || !Group::of(obj).is_some_and(|group| group.rival(Group::Player))
        {
            return None;
        }
        Some(Self {
            amount: obj.defeat_xp(),
            center,
        })
    }
}

impl Trigger {
    /// Award a final defeat now. Only its room script waits for re-entry.
    #[must_use]
    pub(crate) fn award_defeat(
        commands: &mut Commands,
        index: usize,
        obj: &Object,
        owner: PlayerId,
        center: Option<Vec2>,
        gear: Option<crate::catalog::Id>,
    ) -> Self {
        // Weapon objectives use base XP even when the player earns no XP.
        if let Some(id) = gear
            && obj.xp > 0
            && !obj.is_turret()
        {
            commands.write_message(quests::Change::Defeat(id));
        }
        if let Some(record) = quests::Change::bestiary(obj) {
            commands.write_message(record);
        }
        if let Some(reward) = Experience::defeat(obj, center) {
            commands.write_message(reward);
        }
        Self::Destroy(index, owner)
    }
}

/// All sources use the ordinary death and loot pipeline.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Periodic {
    /// A combatant struck another resident. Resolve armor, never player bonuses.
    Rival,
    RivalContact(Offender),
    SlimeContact(Offender),
    SlimeBurn(Offender),
    /// Keep the credited player until the last pulse. None is rival damage.
    Affliction(Option<PlayerId>),
    Environment,
    #[cfg(feature = "client")]
    Execute,
    /// Direct damage from unowned traps, mines and electrical emitters.
    Discharge,
    /// Only weapon-fired blasts carry a faction for Bullet.explBlast's
    /// friendly-fire reduction. Self-destruction and mounted charges use Rival.
    CreatureBlast(i32),
    CreatureCloud(i32),
    UnownedCloud,
    // Bullet.explGas keeps credit but no longer has a projectile owner.
    PlayerCloud,
}

impl Periodic {
    pub(super) fn effects(self) -> HitEffects {
        let mut effects = HitEffects::plain();
        effects.periodic = Some(self);
        if let Self::Affliction(Some(owner)) = self {
            effects.owner = owner;
        }
        effects
    }

    pub(crate) fn damage(
        self,
        commands: &mut Commands,
        entity: Entity,
        contact: Vec2,
        damage: f32,
        kind: u8,
    ) {
        self.effects()
            .silent_damage(commands, entity, contact, damage, kind);
    }
}

impl HitEffects {
    pub(super) fn silent_damage(
        self,
        commands: &mut Commands,
        entity: Entity,
        contact: Vec2,
        damage: f32,
        kind: u8,
    ) {
        commands.write_message(Blow {
            target: Impact::creature(entity, contact, Vec2::ZERO),
            damage,
            force: 0.,
            impulse: Vec2::ZERO,
            kind,
            audible: false,
            effects: self,
        });
    }
}

type TrainingMotion = (
    &'static Falling,
    &'static mut LinearVelocity,
    &'static mut AngularVelocity,
    &'static Rotation,
    &'static ComputedCenterOfMass,
    &'static ComputedAngularInertia,
);

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Targets<'w, 's> {
    props: Contacts<'w, 's, ContactTarget>,
    bodies: toss::Bodies<'w, 's, &'static mut Health>,
    defenses: summon::Defenses<'w, 's>,
    senses: Query<'w, 's, &'static mut crate::creature::Senses>,
    avoidance: Avoidance<'w, 's>,
    mounts: Query<'w, 's, &'static mut crate::creature::Turret>,
    training: Query<'w, 's, AnyOf<(&'static mut Ailments, TrainingMotion)>>,
    catalog: Res<'w, Catalog>,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Impacts<'w, 's> {
    kicks: MessageReader<'w, 's, Kick>,
    blows: MessageReader<'w, 's, Blow>,
    flights: ResMut<'w, ranged::Flights>,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Feedback<'w> {
    journey: ResMut<'w, Journey>,
    loot: loot::LootContext<'w>,
    alarms: MessageWriter<'w, Alarm>,
    walls: MessageWriter<'w, WallHit>,
    fx: MessageWriter<'w, crate::pulse::PulseFx>,
    #[cfg(feature = "client")]
    bursts: MessageWriter<'w, crate::creature::Burst>,
}

impl Operator {
    // Only loot rolls may borrow another character's stats after a shot
    // crosses rooms. Durability, retaliation and notices stay with the owner.
    fn for_loot<'a, 's>(
        players: &'a mut Query<'_, 's, Self>,
        owner: PlayerId,
    ) -> events::OperatorItem<'a, 's> {
        players
            .iter_mut()
            .min_by_key(|p| (*p.id != owner, *p.id))
            .expect("a running room has a player")
    }
}

impl Feedback<'_> {
    fn contact(&mut self, blow: &Blow, material: u8, point: Vec2) {
        if let Some((direction, flare)) = blow.effects.sweep
            && let Some(effect) = crate::pulse::PulseFx::strike(
                blow.effects.decal,
                material,
                point,
                direction,
                blow.damage,
                flare,
            )
        {
            self.fx.write(effect);
        }
        if let Some((sample, volume, scenery)) =
            self.journey.scene.material_sounds.contact(blow, material)
        {
            sound_at(&mut self.loot.spatial, point, sample, volume);
            if scenery {
                self.alarms.write(Alarm::impact(point, volume));
            }
        }
    }
}

pub(super) fn hit(
    mut commands: Commands,
    mut room: ResMut<Room>,
    mut targets: Targets,
    mut players: Query<Operator>,
    mut events: Impacts,
    mut out: Feedback,
) {
    let now = targets.avoidance.clock.elapsed_secs_f64();
    let frames = targets.avoidance.clock.delta_secs() * REFERENCE_HZ;
    // Creature and turret contacts consume this step's hits in FixedPostUpdate.
    for mut senses in &mut targets.senses {
        senses.hoof_hits.clear();
    }
    out.journey.scene.material_sounds.advance(frames);
    let mut sweep = ranged::Sweep::new(&mut events.flights, frames);
    if sweep.is_empty() && events.kicks.is_empty() && events.blows.is_empty() {
        return;
    }
    targets.avoidance.sample_team(
        &room,
        (!sweep.is_empty()).then_some(&targets.catalog),
        players
            .iter()
            .map(|p| (p.entity, p.id, p.actor, p.inventory, p.stats)),
    );
    let mut kicks = Vec::new();
    for &Kick(owner, strike) in events.kicks.read() {
        let Ok(player) = players.get(owner) else {
            continue;
        };
        let (id, actor, vitals) = (*player.id, player.actor, player.stats);
        // WKick.actions uses its own multiplier, even with a tool equipped.
        let power = vitals.bonuses.value("punchDamMult", 1.);
        let (damage, force, stun) = if strike.rear() {
            (50., vitals.bonuses.value("kickDestroy", 30.), 60)
        } else {
            (25., 4., 30)
        };
        let direction = if strike.low() {
            strike.direction()
        } else {
            Vec2::X * strike.horizontal()
        };
        let mut effects = HitEffects {
            owner: id,
            weapon: Some(PlayerWeapon::Hoof),
            decal: 4,
            sweep: Some((direction, None)),
            ..HitEffects::new(vitals)
        };
        if power > 1. {
            effects.stun_chance = power - 1.;
            effects.stun = stun;
        }
        let impulse = strike.impulse(power);
        kicks.extend(
            contact(
                actor,
                strike,
                &room,
                &targets.props.as_readonly(),
                &targets.bodies.as_readonly(),
                targets.avoidance.teammates(id),
            )
            .into_iter()
            .map(move |target| Blow {
                kind: 2,
                audible: true,
                target,
                damage: power * damage,
                force,
                impulse,
                effects,
            }),
        );
    }
    let mut queued = kicks.into_iter().chain(events.blows.read().copied());
    while let Some(blow) = queued.next().or_else(|| {
        sweep.next(
            &room,
            Some(&out.journey),
            &targets.props.as_readonly(),
            &targets.bodies.as_readonly(),
            &targets.mounts.as_readonly(),
            &mut targets.avoidance,
            &mut out.fx,
        )
    }) {
        let owner = blow.effects.owner;
        let (entity, contact, direction, wound) = match blow.target {
            Impact::Creature {
                entity,
                contact,
                direction,
                wound,
            } => (entity, contact, direction, wound),
            Impact::Surface(at, material) => {
                out.contact(&blow, material, at);
                continue;
            }
            Impact::Switch(index, at) => {
                out.contact(&blow, room.objects[index].mat, at);
                out.loot.triggers.write(Trigger::Use(index, owner));
                continue;
            }
            Impact::Wall(cell, point) => {
                out.contact(&blow, room.tile(cell.x, cell.y).mat, point);
                out.walls.write(WallHit {
                    impulse: blow.impulse,
                    decal: blow.effects.decal,
                    audible: blow.audible,
                    cell,
                    damage: blow.force,
                    point: Some(point),
                });
                continue;
            }
            Impact::Container(entity, contact) => {
                if room.camp_base() {
                    continue;
                }
                let Ok(ContactTargetItem {
                    prop,
                    position,
                    health: Some(mut health),
                    ..
                }) = targets.props.get_mut(entity)
                else {
                    continue;
                };
                let index = prop.0;
                let obj = &mut room.objects[index];
                let result = obj.damage_container(&mut health, blow.force);
                if matches!(result, ContainerHit::Ignored) {
                    continue;
                }
                out.contact(&blow, obj.mat, contact);
                let ContainerHit::Broken = result else {
                    continue;
                };
                let mut player = Operator::for_loot(&mut players, owner);
                let mut silent;
                let focus = if *player.id == owner {
                    &mut *player.focus
                } else {
                    silent = Focus::default();
                    &mut silent
                };
                if let Some(event) = TrapTriggered::breach(index, obj, position.0) {
                    focus.notify("info/remineZhopa").at = Some(position.0);
                    commands.write_message(event);
                }
                loot::empty(
                    &mut room,
                    index,
                    position.0,
                    &mut commands,
                    loot::Opener {
                        stats: &player.stats,
                        bag: &player.inventory,
                        catalog: &targets.catalog,
                    },
                    (&mut out.loot, focus),
                    &mut out.journey,
                );
                out.loot
                    .triggers
                    .write_batch([Trigger::Use(index, owner), Trigger::Destroy(index, owner)]);
                continue;
            }
        };
        let data = &*targets.avoidance.data;
        // WClub.crash consumes one point per contact, more for a broken mine
        // or an armored surface. A shot can still land after its owner leaves.
        let training_room = room.practice();
        let wear = |player: Option<&mut events::OperatorItem>, points| {
            if blow.effects.weapon == Some(PlayerWeapon::Melee)
                && let Some(id) = blow.effects.source_gear
                && let Some(player) = player
            {
                player
                    .inventory
                    .wear(&targets.catalog, data, id, points, training_room);
            }
        };
        if !targets.avoidance.team().is_empty()
            && let Ok(mut target) = players.get_mut(entity)
        {
            // A direct hit can spend armor and penetration. It never enters
            // resident retaliation, pet targeting or faction propagation.
            let gear = health::Protection::equipped(&target.inventory, &targets.catalog, data);
            let hit = health::DirectHit::projectile(
                crate::creature::damage_roll(blow.damage),
                blow.kind,
                blow.effects,
            );
            let (result, number) = crate::creature::hit_player(
                (
                    target.id,
                    &mut target.actor,
                    &mut target.stats,
                    &mut target.inventory,
                    &mut target.focus,
                ),
                &gear,
                hit,
                (contact, direction, 0.),
                (now, &room, &mut commands),
            );
            gear.knockback(&mut target.actor, blow.impulse);
            sweep.resolve(result.armor, result.wound.amount(), target.stats.max_health);
            targets.avoidance.numbers.write(number);
            out.contact(&blow, result.projectile_material(), contact);
            wear(Operator::find(&mut players, owner).as_mut(), 1);
            continue;
        }
        let Some(effects) = blow.effects.for_unit(&room, data, blow.kind) else {
            continue;
        };
        // A resident swing can hit the companion of any player.
        if matches!(blow.effects.periodic, Some(Periodic::Rival))
            && let Ok(mut target) = targets.defenses.targets.get_mut(entity)
        {
            // A queued swing may outlive the pet's owner.
            if let Some(mut keeper) = Operator::find(&mut players, target.body.owner)
                && target.active(&room, (*keeper.id, &keeper.stats))
            {
                target.hurt(
                    &mut targets.defenses.commands,
                    &room,
                    &mut keeper.stats,
                    contact,
                    health::DirectHit::projectile(blow.damage, blow.kind, blow.effects),
                    blow.impulse / SPEED_UNIT,
                );
            }
            continue;
        }
        let mut attacker = Operator::find(&mut players, owner);
        let explosive_wear = |hp: &Health| if hp.alive() { 1 } else { 15 };
        if let Ok((_, mut hp, (charge, bird))) = targets.bodies.get_mut(entity) {
            if let Some(charge) = charge {
                if charge.hit_charge(&mut hp, blow.kind, || {
                    out.contact(&blow, 1, contact);
                    blow.damage
                }) {
                    sweep.resolve(0., blow.damage, charge.charge_hp(data, &targets.catalog));
                }
            } else if bird.is_some() && blow.damage > 0. {
                // UnitPhoenix.damage always flees. Its owner emits the
                // sparks and retires the perch without a kill reward.
                hp.0 = 0.;
            }
            wear(
                attacker.as_mut(),
                if charge.is_some_and(|c| !c.is_grenade()) {
                    explosive_wear(&hp)
                } else {
                    1
                },
            );
            continue;
        }
        let source = blow
            .effects
            .source(entity, contact, &room, &targets.props.as_readonly());
        let Ok(ContactTargetItem {
            prop,
            mut position,
            low,
            health: Some(mut health),
            remains,
            ..
        }) = targets.props.get_mut(entity)
        else {
            continue;
        };
        let index = prop.0;
        let obj = &room.objects[index];
        let Some((center, size)) =
            obj.impact_bounds((&position, low), Some(&health), remains.as_deref())
        else {
            continue;
        };
        let feet = center - Vec2::Y * size.y * 0.5;
        let postmortem = !health.alive();
        let direct = effects.direct();
        let Some(attack) = Attack::against(
            (obj, health.0),
            blow.kind,
            effects,
            data,
            &targets.avoidance.creatures,
        ) else {
            continue;
        };
        let species = attack.species;
        let spider = species.is_some_and(|s| s.stats.rig == crate::creature::Rig::Msp);
        if !spider && obj.kind != Kind::Mine {
            wear(
                attacker.as_mut(),
                if species.is_some_and(|s| s.stats.contact == 10) {
                    3
                } else {
                    1
                },
            );
        }
        let mut brain = targets.avoidance.actors.get_mut(entity).ok();
        let Some(mut amount) = attack.strength(blow.damage, brain.as_deref_mut()) else {
            continue;
        };
        let collapsing = brain.as_deref().is_some_and(Brain::collapsing);
        if collapsing && !direct {
            continue;
        }
        // UnitAlicorn.damage reacts before armor and hit-point loss.
        // Only a weapon can draw a counter. Environmental ticks cannot.
        if !postmortem
            && let Some(weapon) = effects.weapon
            && let Some(player) = &attacker
            && let Some(s) = species
            && s.stats.rig == crate::creature::Rig::Alicorn
            && let Some(brain) = brain.as_mut()
            && let Some(response) = brain.respond_to_ambush(
                &room,
                &player.actor,
                center,
                size,
                weapon == PlayerWeapon::Melee,
            )
        {
            use crate::creature::AmbushResponse;
            match response {
                AmbushResponse::Blast => {
                    let spec = &data.spells["sp_blast"];
                    // UnitAlicorn sets spellPower to two.
                    commands.trigger(spell::Repulsion::new(
                        feet,
                        Lifter::Resident(s.stats.faction_for(obj)),
                        spec,
                        2.,
                    ));
                    if !spec.sound.is_empty() {
                        commands.write_message(SpatialCue(Cue(spec.sound.clone(), 1.), feet));
                    }
                }
                AmbushResponse::Blink(destination) => {
                    if let Some(destination) = destination {
                        position.0 = destination;
                        for mut holder in &mut players {
                            if holder.focus.carried == Some(entity) {
                                holder.focus.drop_carried();
                            }
                        }
                        #[cfg(feature = "client")]
                        crate::creature::warp_effects(&mut commands, entity, center, destination);
                    }
                    sweep.resolve(0., 0., obj.full_health());
                    continue;
                }
            }
        }
        let (status, motion) = targets.training.get_mut(entity).unwrap_or_default();
        if let Some(status) = &status {
            amount = status.damage_taken(None, amount, blow.kind);
        }
        let mut mount = attack
            .fixture
            .and_then(|_| targets.mounts.get_mut(entity).ok());
        let wound = wound.or_else(|| {
            attack.roll(
                (amount, direction),
                // The collapse owns the live defenses and death timer.
                // Use the ordinary passive target roll for follow-up hits.
                brain.as_deref_mut().filter(|_| !collapsing),
                mount.as_deref_mut(),
                attacker.as_ref().map(|p| &*p.stats),
            )
        });
        if obj.device.is_some() && !obj.enabled && wound.is_some() {
            continue;
        }
        let (armor, amount) = Wound::penetration(wound);
        sweep.resolve(armor, amount, obj.full_health());
        let Some(wound) = wound else { continue };
        if attack.living()
            && wound.before_armor > 0.
            && CombatNumber::show_damage(blow.kind, amount)
        {
            targets
                .avoidance
                .numbers
                .write(wound.number(entity, contact, now));
        }
        // A collapsing boss only contributes to penetration and damage numbers.
        if collapsing {
            continue;
        }
        let mut victim = Victim {
            health: &mut health,
            brain: brain.as_deref_mut(),
            mount: mount.as_deref_mut(),
            remains: remains.map(Mut::into_inner),
            training: status.map(Mut::into_inner),
        };
        let threat = attack.threat(wound, (index, center), source, victim.brain.as_deref());
        if attack.living() {
            if let Some(event) = threat.witnessed() {
                commands.trigger(event);
            }
            if threat.alert && effects.credits_player() && room.encounter_boss(index) {
                out.journey.spotted(effects.owner, None);
            }
            if effects.weapon == Some(PlayerWeapon::Hoof)
                && (victim.mount.is_none() || wound.before_armor > 0.)
                && let Some(player) = &attacker
                && let Ok(mut senses) = targets.senses.get_mut(player.entity)
            {
                senses.hoof_hits.push(entity);
            }
            // Reflect the final weapon hit, including criticals. Internal damage
            // cannot trigger another hit.
            if amount > 0.
                && effects.weapon.is_some()
                && !room.protects_player()
                && let Some(player) = &attacker
                && let reflect = player.stats.bonuses.value("relat", 0.)
                && reflect > 0.
            {
                let reflected = amount * reflect;
                let at = player.actor.center(&room);
                let entity = player.entity;
                commands.queue(move |world: &mut World| {
                    if !world.resource::<StoryState>().controls(owner)
                        && let Some(mut stats) = world.get_mut::<Vitals>(entity)
                        && stats.active()
                    {
                        let hit = stats.internal_hit(reflected);
                        hit.report(world, entity, at, now);
                    }
                });
            }
        }
        if obj.mechanical_trap() {
            out.contact(&blow, obj.mat, contact);
        } else if obj.kind == Kind::Training {
            out.contact(&blow, hit_material(obj.mat, amount <= 0.), contact);
        } else if obj.is_turret() {
            if amount > 0. {
                out.contact(&blow, 1, contact);
            }
        } else {
            let warded = victim.brain.as_deref().is_some_and(Brain::warded);
            if let Some(sample) = effects.contact_sound() {
                sound_at(&mut out.loot.spatial, contact, sample, 1.);
            } else {
                out.contact(
                    &blow,
                    hit_material(obj.mat, warded || amount <= 0.),
                    contact,
                );
            }
            // Only an active boss has a scripted collapse. Its death
            // retains the source even though the wound is deferred.
            if !postmortem
                && let Some(brain) = &mut victim.brain
                && brain.defer_collapse(&mut commands, *victim.health, amount, center)
            {
                brain.killed_by_rival = effects.by_rival();
                brain.reward_owner = effects.owner;
                continue;
            }
        }
        let pending = victim.pending_reward(owner);
        let (death, label) = attack.apply(victim, wound, threat, (center, direction, blow.impulse));
        if obj.mechanical_trap() {
            if obj.kind == Kind::Mine {
                wear(attacker.as_mut(), explosive_wear(&health));
            } else if !health.alive() {
                for mut player in &mut players {
                    player.focus.forget(entity);
                }
                if obj.kind == Kind::Snare {
                    hazards::destroy(&mut commands, entity, &mut room.objects[index], center);
                }
            }
            continue;
        }
        if obj.kind == Kind::Training {
            if direct
                && blow.impulse != Vec2::ZERO
                && let Some((_, mut velocity, mut spin, rotation, com, inertia)) = motion
            {
                let delta = blow.impulse * ((0.8 + fastrand::f32() * 0.4) / obj.mass).min(3.);
                velocity.0 += delta;
                spin.0 += boxes::spin_impulse(
                    contact - center,
                    *rotation,
                    com,
                    inertia,
                    delta * obj.mass,
                );
            }
        } else if !obj.is_turret() {
            if spider {
                wear(attacker.as_mut(), explosive_wear(&health));
            }
            #[cfg(feature = "client")]
            out.bursts
                .write(wound.burst((entity, center, size), (contact, direction), death));
        }
        if let Some(key) = label {
            targets
                .avoidance
                .numbers
                .write(CombatNumber::status(entity, key, center, now));
        }
        let Some(death) = death else { continue };
        let mut recipient = effects.owner;
        let feet = if obj.is_turret() {
            for sample in death.cause.sounds(None, false) {
                sound_at(&mut out.loot.spatial, center, sample, 1.);
            }
            let obj = &mut room.objects[index];
            obj.hp = 0.;
            let feet = center - Vec2::Y * obj.size[1] * 0.5;
            if !obj.severed() {
                let target = mount.as_deref().and_then(|mount| mount.tracked_player());
                out.journey.enemy_died(target.unwrap_or(effects.owner));
            }
            let player = Operator::for_loot(&mut players, recipient);
            out.loot.rolls.actor(
                &mut commands,
                (&room, data),
                index,
                feet,
                &player.stats,
                &mut out.journey,
            );
            feet
        } else {
            for sound in death.cause.sounds(species, postmortem) {
                sound_at(&mut out.loot.spatial, feet, sound, 1.);
            }
            if postmortem {
                commands.entity(entity).remove::<Remains>();
                let Some(owner) = pending else { continue };
                recipient = owner;
            } else if let (Some(species), Some(brain)) = (species, brain)
                && death.finish(
                    &mut commands,
                    entity,
                    (center, feet),
                    (obj, species),
                    brain.into_inner(),
                    (data, &targets.catalog),
                )
            {
                continue;
            }
            feet
        };
        out.loot.triggers.write(Trigger::award_defeat(
            &mut commands,
            index,
            &room.objects[index],
            recipient,
            Some(feet),
            effects.source_gear,
        ));
    }
}

#[cfg(test)]
fn challenge_actor(id: &str) -> Object {
    let camp = crate::content::test_land("rbl");
    camp.rooms
        .into_values()
        .flat_map(|r| r.objects)
        .find(|o| o.id == id)
        .unwrap()
}

#[cfg(test)]
#[path = "../../tests/unit/play/strike.rs"]
mod tests;
