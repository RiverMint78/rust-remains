//! Target selection shares a read-only snapshot per decision pulse. An
//! observer still uses its own scan frequency, facing, range and line of sight.
use super::*;

use crate::room::Object;
use avian2d::prelude::Rotation;
use bevy::ecs::entity::EntityIndexMap;

impl Observer {
    /// An attacker and an existing lock each identify at most one actor.
    /// Only a fresh search needs to compare distances across the whole room.
    pub(super) fn select<K>(
        self,
        room: &Room,
        preferred: Option<Offender>,
        current: Option<Offender>,
        player_distance: Option<f32>,
        lookup: impl Fn(Offender) -> Option<(K, ResidentMark)>,
        candidates: impl IntoIterator<Item = (K, ResidentMark)>,
    ) -> Option<(K, ResidentMark)> {
        if self.delay != 0 || self.vision <= 0. {
            return None;
        }
        for (who, facing) in [(preferred, None), (current, self.facing)] {
            let Some(who) = who else { continue };
            if matches!(who, Offender::Player(_)) {
                if player_distance.is_some() {
                    return None;
                }
            } else if let Some((id, mark)) = lookup(who)
                && visible(room, self.eye, mark.center, facing, self.vision)
            {
                return Some((id, mark));
            }
        }
        let mut best = None;
        let mut limit = player_distance.map(|d| (d, usize::MAX));
        for (id, target) in candidates {
            let rank = (self.eye.distance_squared(target.center), target.index);
            if limit.is_none_or(|key| rank < key)
                && visible(room, self.eye, target.center, self.facing, self.vision)
            {
                best = Some((id, target));
                limit = Some(rank);
            }
        }
        best
    }
}

#[derive(Clone, Copy)]
pub(super) enum MeleeTarget {
    Body(Rect),
    Player(Rect),
    Detached {
        index: usize,
        center: Vec2,
        rotation: Rotation,
    },
}

impl MeleeTarget {
    pub(super) fn bounds(self, room: &Room) -> Rect {
        match self {
            Self::Body(rect) | Self::Player(rect) => rect,
            Self::Detached {
                index,
                center,
                rotation,
            } => {
                let bounds = room.objects[index].body_bounds(rotation);
                Rect::from_corners(center + bounds.min, center + bounds.max)
            }
        }
    }

    pub(super) fn contact(self, room: &Room, from: Vec2, to: Vec2) -> Option<Vec2> {
        match self {
            Self::Body(rect) | Self::Player(rect) => rect.contains(to).then_some(to),
            Self::Detached {
                index,
                center,
                rotation,
            } => room.objects[index].outline_contact(center, rotation, from, to),
        }
    }
}

#[derive(Resource, Default)]
pub(super) struct Population {
    pub(super) phase: f32,
    pub(super) grenades: Vec<Vec2>,
    pub(super) players: Vec<(Entity, MeleeTarget)>,
    members: EntityIndexMap<ResidentMark>,
    groups: Vec<Group>,
    fallen: Vec<(Entity, MeleeTarget)>,
    residents: Vec<Option<(Entity, u32, Group)>>,
    pub(super) surfaces: Vec<SlimeSurface>,
    pub(super) rotors: Vec<(usize, Vec2, f32)>,
    observer: Option<Entity>,
    boss: bool,
    preferred: Option<Offender>,
    current: Option<Offender>,
}

impl ResidentMark {
    pub(crate) fn at(index: usize, obj: &Object, center: Vec2) -> Option<Self> {
        Some(Self {
            index,
            generation: obj.generation(),
            center,
            half: Vec2::from(obj.size) * 0.5,
            group: Group::of(obj)?,
            vx: 0.,
        })
    }

    /// Use the same stance for aiming and passive contact, even between rooms.
    pub(crate) fn track(
        mut self,
        brain: &Brain,
        stats: &Stats,
        surfaces: &mut Vec<SlimeSurface>,
    ) -> Self {
        let size = self.half * 2.;
        let feet = Brain::feet_at(self.center, size);
        self.half = brain.stance_size(stats, size) * 0.5;
        self.center = feet + Vec2::Y * self.half.y;
        self.vx = brain.velocity.x;
        surfaces.extend(SlimeSurface::of(self, brain, stats));
        self
    }

    // Companions enter the ordinary attack list only after drawing a response.
    fn attackable_by(self, group: Group, personal: bool) -> bool {
        (self.group != Group::Companions || personal) && group.can_attack(self.group, personal)
    }

    fn offender(self, entity: Entity) -> Offender {
        if self.index == usize::MAX {
            Offender::Companion(entity)
        } else {
            self.resident()
        }
    }
}

// UnitSlime.control treats the body as a hazard, without acquiring a
// target. The surface and every recipient share one position snapshot.
#[derive(Clone, Copy)]
pub(crate) struct SlimeSurface {
    source: Offender,
    center: Vec2,
    half: Vec2,
    damage: f32,
    kind: u8,
}

impl SlimeSurface {
    fn of(mark: ResidentMark, brain: &Brain, stats: &Stats) -> Option<Self> {
        (stats.slime && brain.can_make_contact(stats)).then(|| Self {
            source: mark.resident(),
            center: mark.center,
            half: mark.half,
            damage: stats.damage * brain.level.contact(),
            kind: stats.contact,
        })
    }

    pub(crate) fn touch(
        surfaces: &[Self],
        brain: &Brain,
        stats: &Stats,
        group: Group,
        center: Vec2,
        half: Vec2,
    ) -> Option<Self> {
        // Small animals that ignore ordinary pressure plates still touch
        // the surface. A fully resisted element must not claim immunity.
        if surfaces.is_empty()
            || stats.slime
            || stats.acttrap == 0
            || group == Group::Residents
            || !brain.accepts_box()
        {
            return None;
        }
        surfaces.iter().copied().find(|s| {
            (center - s.center).abs().cmple(half + s.half).all()
                && brain.damage_taken(stats, 1., s.kind) > 0.
        })
    }

    fn effects(self) -> crate::play::HitEffects {
        let mut effects = crate::play::HitEffects::plain().slime_contact(self.source);
        let (kind, power) = match self.kind {
            10 => (Affliction::Chemburn, self.damage / 5.),
            11 => (Affliction::Freezing, 0.),
            _ => return effects, // Pink slime deals direct damage only.
        };
        effects.affliction = Some(crate::play::Infliction {
            kind,
            chance: 1.,
            power,
        });
        effects
    }

    pub(crate) fn round(self, center: Vec2) -> ResidentRound {
        ResidentRound {
            wound: None,
            damage: self.damage * (0.8 + fastrand::f32() * 0.4),
            kind: self.kind,
            effects: self.effects(),
            direction: (center - self.center).normalize_or_zero(),
            knock: 0.,
        }
    }

    pub(super) fn hit(self, commands: &mut Commands, entity: Entity, center: Vec2, half: Vec2) {
        let round = self.round(center);
        crate::play::support_impact(
            commands,
            entity,
            self.center.clamp(center - half, center + half),
            round.direction,
            (round.damage, round.kind),
            round.knock,
            round.effects,
        );
    }
}

#[derive(bevy::ecs::query::QueryData)]
pub(super) struct SeenUnit {
    entity: Entity,
    prop: &'static Prop,
    pos: &'static Position,
    pub(super) health: &'static Health,
    brain: &'static Brain,
    remains: Option<&'static Remains>,
    emerging: Has<Emergence>,
}

pub(super) type Units<'w, 's> = Query<'w, 's, SeenUnit, With<Resistance>>;

pub(super) type Mounts<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Prop,
        &'static Position,
        &'static Health,
        Option<&'static Rotation>,
    ),
    (With<Turret>, Without<Brain>),
>;

impl Population {
    pub(super) fn tick(&mut self, dt: f32) -> bool {
        self.phase += dt * REFERENCE_HZ;
        if self.phase < 1. {
            return false;
        }
        self.phase -= 1.;
        true
    }

    pub fn collect(&mut self, room: &Room, data: &CreatureData, units: &Units, mounts: &Mounts) {
        self.members.clear();
        self.groups.clear();
        self.fallen.clear();
        self.residents.clear();
        self.surfaces.clear();
        self.rotors.clear();
        for unit in units {
            let obj = &room.objects[unit.prop.0];
            if !obj.combat_target() || unit.emerging {
                continue;
            }
            // Unit.die clears the faction. A body can intercept a swing
            // from either side but never becomes an AI target.
            if !unit.health.alive() {
                if let Some(body) = unit.remains.filter(|r| r.intact()) {
                    self.fallen
                        .push((unit.entity, MeleeTarget::Body(body.shot_bounds(unit.pos.0))));
                }
                continue;
            }
            let Some(mark) = ResidentMark::at(unit.prop.0, obj, unit.pos.0) else {
                continue;
            };
            if !unit.brain.opponent_visible() {
                self.index_resident(mark.index, unit.entity, mark.generation, mark.group);
                continue;
            }
            let stats = &data.entries[&obj.id].stats;
            if stats.rig == Rig::Vortex {
                self.rotors.push((mark.index, mark.center, obj.size[0]));
            }
            let mark = mark.track(unit.brain, stats, &mut self.surfaces);
            self.add_resident(unit.entity, mark);
        }
        for (entity, prop, pos, hp, rotation) in mounts {
            let obj = &room.objects[prop.0];
            if !obj.combat_target() || !hp.alive() {
                continue;
            }
            if let Some(mark) = ResidentMark::at(prop.0, obj, pos.0) {
                self.add_resident(entity, mark);
            } else if obj.severed() {
                self.fallen.push((
                    entity,
                    MeleeTarget::Detached {
                        index: prop.0,
                        center: pos.0,
                        rotation: rotation.copied().unwrap_or_default(),
                    },
                ));
            }
        }
    }

    // Hiding removes a target from sight, not from the room. Keep the slot
    // and generation even while it has no visible aim point.
    fn index_resident(&mut self, slot: usize, id: Entity, generation: u32, group: Group) {
        if self.residents.len() <= slot {
            self.residents.resize(slot + 1, None);
        }
        self.residents[slot] = Some((id, generation, group));
    }

    fn add_resident(&mut self, entity: Entity, mark: ResidentMark) {
        self.index_resident(mark.index, entity, mark.generation, mark.group);
        if mark.group != Group::Companions && !self.groups.contains(&mark.group) {
            self.groups.push(mark.group);
        }
        self.members.insert(entity, mark);
    }

    fn identify(&self, who: Offender) -> Option<(Entity, Group)> {
        match who {
            Offender::Player(_) => None,
            Offender::Companion(id) => Some((id, self.get(id)?.group)),
            Offender::Resident(slot, generation) => {
                let &(entity, current, group) = self.residents.get(slot)?.as_ref()?;
                (current == generation).then_some((entity, group))
            }
        }
    }

    pub(super) fn visible_actor(&self, who: Offender) -> Option<(Entity, ResidentMark)> {
        let id = match who {
            Offender::Companion(id) => id,
            _ => self.identify(who)?.0,
        };
        Some((id, self.get(id)?))
    }

    pub(super) fn add_companion(&mut self, (entity, center, half): (Entity, Vec2, Vec2)) {
        self.members.insert(
            entity,
            ResidentMark {
                center,
                half,
                index: usize::MAX,
                generation: 0,
                group: Group::Companions,
                vx: 0.,
            },
        );
    }

    pub fn get(&self, entity: Entity) -> Option<ResidentMark> {
        self.members.get(&entity).copied()
    }

    pub(super) fn melee_targets(
        &self,
        group: Group,
        locked: Option<Entity>,
    ) -> impl Iterator<Item = (Entity, MeleeTarget)> + '_ {
        let players = self
            .players
            .iter()
            .copied()
            .filter(move |_| group.rival(Group::Player));
        let members = self.members.iter().filter_map(move |(&id, mark)| {
            mark.attackable_by(group, Some(id) == locked).then(|| {
                let rect = Rect::from_center_half_size(mark.center, mark.half);
                (id, MeleeTarget::Body(rect))
            })
        });
        players.chain(members).chain(self.fallen.iter().copied())
    }

    pub fn observe(&mut self, entity: Entity, group: Group, brain: &mut Brain) {
        self.observer = Some(entity);
        // On a revisit only the room slot survives. Recheck sight on the
        // next decision instead of treating the old aim as a player lock.
        brain.inactive.closing = false;
        let current = if let Some(who) = brain.inactive.local_target.take() {
            brain.decision = 2;
            brain.rival = self.visible_actor(who).and_then(|(id, mark)| {
                group
                    .can_attack(mark.group, brain.hostility.hostile_to(who))
                    .then_some(id)
            });
            brain.rival.map(|_| who)
        } else {
            brain.rival.and_then(|id| match self.get(id) {
                Some(mark) if group.can_attack(mark.group, true) => Some(mark.offender(id)),
                _ => {
                    brain.clear_rival();
                    None
                }
            })
        };
        brain.hostility.actors.retain(|&who| {
            matches!(who, Offender::Player(_))
                || self
                    .identify(who)
                    .is_some_and(|(_, side)| !group.allied(side))
        });
        if brain
            .retaliation
            .is_some_and(|(who, _)| !brain.hostility.hostile_to(who))
        {
            brain.retaliation = None;
        }
        self.current = current.or_else(|| brain.tracked_player().map(Offender::Player));
        self.preferred = brain.retaliation_step();
    }

    fn pacified(&self, brain: &Brain, id: PlayerId, senses: &Senses) -> bool {
        !self.boss && senses.pacifies(brain.hostility.player(id))
    }

    // A creature can turn to check its attacker even when facing away.
    fn player_observer(&self, mut observer: Observer, id: PlayerId) -> Observer {
        if self.preferred == Some(Offender::Player(id)) {
            observer.facing = None;
        }
        observer
    }

    // Only a live enemy chooses a player, and only on a decision pulse.
    // Between pulses keep that identity even if the players change order.
    pub(super) fn choose(
        &mut self,
        brain: &mut Brain,
        (entity, group): (Entity, Group),
        players: &mut [AvatarItem],
        boss: bool,
        scan: Option<(&Room, Observer)>,
        companion_owner: impl Fn(Entity) -> Option<PlayerId>,
    ) -> (usize, Relation) {
        self.boss = boss;
        if scan.is_some() {
            self.observe(entity, group, brain);
        }
        let mut relation = group.relation(Group::Player);
        let index = match (relation, scan) {
            (Relation::Rival, Some((room, observer))) => {
                self.select_player(brain, room, observer, players, companion_owner)
            }
            (Relation::Rival, None) => players
                .iter()
                .position(|p| *p.id == brain.quarry)
                .unwrap_or(0),
            _ => 0,
        };
        let target = &mut players[index];
        target.senses.observer = Some(entity);
        if relation != Relation::Rival {
            return (index, relation);
        }
        let switched = scan.is_some() && (brain.quarry != *target.id || !target.vitals.active());
        if scan.is_some() {
            brain.quarry = *target.id;
        }
        // A truce clears this observer's meter even when another player wins the scan.
        for (i, player) in players.iter_mut().enumerate() {
            if self.pacified(brain, *player.id, &player.senses) {
                player.senses.suspicion.remove(&Some(entity));
                if i == index {
                    relation = Relation::Neutral;
                }
            }
        }
        // A pet target belongs to its owner, just like the last known player position.
        if (switched || relation == Relation::Neutral)
            && (brain.remembers_player() || brain.aimed_at_pet)
        {
            brain.lose_departed_player();
            brain.aimed_at_pet = false;
            if relation == Relation::Neutral && matches!(brain.mode, Mode::Strike | Mode::Spray) {
                brain.mode = Mode::Idle;
            }
        }
        (index, relation)
    }

    // A visible attacker wins over a visible lock, followed by other
    // sights, noises and old tracks. No lock is granted by ranking alone.
    fn select_player(
        &self,
        brain: &Brain,
        room: &Room,
        observer: Observer,
        players: &[AvatarItem],
        companion_owner: impl Fn(Entity) -> Option<PlayerId>,
    ) -> usize {
        if players.len() == 1 {
            return 0;
        }
        // A ghoul pulls the same body throughout an active cast.
        if let Some(power) = &brain.power
            && let Some(held) = players
                .iter()
                .position(|p| p.vitals.active() && power.pulling(p.entity))
        {
            return held;
        }
        if let Some(Offender::Companion(id)) = self.preferred.or(self.current)
            && let Some(owner) = companion_owner(id)
            && let Some(index) = players
                .iter()
                .position(|p| *p.id == owner && p.vitals.active())
        {
            return index;
        }
        let rank = |p: &AvatarItem| {
            let id = *p.id;
            let scan = p.senses.preview_scan(
                room,
                &p.player,
                &p.vitals.bonuses,
                self.player_observer(observer, id),
                self.observer,
            );
            let priority = match scan.signal {
                Detection::Seen if self.preferred == Some(Offender::Player(id)) => 0,
                Detection::Seen if brain.tracked_player() == Some(id) => 1,
                Detection::Seen => 2,
                Detection::Heard => 3,
                Detection::None if brain.quarry == id && brain.remembers_player() => 4,
                Detection::None => 5,
            };
            let suspicion = std::cmp::Reverse(scan.strength.to_bits());
            let distance = observer
                .eye
                .distance_squared(player_target(room, &p.player));
            (
                !p.vitals.active(),
                self.pacified(brain, id, &p.senses),
                priority,
                suspicion,
                distance.to_bits(),
                id,
            )
        };
        players
            .iter()
            .enumerate()
            .min_by_key(|(_, p)| rank(p))
            .unwrap()
            .0
    }

    pub(super) fn has_rival(&self, group: Group, brain: &Brain) -> bool {
        brain.rival.is_some()
            || brain
                .hostility
                .actors
                .iter()
                .any(|who| !matches!(who, Offender::Player(_)))
            || self.groups.iter().any(|&other| group.rival(other))
    }

    fn nearest(
        &self,
        room: &Room,
        group: Group,
        observer: Observer,
        brain: &Brain,
        player_distance: Option<f32>,
    ) -> Option<(Entity, ResidentMark)> {
        // A pack hunting the player need not scan all of its own members.
        // Personal grudges and locked targets still use the full sight test.
        if !self.has_rival(group, brain) {
            return None;
        }
        let eligible = |&(id, target): &(Entity, ResidentMark)| {
            let personal =
                Some(id) == brain.rival || brain.hostility.hostile_to(target.offender(id));
            Some(id) != self.observer && target.attackable_by(group, personal)
        };
        let available =
            |who: &Offender| !matches!(who, Offender::Player(id) if *id != brain.quarry);
        observer.select(
            room,
            self.preferred.filter(available),
            self.current.filter(available),
            player_distance,
            |who| self.visible_actor(who).filter(eligible),
            self.members
                .iter()
                .map(|(&id, &mark)| (id, mark))
                .filter(eligible),
        )
    }
}

pub(super) fn visible(
    room: &Room,
    eye: Vec2,
    point: Vec2,
    facing: Option<f32>,
    vision: f32,
) -> bool {
    let d = point - eye;
    let distance = d.length_squared();
    let range = (1500. / TILE) * room.sight.range * vision;
    vision > 0.
        && distance <= range * range
        && (distance <= REACH * REACH || facing.is_none_or(|f| d.x * f >= 0.))
        && room.line_open(eye, point)
}

pub(super) struct Sighting {
    pub(super) center: Option<Vec2>,
    pub(super) contact: Detection,
    pub(super) alert: bool,
}

impl Brain {
    /// Swarms and walkers use the centre directly. Nests need only the signal.
    pub(super) fn locate(&mut self, stats: &Stats, body: &Body, view: &mut Perception) -> Sighting {
        let observer = body.observer(stats, self.facing, self.level, self.notice_delay);
        self.scan(stats, body, observer, view)
    }

    fn scan(
        &mut self,
        stats: &Stats,
        body: &Body,
        observer: Observer,
        view: &mut Perception,
    ) -> Sighting {
        let group = stats.current_group(self.allegiance);
        view.acquire(
            self,
            body.room,
            observer,
            group,
            stats.combat_track.as_ref(),
        )
    }

    /// Unit.setCel aims ahead of the player but at the centre of another unit.
    pub(super) fn scan_target(
        &mut self,
        stats: &Stats,
        body: &Body,
        observer: Observer,
        view: &mut Perception,
    ) -> (Detection, bool) {
        let sight = self.scan(stats, body, observer, view);
        if let Some(center) = sight.center {
            self.target = if self.rival.is_some() {
                center
            } else {
                player_target(body.room, view.player)
            };
        }
        (sight.contact, sight.alert)
    }
}

impl Perception<'_> {
    /// Only a confirmed player lock affects the room, score and stealth.
    /// A loud noise can alert the controller without giving it a target.
    fn acquire(
        &mut self,
        brain: &mut Brain,
        room: &Room,
        observer: Observer,
        group: Group,
        track: Option<&CombatTrack>,
    ) -> Sighting {
        let (contact, alert) = if group.rival(Group::Player)
            && !self.population.pacified(brain, brain.quarry, self.senses)
        {
            self.senses.find_target(
                room,
                self.player,
                self.bonuses,
                self.population.player_observer(observer, brain.quarry),
            )
        } else {
            (Detection::None, false)
        };
        let center = (contact == Detection::Seen).then(|| self.player.center(room));
        let other = self.population.nearest(
            room,
            group,
            observer,
            brain,
            center.map(|point| observer.eye.distance_squared(point)),
        );
        brain.rival = other.map(|(entity, _)| entity);
        brain.tracking = other.is_some() || center.is_some();
        if let Some((_, other)) = other {
            return Sighting {
                center: Some(other.center),
                contact: Detection::Seen,
                alert: true,
            };
        }
        if center.is_some() {
            self.journey.spotted(brain.quarry, track);
        }
        Sighting {
            center,
            contact,
            alert,
        }
    }
}

impl Brain {
    pub(crate) fn opponent_visible(&self) -> bool {
        self.visible_for_targeting() && self.field.is_none() && !self.veil.slime()
    }

    // An impact is a reason to look, never a confirmed sighting. Keep the
    // first attacker for one normal memory interval during crossfire.
    pub(crate) fn register_hit(&mut self, who: Option<Offender>, center: Vec2, incoming: Vec2) {
        self.notice_delay = 0;
        if let Some(who) = who {
            self.hostility.remember(who, true);
            if self.retaliation.is_some_and(|(current, _)| current != who) {
                return;
            }
            if self.retaliation.is_none() {
                self.retaliation = Some((who, MEMORY));
            }
        }
        if self.tracking
            || self.guard.attacking()
            || matches!(self.mode, Mode::Strike | Mode::Spray)
        {
            return;
        }
        if let Some(direction) = incoming.try_normalize() {
            self.target = center - direction * REACH;
            if direction.x != 0. {
                self.facing = -direction.x.signum();
            }
        }
        self.decision = 2;
    }

    pub(crate) fn provoke_player(&mut self, owner: PlayerId) {
        self.register_hit(Some(Offender::Player(owner)), Vec2::ZERO, Vec2::ZERO);
    }

    pub(super) fn retaliation_step(&mut self) -> Option<Offender> {
        let (who, left) = self.retaliation?;
        self.retaliation = (left > 1).then(|| (who, left - 1));
        Some(who)
    }

    pub(crate) fn clear_rival(&mut self) {
        if self.rival.take().is_some() {
            self.tracking = false;
            self.memory = 0;
            self.decision = 0;
            self.combat.interrupt_search();
        }
    }

    pub(super) fn hit_rival(
        &mut self,
        source: Offender,
        (victim, target): (Entity, ResidentMark),
        stats: &Stats,
        obj: &crate::room::Object,
        body: &Body,
        pip: &PipData,
        commands: &mut Commands,
    ) -> bool {
        let center = body.center();
        let d = target.center - center;
        if !d.abs().cmple(target.half + body.size * 0.5).all()
            || !body.room.line_open(center, target.center)
        {
            return false;
        }
        let (damage, kind) = self.body_attack(stats, obj.actor.as_ref(), pip);
        let factor = self.contact_force(stats, Contact::Body, target.vx);
        let dir = d.normalize_or_zero();
        let point = center.clamp(target.center - target.half, target.center + target.half);
        crate::play::support_impact(
            commands,
            victim,
            point,
            dir,
            (damage * factor, kind),
            0.,
            crate::play::HitEffects::plain().rival_contact(source),
        );
        self.after_body_contact(stats.rig);
        true
    }
}

#[cfg(test)]
#[path = "../../tests/unit/creature/opponents.rs"]
mod tests;
