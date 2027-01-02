//! The authored region is the baseline. Location.saveObjs keys state by
//! object code, including repeated instances of the same kind of container.
use super::{CampaignState, Journey, ResidentsAtRest, RoomState, Shared};
use crate::play::save::recovery;
use crate::play::{ActiveProp, spawn_room_props};
use crate::room::BodyPlacement;
use crate::{
    catalog::Catalog,
    motor::Player,
    pip_data::PipData,
    play::{
        ActivePropItem, Drop, PlayerId, Trigger,
        loot::DropSave,
        vision::{Exploration, Vision},
    },
    room::{
        ActorSpec, Brood, ContainerPool, FailedAttempts, GridPower, Kind, Lock, LootOrigin,
        LootSpec, Object, Region, Room, RoomKey, Trap,
    },
};
use bevy::prelude::{Vec2, World};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct JourneySave {
    pub(crate) region: String,
    pub(in crate::play) checkpoint: Option<(String, String)>,
    pub(in crate::play) triggers: BTreeSet<String>,
    loot_level: u32,
    scaled_level: Option<u32>,
    rooms: Vec<RoomChange>,
    /// Trial interiors and rooms with only transient changes never enter
    /// the file, even when a parked land is serialized directly.
    #[serde(skip)]
    session_rooms: Arc<Vec<RoomChange>>,
    #[serde(skip)]
    pits: BTreeSet<(RoomKey, String)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RoomChange {
    name: String,
    power: Option<GridPower>,
    objects: Vec<ObjectChange>,
    drops: Vec<DropSave>,
    pending: Vec<(Signal, String)>,
    #[serde(skip)]
    trial_closed: Option<bool>,
    #[serde(skip)]
    visit: Option<Arc<RoomMemory>>,
}

impl RoomChange {
    fn has_progress(&self) -> bool {
        self.power.is_some()
            || !self.objects.is_empty()
            || !self.drops.is_empty()
            || !self.pending.is_empty()
    }
}

// Damage and loot are committed immediately offscreen. The remaining links
// execute in order on entry, even if the land was parked or saved in between.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
enum Signal {
    Use,
    Destroy,
}

impl Signal {
    fn capture(event: &Trigger, base: &Room) -> Option<(Self, String)> {
        let (signal, index) = match *event {
            Trigger::Use(i, _) => (Self::Use, i),
            Trigger::Destroy(i, _) => (Self::Destroy, i),
            _ => return None,
        };
        // Summons and visiting units have no authored links in this room.
        let obj = base.objects.get(index)?;
        signal.linked(obj).then(|| (signal, obj.code.clone()))
    }

    fn linked(self, obj: &Object) -> bool {
        match self {
            Self::Use => {
                obj.impact.is_some()
                    || obj.signals_group()
                    || obj.kind == Kind::Container
                        && (!obj.script.is_empty()
                            || !obj.actions.is_empty()
                            || obj.link.is_some()
                            || obj.device.is_some()
                            || !obj.all_action.is_empty())
            }
            Self::Destroy => {
                !obj.on_die.is_empty()
                    || obj.terrain.is_some()
                    || !obj.barriers().is_empty()
                    || obj.kind == Kind::Creature && !obj.script.is_empty()
                    || obj
                        .actor
                        .as_ref()
                        .is_some_and(|actor| !actor.dialogue.is_empty())
            }
        }
    }
}

/// A parked visit keeps the matching geometry in this session only.
#[derive(Debug, Clone, Default)]
struct RoomMemory {
    exploration: Option<Exploration>,
    damage: Vec<(usize, f32)>,
    bodies: Vec<(usize, PropState)>,
}

impl RoomMemory {
    fn restore(self, room: &mut Room) -> Option<Exploration> {
        for (index, state) in self.bodies {
            let obj = &mut room.objects[index];
            obj.remember_position(state.center);
            obj.angle = state.angle;
            obj.raised_rank = state.raised_rank;
            obj.remember_health(state.hp);
        }
        for (index, hp) in self.damage {
            if hp == 0. {
                room.open_breach(index);
            } else {
                room.tiles[index].hp = hp;
            }
        }
        self.exploration
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ObjectChange {
    code: String,
    outcome: Outcome,
    at_stop: bool,
    brood: Option<Brood>,
    state: Option<Interaction>,
    lock: Option<SavedLock>,
}

/// Permanent changes to a placement. A severed mount becomes a loose body.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Outcome {
    Intact,
    Destroyed,
    Lost,
    Detached {
        center: [f32; 2],
        angle: f32,
        barrel_angle: f32,
    },
    Fired(u32),
}

impl Outcome {
    fn detached(obj: &Object, live: PropState) -> Option<Self> {
        (obj.severed() && !obj.absent_body()).then(|| Self::Detached {
            center: live.center,
            angle: live.angle,
            barrel_angle: obj.barrel_angle(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Interaction {
    enabled: bool,
    interactive: bool,
    flags: u8,
    opened: bool,
    broken: bool,
    empty: bool,
    disarm_failures: FailedAttempts,
}

const SIGN: u8 = 1;
const REVEALED: u8 = 2;
const REARMED: u8 = 4;
const SLEEP: u8 = 8;
const ALLY: u8 = 16;
const RELEASED: u8 = 32;

// The flags after SIGN are specific to the object type. Containers and
// terminals never share turret AI state. A randomly placed trap can roll zero.
const TRAP_RANK: u8 = 0b0011_1000;
const CLEARED: u8 = 0b0100_0000;
const SIGNAL: u8 = 0b1000_0000;
impl Trap {
    pub(in crate::play) fn import_rank(&mut self, level: u8) {
        let rank = level.min(Self::MAX_LEVEL);
        let alarm = self.alarm || self.alarm_chance == 1.;
        let flags = (rank << TRAP_RANK.trailing_zeros()) | (u8::from(alarm) * SIGNAL);
        // Flash stores the raw roll before capping. Out-of-range rolls from
        // another layout must not make an otherwise readable save invalid.
        let _ = self.restore(flags);
    }

    fn flags(&self) -> u8 {
        if self.initial == 0 {
            return 0;
        }
        (self.initial << TRAP_RANK.trailing_zeros())
            | (u8::from(!self.active()) * CLEARED)
            | (u8::from(self.alarm) * SIGNAL)
    }

    fn restore(&mut self, flags: u8) -> Result<(), &'static str> {
        let initial = (flags & TRAP_RANK) >> TRAP_RANK.trailing_zeros();
        let alarm = flags & SIGNAL != 0;
        if initial == 0 {
            return if flags & (CLEARED | SIGNAL) == 0 {
                Ok(())
            } else {
                Err("invalid saved interaction without a rank")
            };
        }
        let upper = (f32::from(self.base) + self.difficulty / 4.).ceil() as u8;
        if self.fixed && initial != self.base.min(Self::MAX_LEVEL)
            || !self.fixed && initial > upper.min(Self::MAX_LEVEL)
            || alarm && self.alarm_chance == 0.
            || !alarm && self.alarm_chance == 1.
        {
            return Err("unknown saved interaction variant");
        }
        self.initial = initial;
        self.level = if flags & CLEARED == 0 { initial } else { 0 };
        self.alarm = alarm;
        // Interact.save keeps saveMine and allDif. Its transient effect
        // strength is sampled again when the interaction is constructed.
        self.roll_damage(&mut fastrand::Rng::new());
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct SavedLock {
    level: i32,
    initial: u8,
    mastery: u8,
    health: f32,
    attempts: i32,
    failures: FailedAttempts,
}

impl Lock {
    pub(in crate::play) fn import_roll(&mut self, base: &Self, level: i32, mastery: u8) {
        let mut candidate = base.clone();
        let roll = SavedLock {
            initial: level as u8,
            level,
            mastery,
            ..base.snapshot()
        };
        if candidate.restore(roll).is_ok() {
            *self = candidate;
        }
    }

    fn snapshot(&self) -> SavedLock {
        SavedLock {
            level: self.level,
            initial: self.initial,
            mastery: self.mastery,
            health: self.health,
            attempts: self.attempts,
            failures: self.failures,
        }
    }

    fn allows_initial(&self, initial: u8) -> bool {
        if initial == self.initial {
            return true;
        }
        let possible = |level| {
            [false, true].into_iter().any(|halve| {
                let allowed = if halve { self.low > 0. } else { self.low < 1. };
                allowed
                    && [0, 2, 3]
                        .into_iter()
                        .any(|bonus| self.adjust_level(level, halve, bonus) == i32::from(initial))
            })
        };
        let extra = i32::from(self.base.fract() > 0.);
        // The random factor is in [0, 1), including at exact integer boundaries.
        let max = self.scaled_level(1_f32.next_down()) + extra;
        (self.chance < 1. && (0..=extra).any(possible))
            || (self.chance > 0. && (self.scaled_level(0.)..=max).any(possible))
    }

    fn restore(&mut self, saved: SavedLock) -> Result<(), &'static str> {
        let SavedLock {
            level,
            initial,
            mastery,
            health,
            attempts,
            failures,
        } = saved;
        let rolled_mastery = self.mastery == 0
            && matches!(self.kind, 1 | 2)
            && initial < 100
            && mastery <= Self::mastery_at(i32::from(initial), 1.);
        if (level != i32::from(initial) && !matches!(level, 0 | 100))
            || !self.allows_initial(initial)
            || (mastery != self.mastery && !rolled_mastery)
        {
            return Err("invalid saved lock level");
        }
        // Only terminals without an explicit limit inherit hackAtt (up to 5).
        let limit = if self.attempts == -100 && self.kind == 2 {
            5
        } else {
            self.attempts
        };
        // unlock() can overshoot zero on the attempt that breaks a lock.
        if !health.is_finite()
            || health > self.health
            || attempts != self.attempts && !(0..=limit).contains(&attempts)
        {
            return Err("invalid saved lock");
        }
        self.level = level;
        self.initial = initial;
        self.mastery = mastery;
        self.health = health;
        self.attempts = attempts;
        self.failures = failures;
        Ok(())
    }
}

impl From<&Object> for Interaction {
    fn from(o: &Object) -> Self {
        let control = if let Some(trap) = &o.trap {
            trap.flags()
        } else if let Some(device) = &o.device {
            device.rank << TRAP_RANK.trailing_zeros()
        } else if o.is_turret() {
            (u8::from(o.turret_sleeping()) * SLEEP)
                | (u8::from(o.reprogrammed()) * ALLY)
                | (u8::from(o.turret_loose()) * RELEASED)
        } else if (o.keeps_trigger() || o.kind == Kind::Checkpoint) && o.triggered {
            RELEASED
        } else {
            0
        };
        Self {
            // UnitPonPon saves the appearance variant but not its current presence.
            enabled: o.enabled || o.is_bystander(),
            interactive: o.interactive,
            flags: u8::from(o.sign)
                | (u8::from(o.revealed) * REVEALED)
                | (u8::from(o.rearmed) * REARMED)
                | control,
            // Timed presses, like area contacts, only last for the visit.
            opened: o.kind != Kind::Area
                && (o.auto_close == 0. || o.kind == Kind::Door)
                && o.opened
                && !o.pushed_open,
            broken: o.broken,
            empty: !o.has_loot(),
            disarm_failures: o
                .active_trap()
                .map(|trap| trap.failures)
                .unwrap_or_default(),
        }
    }
}

/// Runtime values sampled for the checkpoint. The door's temporary
/// state is discarded before the persistent delta is encoded.
#[derive(Debug, Clone, Copy)]
struct PropState {
    center: [f32; 2],
    angle: f32,
    raised_rank: Option<usize>,
    hp: f32,
}

impl From<&Object> for PropState {
    fn from(obj: &Object) -> Self {
        Self {
            center: obj.center,
            angle: obj.angle,
            raised_rank: obj.raised_rank,
            hp: obj.hp,
        }
    }
}

/// ECS values override only the rooms currently being simulated. A visit keeps
/// exploration and trial state, while a disk save discards both.
pub(in crate::play) struct RoomStates<'a> {
    journey: &'a Journey,
    vision: Option<&'a Vision>,
    live: BTreeMap<RoomKey, LiveRoom<'a>>,
}

/// Object interactions come from the room, movement and HP from its entities.
struct LiveRoom<'a> {
    room: &'a Room,
    props: Vec<Option<PropState>>,
    floor: Vec<&'a Drop>,
}

impl Journey {
    pub(in crate::play) fn room_states<'a>(&'a self, vision: Option<&'a Vision>) -> RoomStates<'a> {
        RoomStates {
            journey: self,
            vision,
            live: BTreeMap::new(),
        }
    }
}

#[cfg(feature = "coop")]
impl<'a> RoomStates<'a> {
    pub(in crate::play) fn occupied(
        &mut self,
        rooms: &'a super::active::Rooms,
    ) -> Result<(), &'static str> {
        for (&at, world) in &rooms.live {
            self.capture_world(at, &self.journey.land.region.rooms[&at], world)?;
        }
        Ok(())
    }

    pub(in crate::play) fn capture_world(
        &mut self,
        at: RoomKey,
        room: &'a Room,
        world: &'a World,
    ) -> Result<(), &'static str> {
        let mut props = world
            .try_query::<ActiveProp>()
            .ok_or("missing live room query")?;
        let mut drops = world.try_query::<&Drop>();
        self.capture(
            at,
            room,
            props.iter(world),
            drops.iter_mut().flat_map(|q| q.iter(world)),
        )
    }
}

impl<'a> RoomStates<'a> {
    fn includes(&self, room: &Room) -> bool {
        self.vision.is_some() || room.trial.is_none()
    }

    pub(in crate::play) fn capture<'p, 's>(
        &mut self,
        at: RoomKey,
        room: &'a Room,
        props: impl IntoIterator<Item = ActivePropItem<'p, 's>>,
        drops: impl IntoIterator<Item = &'a Drop>,
    ) -> Result<(), &'static str> {
        if !self.includes(room) {
            return Ok(());
        }
        let mut live = vec![None; room.objects.len()];
        for ActivePropItem {
            prop,
            position,
            rotation,
            depth,
            health,
            remains,
            ..
        } in props
        {
            let slot = live.get_mut(prop.0).ok_or("unknown live object")?;
            let object = &room.objects[prop.0];
            if object.has_health() != health.is_some()
                || health.is_some_and(|hp| !hp.0.is_finite() || hp.0 < 0.)
            {
                return Err("invalid live object health");
            }
            if slot
                .replace(PropState {
                    center: if object.body || object.path.is_some() {
                        position.0.to_array()
                    } else {
                        object.center
                    },
                    angle: rotation.map_or(object.angle, |r| r.as_radians()),
                    raised_rank: depth.map(|d| d.0),
                    hp: object.progress_hp(health, remains),
                })
                .is_some()
            {
                return Err("duplicate live object");
            }
        }
        let mut floor: Vec<_> = drops
            .into_iter()
            .filter(|drop| room.keeps_drop(drop))
            .collect();
        floor.sort_unstable_by_key(|drop| drop.stack);
        self.live.insert(
            at,
            LiveRoom {
                room,
                props: live,
                floor,
            },
        );
        Ok(())
    }
}

impl ActorSpec {
    // UnitRaider.save writes an empty weapon for an unarmed roll.
    // Placements without an equipment table omit the field altogether.
    pub(in crate::play) fn gear_code(&self) -> Option<String> {
        if self.gear.is_empty() {
            return None;
        }
        Some(self.equipped.as_ref().map_or_else(String::new, |item| {
            crate::room::loot_art_name(&item.id, item.variant)
        }))
    }

    fn saved_gear(&self, id: &str) -> Result<Option<LootSpec>, &'static str> {
        if self.gear.is_empty() {
            return Err("invalid gear owner");
        }
        if id.is_empty() && self.gear.iter().all(|c| c.chance < 1.) {
            return Ok(None);
        }
        let (name, variant) = id
            .split_once('^')
            .map_or((id, None), |(name, v)| (name, Some(v)));
        self.gear
            .iter()
            .filter(|c| c.item.id == name && c.chance > 0.)
            .find_map(|choice| match variant {
                None if choice.item.variant == 0 => Some(choice.item.clone()),
                Some("1") if choice.item.variant == 1 => Some(choice.item.clone()),
                Some("1") if self.hero == 1 => Some(choice.elite?.equip(&choice.item)),
                _ => None,
            })
            .map(Some)
            .ok_or("invalid saved equipment")
    }
}

impl Object {
    fn allows_species(&self, id: &str) -> bool {
        self.actor
            .as_ref()
            .is_some_and(|a| a.variants.iter().any(|v| v == id))
    }

    fn keeps_trigger(&self) -> bool {
        self.all_action == "robocell" || self.has_second_life()
    }

    // Platforms use their open state. A shuttle only pauses at the far end.
    fn scripted_stop(&self) -> Option<[f32; 2]> {
        let path = self.path?;
        (self.kind != Kind::Platform && !path.shuttle)
            .then(|| (Vec2::from(self.center) + Vec2::from(path.delta)).to_array())
    }

    pub(in crate::play) fn flash_species_variant(id: &str) -> Option<u8> {
        let prefix = id.trim_end_matches(|c: char| c.is_ascii_digit());
        id[prefix.len()..].parse().ok()
    }

    /// A variant must belong to this placement. Enemy weapon lists depend
    /// on the chosen species, so resolve the body before the equipment.
    pub(in crate::play) fn import_actor(
        &mut self,
        encounters: &BTreeMap<String, Object>,
        variant: Option<u8>,
        weapon: Option<&str>,
    ) {
        let Some(actor) = &self.actor else { return };
        if let Some(tr) = variant
            && let Some(unit) = actor
                .variants
                .iter()
                .filter(|id| Self::flash_species_variant(id) == Some(tr))
                .find_map(|id| encounters.get(id))
            && unit.id != self.id
        {
            self.use_species(unit);
            self.initialize_unit(None);
            self.actor
                .as_mut()
                .unwrap()
                .choose_gear(&mut fastrand::Rng::new());
        }
        let actor = self.actor.as_mut().unwrap();
        if let Some(mount) = &mut actor.mount
            && let Some(tr) = variant.filter(|tr| crate::room::TURRET_PROFILES.contains(tr))
        {
            mount.variant.get_or_insert(tr);
        }
        if let Some(id) = weapon
            && let Ok(item) = actor.saved_gear(id)
        {
            actor.equipped = item;
        }
    }
}

impl Room {
    // A repaired wall or a closed door can occupy the old resting place.
    // Check the barrel as well as the chassis, allowing normal solver slop.
    fn turret_in_wall(&self, obj: &Object) -> bool {
        use avian2d::{
            collision::collider::contact_query::intersection_test,
            prelude::{Collider, Rotation},
        };
        let rotation = Rotation::radians(obj.angle);
        let center = Vec2::from(obj.center);
        let bounds = obj.body_bounds(rotation);
        let lo = (center + bounds.min).floor().as_ivec2();
        let hi = (center + bounds.max).ceil().as_ivec2();
        let shape = obj.complete_collider();
        (lo.x..hi.x).any(|x| {
            (lo.y..hi.y).any(|y| {
                let tile = self.tile(x, y);
                if !tile.solid {
                    return false;
                }
                let h = 1. - f32::from(tile.cut) * 0.25;
                // A restored tile can completely enclose the barrel. No
                // contact normal is required, only overlap beyond solver slop.
                let inset = 2. / crate::room::TILE;
                intersection_test(
                    &shape,
                    center,
                    rotation,
                    &Collider::rectangle(1. - inset, h - inset),
                    Vec2::new(x as f32 + 0.5, y as f32 + h * 0.5),
                    Rotation::IDENTITY,
                )
                .unwrap_or(false)
            })
        })
    }

    fn settle_detached_turrets(&mut self) {
        let reset =
            self.train || self.camp_base() || self.trial.as_ref().is_some_and(|t| !t.closed);
        for i in 0..self.objects.len() {
            let obj = &self.objects[i];
            if let BodyPlacement::Moved { origin } = obj.placement
                && obj.severed()
                && (reset || self.turret_in_wall(obj))
            {
                // Let normal body placement find a new floor beneath the
                // original mount. Never reconnect power or the rail.
                let obj = &mut self.objects[i];
                obj.center = origin;
                obj.placement = BodyPlacement::Original;
                obj.angle = 0.;
                obj.set_barrel_angle(-std::f32::consts::FRAC_PI_2);
            }
        }
    }

    fn demolition_part(&self, obj: &Object) -> bool {
        if obj.terrain.is_some() {
            return true;
        }
        obj.kind == Kind::Button
            && obj.actions.iter().any(|effect| {
                let crate::room::Effect::Damage(id, _) = effect else {
                    return false;
                };
                self.objects.iter().any(|o| {
                    (o.terrain.is_some() || o.kind == Kind::Area) && o.is_script_target(id)
                })
            })
    }
}

impl ObjectChange {
    // A visitor can spawn a child in another room. Its temporary code is
    // local to the visit, so the child's path must follow its owner home.
    // A child of a transported container can itself have crossed a border.
    fn follow_owner(
        &mut self,
        aliases: &BTreeMap<&str, (RoomKey, &str)>,
    ) -> Result<Option<RoomKey>, &'static str> {
        let mut home = None;
        for _ in 0..=aliases.len() {
            let Some((source, _)) = self.code.split_once('/') else {
                break;
            };
            let Some(&(at, code)) = aliases.get(source) else {
                return Ok(home);
            };
            self.code.replace_range(..source.len(), code);
            home = Some(at);
        }
        Err("invalid encounter ancestry")
    }

    fn orphaned_hatchling(&self) -> bool {
        let Some((source, slot)) = self
            .code
            .strip_prefix('~')
            .and_then(|s| s.split_once("/bloat0/"))
        else {
            return false;
        };
        let mut origin = source.split(':');
        (0..3).all(|_| origin.next().is_some_and(|v| v.parse::<i32>().is_ok()))
            && origin.next().is_some_and(|v| v.parse::<usize>().is_ok())
            && origin.next().is_none()
            && slot
                .parse::<u8>()
                .is_ok_and(|i| i < crate::creature::nest::MAX_CLUTCH)
            && self.outcome == Outcome::Intact
            && !self.at_stop
            && self.state.is_none()
            && self.lock.is_none()
            && self.brood.is_none()
    }

    // A script may address a partition to show a hint or shatter the glass.
    // Its UID does not give it an open position.
    fn rebuild_fixed(mut self, base: &Object) -> Self {
        if base.kind != Kind::Door {
            return self;
        }
        if self.outcome == Outcome::Destroyed {
            self.outcome = Outcome::Intact;
            let state = self.state.get_or_insert_with(|| Interaction::from(base));
            state.opened =
                base.opened || base.interactive || !base.group.is_empty() || !base.uid.is_empty();
            state.broken = false;
            state.interactive = base.interactive;
        }
        if matches!(base.id.as_str(), "septum" | "window1" | "window2")
            && let Some(state) = &mut self.state
        {
            state.opened = base.opened;
        }
        self
    }

    // Only the rolled disarm difficulty survives reconstruction.
    fn rebuild_demolition(mut self, base: &Object) -> Option<Self> {
        base.device.as_ref()?;
        let initial = Interaction::from(base);
        if let Some(state) = &mut self.state {
            let rank = state.flags & TRAP_RANK;
            *state = initial;
            state.flags = (state.flags & !TRAP_RANK) | rank;
        }
        self.outcome = Outcome::Intact;
        self.at_stop = false;
        Some(self)
    }

    // Damage and displacement are transient in camp. Keep genuine progress
    // such as unlocking a door, using a terminal or repairing a workstation.
    fn persists_in(&self, room: &Room) -> bool {
        !room.camp_base()
            || matches!(self.outcome, Outcome::Intact | Outcome::Detached { .. })
                && !self.at_stop
                && !self.state.as_ref().is_some_and(|s| s.broken)
    }

    fn brood(obj: &Object) -> Option<Brood> {
        let state = obj.actor.as_ref()?.brood;
        (state != Brood::default()).then_some(state)
    }

    // The slot owns the code even when the actor is visiting another room.
    fn actor_code(slot: &str, obj: &Object) -> Option<String> {
        let actor = obj.actor.as_ref()?;
        let profile = actor.mount.and_then(|m| m.variant);
        let gear = actor.gear_code();
        if actor.variants.is_empty() && gear.is_none() && profile.is_none() {
            return None;
        }
        let mut code = slot.to_owned();
        if let Some(profile) = profile {
            code.push_str("/mount/");
            code.push_str(&profile.to_string());
        }
        if !actor.variants.is_empty() {
            code.push_str("/species/");
            code.push_str(&obj.id);
        }
        if let Some(gear) = gear {
            code.push_str("/gear/");
            code.push_str(&gear);
        }
        Some(code)
    }

    fn between(base: &Object, object: &Object, live: PropState) -> Option<Self> {
        // A pit is not a new stop, but a track completed before the fall
        // can still leave its established endpoint in the object record.
        let at_stop = base.scripted_stop() == Some(live.center)
            && !object.turret_loose()
            && (!matches!(object.placement, BodyPlacement::Pit) || object.path.is_none());
        let outcome = if matches!(object.placement, BodyPlacement::Fallen) {
            Outcome::Lost
        } else if live.hp == 0. && base.hp > 0. {
            Outcome::Destroyed
        } else if let Some(detached) = Outcome::detached(object, live) {
            detached
        } else if let Some(fired) = object.trap_shots(base) {
            Outcome::Fired(fired)
        } else {
            Outcome::Intact
        };
        let state = Interaction::from(object);
        let mut state = (state != Interaction::from(base)).then_some(state);
        // For residents the bit is a change relative to the original placement.
        if object.kind == Kind::Creature
            && let (Some(initial), Some(current)) = (&base.actor, &object.actor)
            && initial.player_guard != current.player_guard
        {
            state.get_or_insert_with(|| Interaction::from(object)).flags |= ALLY;
        }
        let lock = object.lock.snapshot();
        let lock = (base.lock.snapshot() != lock).then_some(lock);
        let brood = Self::brood(object);
        let code = if let Some(code) = Self::actor_code(&base.code, object) {
            code
        } else if !at_stop
            && outcome == Outcome::Intact
            && brood.is_none()
            && state.is_none()
            && lock.is_none()
        {
            return None;
        } else {
            base.code.clone()
        };
        Some(Self {
            code,
            outcome,
            at_stop,
            brood,
            state,
            lock,
        })
    }

    fn encounter(
        original: &Room,
        slot: &str,
        obj: &Object,
        live: PropState,
        lost: bool,
    ) -> Result<Option<Self>, &'static str> {
        if obj.kind != Kind::Creature && !obj.is_turret() {
            return Err("invalid encounter");
        }
        // Spent containers already record their release. A dead reinforcement
        // still uses up a slot, and a split parent's code anchors its children.
        let fallen = matches!(obj.placement, BodyPlacement::Fallen);
        if live.hp == 0.
            && !fallen
            && crate::creature::nest::next_form(obj).is_none()
            && !slot.split_once('/').is_some_and(|(source, _)| {
                original.objects.iter().any(|gate| {
                    gate.code == source
                        && (gate.reinforcement.is_some()
                            || gate.id == "thunderhead"
                            || obj.id == "vortex" && gate.deployment_limit() > 0)
                })
            })
        {
            return Ok(None);
        }
        Ok(Some(Self {
            code: Self::actor_code(slot, obj).unwrap_or_else(|| slot.to_owned()),
            outcome: if live.hp == 0. || fallen || lost {
                Outcome::Destroyed
            } else {
                Outcome::detached(obj, live).unwrap_or(Outcome::Intact)
            },
            at_stop: false,
            brood: Self::brood(obj),
            state: obj.is_turret().then(|| Interaction::from(obj)),
            lock: None,
        }))
    }

    fn apply(self, room: &mut Room, index: usize) -> Result<(), &'static str> {
        let o = &mut room.objects[index];
        if o.is_turret()
            && let Some(state) = &self.state
            && state.flags & RELEASED != 0
        {
            o.detach_turret();
            if !o.turret_loose() || o.severed() && state.flags & SLEEP == 0 {
                return Err("invalid detached turret");
            }
        }
        if self.at_stop {
            let stop = o.scripted_stop().ok_or("invalid scripted stop")?;
            o.path = None;
            o.remember_position(stop);
        }
        match self.outcome {
            Outcome::Destroyed => o.remember_health(0.),
            Outcome::Lost => {
                o.placement = BodyPlacement::Fallen;
                o.enabled = false;
            }
            Outcome::Detached {
                center,
                angle,
                barrel_angle,
            } => {
                if !o.severed() {
                    return Err("detached pose on an attached turret");
                }
                if room.contains_point(center.into())
                    && [angle, barrel_angle]
                        .into_iter()
                        .all(|a| a.abs() <= std::f32::consts::PI)
                {
                    let o = &mut room.objects[index];
                    o.remember_position(center);
                    o.angle = angle;
                    o.set_barrel_angle(barrel_angle);
                } else {
                    // Detachment is permanent. Only the pose is disposable.
                    recovery::warn(format_args!(
                        "{} {}: invalid turret pose for {}, dropping from mount",
                        room.region, room.name, self.code
                    ));
                }
            }
            Outcome::Intact | Outcome::Fired(_) => {}
        }
        let o = &mut room.objects[index];
        if let Some(lock) = self.lock {
            o.lock.restore(lock)?;
        }
        if let Some(brood) = self.brood {
            if o.kind != Kind::Creature || !crate::creature::nest::is_nest(&o.id) || !brood.valid()
            {
                return Err("invalid nest progress");
            }
            o.actor.as_mut().ok_or("missing nest controller")?.brood = brood;
        }
        if let Some(state) = self.state {
            let checkpoint = o.kind == Kind::Checkpoint && state.opened;
            if checkpoint {
                if o.lock.level != 0 {
                    return Err("locked active checkpoint");
                }
                // Activation replaces the mechanism with a return vial.
                o.trap = None;
            }
            let allowed = if o.kind == Kind::Mine {
                let rank = (state.flags & TRAP_RANK) >> TRAP_RANK.trailing_zeros();
                if rank == 0 {
                    return Err("missing saved mine rank");
                }
                let mut trap = Trap::mine(rank);
                if state.opened || state.flags & CLEARED != 0 {
                    trap.level = 0;
                }
                o.trap = Some(trap);
                SIGN | REVEALED | REARMED | TRAP_RANK | CLEARED
            } else if let Some(trap) = &mut o.trap {
                trap.restore(state.flags)?;
                SIGN | TRAP_RANK | CLEARED | SIGNAL
            } else if let Some(device) = &mut o.device {
                let rank = (state.flags & TRAP_RANK) >> TRAP_RANK.trailing_zeros();
                if !(1..=5).contains(&rank) {
                    return Err("invalid saved device skill");
                }
                device.rank = rank;
                SIGN | REVEALED | TRAP_RANK
            } else if o.kind == Kind::Snare {
                SIGN | REVEALED | REARMED
            } else if o.is_turret() {
                SIGN | SLEEP | ALLY | RELEASED
            } else if o.keeps_trigger() || checkpoint && !o.main {
                SIGN | RELEASED
            } else {
                SIGN
            };
            if let Some(trap) = o.trap.as_mut().filter(|trap| trap.active()) {
                trap.failures = state.disarm_failures;
            } else if state.disarm_failures != FailedAttempts::default() {
                return Err("saved attempts on an inactive trap");
            }
            let resident = o.kind == Kind::Creature && o.actor.is_some();
            let allowed = if resident { allowed | ALLY } else { allowed };
            // A scripted blast disables its source without dealing damage
            // to it. Other broken objects must have exhausted their HP.
            let destroyed = if o.terrain.is_some() {
                !state.enabled && !state.interactive && state.flags & SIGN == 0
            } else {
                matches!(
                    o.kind,
                    Kind::Door | Kind::Container | Kind::Snare | Kind::Mine
                ) && o.hp == 0.
            };
            if state.flags & !allowed != 0
                || state.flags & (REVEALED | REARMED) == REARMED
                || state.broken && !destroyed
                || state.opened && o.kind == Kind::Area
                || !state.empty && !o.has_loot()
            {
                return Err("invalid saved interaction");
            }
            o.enabled = state.enabled;
            o.interactive = state.interactive;
            o.sign = state.flags & SIGN != 0;
            o.revealed = o.kind != Kind::Terminal && state.flags & REVEALED != 0;
            o.rearmed = state.flags & REARMED != 0;
            if (o.keeps_trigger() || checkpoint) && state.flags & RELEASED != 0 {
                o.triggered = true;
            }
            if resident
                && state.flags & ALLY != 0
                && let Some(actor) = &mut o.actor
            {
                actor.player_guard = !actor.player_guard;
            }
            if o.is_turret() {
                let actor = o.actor.as_mut().ok_or("missing turret controller")?;
                let mount = actor.mount.as_mut().ok_or("missing turret mount")?;
                mount.powered_down = state.flags & SLEEP != 0;
                if state.flags & ALLY != 0 {
                    actor.ai = "ally".into();
                }
            }
            o.opened = state.opened;
            o.broken = state.broken;
            if state.empty {
                o.take_loot();
            }
        }
        if matches!(o.kind, Kind::Terminal | Kind::Checkpoint)
            && o.trap.is_some_and(|t| t.initial > 0)
            && (o.lock.initial >= 100 || !o.lock_key.is_empty() || o.lock.level > 0)
        {
            return Err("conflicting terminal security");
        }
        match o.kind {
            Kind::Door => {
                let opened = o.opened;
                room.set_door(index, opened);
            }
            _ if o.opened && (o.is_loot_container() || o.kind == Kind::Captive) => {
                o.interactive = false;
                o.clear_security();
            }
            Kind::Mine if self.outcome == Outcome::Destroyed => o.retire_mine(o.center.into()),
            _ => {}
        }
        Ok(())
    }
}

impl Journey {
    /// After loading or discarding a map, keep collected stacks and every
    /// unclaimed roll still reachable, including parked trial interiors.
    pub(in crate::play) fn restore_loot_limits(
        &mut self,
        data: &PipData,
        floor: &mut [Drop],
        live: BTreeMap<&str, Vec<&str>>,
    ) {
        let mut groups = BTreeMap::new();
        for pool in data.loot_pools.values().chain([&data.resident_items]) {
            for (id, (_, limit)) in &pool.fixed {
                if let Some(limit) = limit {
                    groups.insert(id, &limit.name);
                }
            }
            for candidate in pool.groups.values().flatten() {
                if let Some(limit) = &candidate.limit {
                    groups.insert(&candidate.id, &limit.name);
                }
            }
        }
        let mut campaign = self.campaign.write();
        let mut counts = BTreeMap::new();
        for &name in groups.values() {
            let picked = super::trigger_value(&campaign.triggers, name);
            if picked > 0 {
                counts.insert(name.clone(), picked as u32);
            }
        }
        let current = floor
            .iter_mut()
            .chain(self.land.drops.values_mut().flatten())
            .map(|drop| (&drop.id, &mut drop.origin));
        let past = campaign
            .visited
            .iter_mut()
            .filter(|(name, _)| !live.contains_key(name.as_str()))
            .flat_map(|(_, land)| {
                land.rooms
                    .iter_mut()
                    .chain(Arc::make_mut(&mut land.session_rooms))
            })
            .flat_map(|room| &mut room.drops)
            .map(|drop| (&drop.id, &mut drop.origin));
        for (id, origin) in current.chain(past) {
            let LootOrigin::Limited(name) = origin else {
                continue;
            };
            if groups.get(id).copied() != Some(&*name) {
                recovery::warn(format_args!(
                    "Dropping unknown quota {name} from floor item {id}"
                ));
                *origin = LootOrigin::Ordinary;
                continue;
            }
            *counts.entry(name.clone()).or_default() += 1;
        }
        for name in live.into_values().flatten() {
            *counts.entry(name.to_owned()).or_default() += 1;
        }
        campaign.book_drops = counts;
    }
}

// Flash only records the authored object state. Loose pickups and the
// player's visibility grid belong to the native game.
#[derive(Clone, Copy)]
enum Restore<'a> {
    Load(&'a Catalog),
    Visit(&'a Catalog),
    Flash,
}

// Applying a record consumes its slot, but its code can still name the
// parent of another encounter. An opened container has already spent its pool.
#[derive(Default)]
struct EncounterSource {
    index: usize,
    applied: bool,
    released: Option<ContainerPool>,
}

impl JourneySave {
    pub(in crate::play) fn floor_drops(&self) -> impl Iterator<Item = &DropSave> {
        self.rooms.iter().flat_map(|room| &room.drops)
    }

    pub(in crate::play) fn spend_return(&mut self) -> Result<(), &'static str> {
        let (name, code) = self.checkpoint.as_ref().ok_or("missing return point")?;
        let point = self
            .rooms
            .iter_mut()
            .find(|r| &r.name == name)
            .and_then(|r| r.objects.iter_mut().find(|o| &o.code == code))
            .and_then(|o| o.state.as_mut())
            .filter(|state| state.opened)
            .ok_or("inactive return point")?;
        point.flags |= RELEASED;
        Ok(())
    }

    /// Build an initial save with the same placement checks as a live room.
    pub(crate) fn snapshot_on_entry(
        base: &Region,
        journey: &Journey,
        current: &Room,
        vision: &Vision,
    ) -> Result<Self, &'static str> {
        let mut world = World::new();
        spawn_room_props(
            &mut world.commands(),
            current,
            journey,
            &mut Default::default(),
        );
        world.flush();
        Self::snapshot(
            base,
            journey,
            current,
            Some(vision),
            world.query::<ActiveProp>().iter(&world),
            journey
                .land
                .drops
                .get(&journey.scene.at)
                .into_iter()
                .flatten(),
        )
    }

    /// Only a live return needs the room geometry, exploration and trial state.
    fn snapshot<'a, 'p, 's>(
        base: &Region,
        journey: &'a Journey,
        current: &'a Room,
        vision: Option<&'a Vision>,
        props: impl IntoIterator<Item = ActivePropItem<'p, 's>>,
        drops: impl IntoIterator<Item = &'a Drop>,
    ) -> Result<Self, &'static str> {
        let mut rooms = journey.room_states(vision);
        rooms.capture(journey.scene.at, current, props, drops)?;
        let mut save = rooms.snapshot(base)?;
        save.triggers.clone_from(&journey.campaign.read().triggers);
        Ok(save)
    }

    pub(in crate::play) fn snapshot_dormant(
        base: &Region,
        journey: &Journey,
        vision: &Vision,
    ) -> Result<Self, &'static str> {
        journey.room_states(Some(vision)).snapshot(base)
    }

    /// Flash records have no live physics or exploration. The area may be
    /// visited later in the session without ever passing through Postcard.
    pub(in crate::play) fn from_flash(
        base: &Region,
        mut journey: Journey,
        current: Room,
        pending: Vec<(RoomKey, Drop)>,
    ) -> Result<Self, &'static str> {
        journey.land.region.rooms.insert(journey.scene.at, current);
        for (at, drop) in pending {
            journey.land.drops.entry(at).or_default().push(drop);
        }
        journey.room_states(None).snapshot(base)
    }
}

impl RoomStates<'_> {
    pub(in crate::play) fn snapshot(self, base: &Region) -> Result<JourneySave, &'static str> {
        let journey = self.journey;
        let vision = self.vision;
        let region = &base
            .rooms
            .get(&journey.scene.at)
            .ok_or("unknown room")?
            .region;
        let mut rooms = Vec::new();
        let mut pits = BTreeSet::new();
        let mut checkpoint = None;
        let procedural = base.run.is_some();
        // Cached bodies live outside the actor table. Project outstanding
        // encounters in their current slot before resolving any transfers.
        let reforming: BTreeSet<_> = journey.reforming_slots().collect();
        let live_at = |at| self.live.get(&at);
        let room_at = |at| {
            live_at(at)
                .map(|live| live.room)
                .or_else(|| journey.land.region.rooms.get(&at))
        };
        let sample = |at, index: usize, obj: &Object, foreign: bool| {
            if let Some(live) = live_at(at) {
                return match live.props[index] {
                    Some(values) => Ok(values),
                    None if !obj.spawns_entity() => Ok(PropState::from(obj)),
                    None => Err("missing active room object"),
                };
            }
            let mut state = PropState::from(obj);
            // Only a foreign slot takes its HP from the travelling actor.
            // Residents keep the room's own healing rules on departure.
            if foreign
                && let Some(unit) = journey
                    .land
                    .rooms
                    .get(&at)
                    .and_then(|r| r.creatures.get(&index))
            {
                state.hp = unit.health.0;
            } else if state.hp == 0. && reforming.contains(&(at, index)) {
                state.hp = obj.full_health();
            }
            Ok(state)
        };
        // Resolve foreign copies back to their authored slot. A crossing changes
        // where progress is read from, never where an object is reconstructed.
        let mut transfers = BTreeMap::new();
        let mut aliases = BTreeMap::new();
        let mut returned = BTreeMap::<RoomKey, Vec<ObjectChange>>::new();
        for (&(to, index), &origin) in &journey.land.traffic.origins {
            let room = room_at(to).ok_or("unknown transfer destination")?;
            let obj = room
                .objects
                .get(index)
                .ok_or("unknown transferred object")?;
            // A visitor may already have left again while its brood is alive.
            if let Some(source) = room_at(origin.0).and_then(|home| home.objects.get(origin.1)) {
                aliases.insert(obj.code.as_str(), (origin.0, source.code.as_str()));
            }
            if matches!(obj.placement, BodyPlacement::Fallen)
                || room.train && !matches!(obj.placement, BodyPlacement::Pit)
            {
                continue;
            }
            let hp = sample(to, index, obj, true)?.hp;
            if transfers.insert(origin, (obj, hp)).is_some() {
                return Err("duplicate transferred object");
            }
        }
        for (&at, original) in &base.rooms {
            if !self.includes(original) {
                continue;
            }
            let room = room_at(at).ok_or("missing inactive room")?;
            let mut floor: Vec<_> = if let Some(live) = live_at(at) {
                live.floor.iter().map(|d| DropSave::snapshot(d)).collect()
            } else {
                journey
                    .land
                    .drops
                    .get(&at)
                    .into_iter()
                    .flatten()
                    .map(DropSave::snapshot)
                    .collect()
            };
            if &room.region != region
                || room.region != original.region
                || room.name != original.name
                || room.objects.len() < original.objects.len()
                || room.tiles.len() != original.tiles.len()
            {
                return Err("room does not match the installed region");
            }
            floor.retain(|item| item.valid_in(room));
            if let Some((cp, feet)) = journey.land.checkpoint
                && cp == at
            {
                checkpoint = room
                    .objects
                    .iter()
                    .find(|o| o.kind == Kind::Checkpoint && o.opened && o.checkpoint_feet() == feet)
                    .map(|point| (room.name.clone(), point.code.clone()));
            }
            let retry = room.trial.as_ref().is_some_and(|trial| !trial.closed);
            let mut visit = vision
                .filter(|_| !retry && !room.train)
                .map(|v| RoomMemory {
                    exploration: v.snapshot(at),
                    ..Default::default()
                });
            let mut objects = Vec::new();
            for (i, slot) in room.objects.iter().enumerate() {
                let base = original.objects.get(i);
                if let Some(base) = base {
                    if slot.code != base.code || slot.code.is_empty() {
                        return Err("unmatched room object");
                    }
                } else if slot.in_wave()
                    || room.trial.is_some() && slot.code.starts_with("wave/")
                    || journey.land.traffic.origins.contains_key(&(at, i))
                {
                    // Waves have no permanent slot. Visitors are sampled at home.
                    continue;
                }
                let transfer = transfers.get(&(at, i));
                let (object, current) = if let Some(&(target, hp)) = transfer {
                    (
                        target,
                        PropState {
                            hp,
                            ..PropState::from(slot)
                        },
                    )
                } else {
                    (slot, sample(at, i, slot, false)?)
                };
                if base.is_some()
                    && room.stacking_trial()
                    && matches!(object.kind, Kind::Movable | Kind::Platform | Kind::Button)
                {
                    continue;
                }
                // Puzzle furniture returns on load. A lost trap or severed
                // turret can stay gone without blocking progress.
                let pit = matches!(object.placement, BodyPlacement::Pit);
                let lost = pit
                    && !retry
                    && !room.train
                    && (matches!(object.kind, Kind::Mine | Kind::Snare) || object.severed());
                if pit && (!lost || base.is_none()) {
                    pits.insert((at, slot.code.clone()));
                }
                let Some(base) = base else {
                    if let Some(mut change) =
                        ObjectChange::encounter(original, &slot.code, object, current, lost)?
                    {
                        if let Some(home) = change.follow_owner(&aliases)? {
                            returned.entry(home).or_default().push(change);
                        } else {
                            objects.push(change);
                        }
                    }
                    continue;
                };
                let mut object = std::borrow::Cow::Borrowed(object);
                if lost {
                    let lost = object.to_mut();
                    lost.placement = BodyPlacement::Fallen;
                    lost.enabled = false;
                }
                let obj = object.as_ref();
                let mut chosen;
                let base = if base.id != obj.id && base.allows_species(&obj.id) {
                    chosen = base.clone();
                    chosen.use_species(
                        journey
                            .land
                            .region
                            .encounters
                            .get(&obj.id)
                            .ok_or("unknown resident variant")?,
                    );
                    &chosen
                } else {
                    base
                };
                if room.train
                    && (obj.body || obj.kind == Kind::Training)
                    && !(obj.kind == Kind::Container && obj.opened && !obj.has_loot())
                {
                    continue;
                }
                // Latched switches, power and the machinery they control
                // survive an unfinished attempt. Entry seals and loose props reset.
                if retry && matches!(obj.kind, Kind::Backtrack | Kind::Movable) {
                    continue;
                }
                if let Some(visit) = &mut visit
                    && !procedural
                    && !room.camp_base()
                    && obj.has_body()
                    && !obj.scales_health()
                    && obj.path.is_none()
                    && transfer.is_none()
                    && (current.center != base.center
                        || current.hp != base.hp
                        || current.angle != 0.
                        || current.raised_rank.is_some())
                {
                    visit.bodies.push((i, current));
                }
                if let Some(change) = ObjectChange::between(base, obj, current)
                    && change.persists_in(room)
                {
                    objects.push(change);
                }
            }
            if let Some(visit) = &mut visit
                && !room.camp_base()
            {
                // Destroyed doors already restore their whole opening.
                for (i, (tile, base)) in room.tiles.iter().zip(&original.tiles).enumerate() {
                    if tile.hp < base.hp && (tile.hp > 0. || tile.broken && tile.door.is_none()) {
                        visit.damage.push((i, tile.hp));
                    }
                }
            }
            let mut change = RoomChange {
                power: room.power(),
                trial_closed: room.trial.as_ref().map(|trial| trial.closed),
                objects,
                drops: floor,
                pending: journey
                    .land
                    .rooms
                    .get(&at)
                    .into_iter()
                    .flat_map(|cache| &cache.motion.pending)
                    .filter_map(|event| Signal::capture(event, original))
                    .collect(),
                ..Default::default()
            };
            if change.has_progress()
                || change.trial_closed.is_some()
                || visit.as_ref().is_some_and(|v| {
                    v.exploration.is_some() || !v.damage.is_empty() || !v.bodies.is_empty()
                })
            {
                change.name.clone_from(&room.name);
                change.visit = visit.map(Arc::new);
                rooms.push(change);
            }
        }
        // Rebuild reads parents before children regardless of room iteration order.
        for (at, objects) in returned {
            let name = &base.rooms.get(&at).ok_or("unknown encounter room")?.name;
            if let Some(room) = rooms.iter_mut().find(|r| r.name == *name) {
                room.objects.extend(objects);
            } else {
                rooms.push(RoomChange {
                    name: name.clone(),
                    objects,
                    ..Default::default()
                });
            }
        }
        if journey.land.checkpoint.is_some() && checkpoint.is_none() {
            recovery::warn(format_args!(
                "{region}: stale checkpoint omitted, using entrance"
            ));
        }
        let session_rooms = rooms
            .extract_if(.., |r| r.trial_closed.is_some() || !r.has_progress())
            .collect();
        Ok(JourneySave {
            session_rooms: Arc::new(session_rooms),
            region: region.clone(),
            checkpoint,
            // Only the active destination carries campaign flags in a file.
            triggers: BTreeSet::new(),
            loot_level: journey.land.loot_level,
            scaled_level: journey.land.region.scaled_level,
            rooms,
            pits,
        })
    }
}

impl JourneySave {
    pub(crate) fn restore(
        self,
        region: Region,
        catalog: &Catalog,
        pip: &PipData,
    ) -> Result<(Journey, Room, Vision, Vec<Drop>), &'static str> {
        self.rebuild(region, pip, Restore::Load(catalog))
    }

    pub(in crate::play) fn resume_visit(
        self,
        region: Region,
        catalog: &Catalog,
        pip: &PipData,
    ) -> Result<(Journey, Room, Vision, Vec<Drop>), &'static str> {
        self.rebuild(region, pip, Restore::Visit(catalog))
    }

    pub(in crate::play) fn flash_objects(
        self,
        region: Region,
        pip: &PipData,
    ) -> Result<(Journey, Room), &'static str> {
        let (journey, room, ..) = self.rebuild(region, pip, Restore::Flash)?;
        Ok((journey, room))
    }

    fn rebuild(
        self,
        mut region: Region,
        pip: &PipData,
        purpose: Restore<'_>,
    ) -> Result<(Journey, Room, Vision, Vec<Drop>), &'static str> {
        let revisit = matches!(purpose, Restore::Visit(_));
        let mut names = BTreeMap::new();
        if self.scaled_level.is_some() != region.scaled_level.is_some() {
            return Err("inconsistent saved land level");
        }
        if let Some(level) = self.scaled_level {
            region.scale_land(level);
        }
        for (&at, room) in &mut region.rooms {
            if room.region != self.region
                || room.name.is_empty()
                || names.insert(room.name.clone(), at).is_some()
            {
                return Err("unknown or ambiguous saved region");
            }
            if room.trial.is_none() {
                for obj in &mut room.objects {
                    obj.initialize_unit(None);
                    obj.assign_garrison(&room.region);
                }
            }
        }
        // Loading returns to the last activated checkpoint, otherwise the
        // authored start. Never reroll locks or resume a visit's battle timer.
        let checkpoint_room = self
            .checkpoint
            .as_ref()
            .and_then(|(name, _)| names.get(name).copied());
        let mut vision = Vision::default();
        let mut drops = BTreeMap::new();
        let mut rooms = BTreeMap::<RoomKey, ResidentsAtRest>::new();
        let mut equipped = BTreeSet::new();
        let session = if revisit {
            Arc::unwrap_or_clone(self.session_rooms)
        } else {
            Vec::new()
        };
        for saved in self.rooms.into_iter().chain(session) {
            let key = names
                .remove(&saved.name)
                .ok_or("unknown or duplicate saved room")?;
            let room = region.rooms.get_mut(&key).ok_or("missing saved room")?;
            let visit = saved.visit.filter(|_| revisit);
            let rebuild_fixed = visit.is_none() && room.trial.is_none();
            let reset_demolition = rebuild_fixed || saved.trial_closed == Some(false);
            // Duplicate challenges can exist on different lands. Only this
            // instance determines whether its own exit and prizes are open.
            if let Some(closed) = saved.trial_closed {
                room.trial.as_mut().ok_or("unknown saved trial")?.closed = closed;
                for obj in &mut room.objects {
                    obj.initialize_unit(None);
                }
            } else if room.trial.is_some() {
                return Err("missing saved trial");
            }
            // Restoring light must not replay scripts or reactivate fields.
            if let Some(power) = saved.power {
                if room.power().is_some() {
                    return Err("duplicate saved room power");
                }
                room.set_power(power);
                region.colors.insert(key, power.color().into());
            }
            if let Restore::Load(catalog) | Restore::Visit(catalog) = purpose
                && !saved.drops.is_empty()
            {
                let mut floor = Vec::with_capacity(saved.drops.len());
                for item in saved.drops {
                    match item.restore(room, catalog, pip) {
                        Ok(drop) => floor.push(drop),
                        Err(reason) => recovery::warn(format_args!(
                            "Skipping floor item in {}/{}: {reason}",
                            room.region, room.name
                        )),
                    }
                }
                if !floor.is_empty() {
                    drops.insert(key, floor);
                }
            }
            let mut codes = BTreeMap::new();
            let authored = room.objects.len();
            for (index, obj) in room.objects.iter().enumerate() {
                let source = EncounterSource {
                    index,
                    ..Default::default()
                };
                if obj.code.is_empty() || codes.insert(obj.code.clone(), source).is_some() {
                    return Err("ambiguous room object");
                }
            }
            if !matches!(purpose, Restore::Flash) {
                for (signal, code) in saved.pending {
                    let index = codes.get(&code).ok_or("missing room signal target")?.index;
                    let obj = &room.objects[index];
                    if !signal.linked(obj) {
                        return Err("invalid room signal");
                    }
                    if reset_demolition && room.demolition_part(obj) {
                        continue;
                    }
                    rooms
                        .entry(key)
                        .or_default()
                        .motion
                        .pending
                        .push(match signal {
                            Signal::Use => Trigger::Use(index, PlayerId::HOST),
                            Signal::Destroy => Trigger::Destroy(index, PlayerId::HOST),
                        });
                }
            }
            let mut summoned = BTreeSet::new();
            let mut arrival_slots = BTreeSet::new();
            for change in saved.objects {
                if !change.persists_in(room) {
                    continue;
                }
                let (body, gear) = change
                    .code
                    .split_once("/gear/")
                    .map_or((change.code.as_str(), None), |(body, id)| (body, Some(id)));
                let (body, species) = body
                    .split_once("/species/")
                    .map_or((body, None), |(owner, id)| (owner, Some(id)));
                let (owner, profile) = body
                    .split_once("/mount/")
                    .map_or((body, None), |(owner, id)| (owner, Some(id)));
                let i = if let Some(slot) = codes.get_mut(owner).filter(|s| !s.applied) {
                    slot.applied = true;
                    let i = slot.index;
                    let obj = &mut room.objects[i];
                    if let Some(id) = species {
                        if !obj.allows_species(id) {
                            return Err("invalid saved species");
                        }
                        obj.use_species(region.encounters.get(id).ok_or("missing saved species")?);
                        obj.initialize_unit(None);
                    }
                    i
                } else if owner.contains('/') {
                    // Flash persists authored placements only. A temporary actor
                    // has no corresponding record, including its weapon and brood.
                    if matches!(purpose, Restore::Flash) {
                        continue;
                    }
                    // A summoned bloat3 can die and leave live offspring.
                    // The dead parent is omitted, but its source and slot
                    // still have to pass the same checks as a living spawn.
                    // Both slot numbers use the canonical decimal spelling.
                    let serial = |s: &str| s.parse::<u16>().ok().filter(|i| i.to_string() == s);
                    let (entry, offspring) = if let Some((parent, digit)) =
                        owner.rsplit_once("/bloat0/")
                        && parent.contains('/')
                    {
                        (parent, Some(serial(digit).ok_or("invalid brood slot")?))
                    } else {
                        (owner, None)
                    };
                    // Spawn records follow their parent, so a nested code
                    // identifies the actual previous form, not just its root.
                    let (path, tail) = entry.rsplit_once('/').ok_or("missing encounter source")?;
                    let (source, kind, slot) = if let Some((source, kind)) = path.rsplit_once('/') {
                        (
                            source,
                            kind,
                            Some(serial(tail).ok_or("invalid encounter slot")?),
                        )
                    } else {
                        (path, tail, None)
                    };
                    let Some(parent) = codes.get(source) else {
                        if change.orphaned_hatchling() {
                            crate::play::save::recovery::warn(format_args!(
                                "Skipping orphaned hatchling in {}/{}: {}",
                                room.region, room.name, change.code
                            ));
                            continue;
                        }
                        return Err("missing encounter source");
                    };
                    let index = parent.index;
                    let source = &room.objects[index];
                    let split = crate::creature::nest::next_form(source).is_some();
                    if index >= authored && !split {
                        return Err("invalid nested encounter");
                    }
                    let local = slot.map(u8::try_from).transpose();
                    let container = parent.released.is_some_and(|pool| {
                        local.is_ok_and(|i| crate::play::encounters::valid_release(pool, kind, i))
                    });
                    let nest = local
                        .ok()
                        .flatten()
                        .is_some_and(|i| crate::creature::nest::valid_child(source, kind, i));
                    let arrival = source.reinforcement.as_deref().filter(|source| {
                        slot.is_some_and(|i| source.accepts_arrival(room, kind, i))
                    });
                    if !(container || nest || arrival.is_some())
                        || species.is_some()
                        // Nests reuse slots while older clutches survive. A
                        // container releases one mother, which may be elite.
                        || offspring.is_some_and(|i| {
                            kind != "bloat3"
                                || !nest && i >= u16::from(crate::creature::nest::MAX_CLUTCH)
                        })
                        || !summoned.insert((index, slot, offspring))
                        || change.at_stop
                        || arrival.is_some() && !arrival_slots.insert(slot)
                        || change.lock.is_some()
                    {
                        return Err("invalid encounter source");
                    }
                    let kind = if offspring.is_some() { "bloat0" } else { kind };
                    let mut obj = region
                        .encounters
                        .get(kind)
                        .ok_or("unknown encounter")?
                        .clone();
                    obj.code = owner.to_owned();
                    obj.summoned = true;
                    if change.state.is_some() && !obj.is_turret() {
                        return Err("invalid encounter interaction");
                    }
                    let level = if let Some(gate) = arrival {
                        gate.difficulty
                    } else if nest && let Some(actor) = &source.actor {
                        actor.difficulty
                    } else {
                        region.run.as_ref().map_or_else(
                            || {
                                pip.loot_pools
                                    .get(&room.region)
                                    .map_or(0., |p| p.difficulty)
                            },
                            |run| run.room_difficulty(room, key, region.difficulty_per_row),
                        )
                    };
                    room.prepare_arrival(&mut obj, level);
                    if nest && kind == "vortex" {
                        obj.inherit_deployment(source);
                    }
                    let anchor = if source.reinforcement.is_some() {
                        crate::room::Reinforcement::anchor(source, &obj).into()
                    } else {
                        Vec2::from(source.center)
                    };
                    obj.center = room.resident_center(anchor, obj.size.into()).into();
                    let child = room.objects.len();
                    codes.entry(obj.code.clone()).or_insert(EncounterSource {
                        index: child,
                        applied: true,
                        released: None,
                    });
                    room.objects.push(obj);
                    if split {
                        crate::creature::nest::inherit_goal(room, index, child);
                    }
                    child
                } else {
                    return Err("unknown or duplicate saved object");
                };
                if let Some(profile) = profile {
                    let variant = profile
                        .parse::<u8>()
                        .map_err(|_| "invalid turret profile")?;
                    let mount = room.objects[i]
                        .actor
                        .as_mut()
                        .and_then(|a| a.mount.as_mut())
                        .ok_or("missing turret mount")?;
                    if !crate::room::TURRET_PROFILES.contains(&variant)
                        || mount.variant.is_some_and(|v| v != variant)
                    {
                        return Err("invalid turret profile");
                    }
                    mount.variant = Some(variant);
                }
                if let Some(id) = gear {
                    let actor = room.objects[i].actor.as_mut().ok_or("invalid gear owner")?;
                    actor.equipped = actor.saved_gear(id)?;
                    equipped.insert((key, i));
                }
                let pool = room.objects[i].pool;
                let base = &room.objects[i];
                // A rebuilt wall needs its charge back. Keep the rolled rank,
                // including in unfinished trials on procedural floors.
                let change = if reset_demolition && room.demolition_part(base) {
                    let Some(delta) = change.rebuild_demolition(base) else {
                        continue;
                    };
                    delta
                } else if rebuild_fixed {
                    change.rebuild_fixed(base)
                } else {
                    change
                };
                let outcome = change.outcome;
                change.apply(room, i)?;
                if let Outcome::Fired(fired) = outcome {
                    room.objects[i].restore_trap_shots(fired, pip)?;
                }
                let obj = &room.objects[i];
                let released = if obj.all_action == "robocell" {
                    obj.triggered
                } else {
                    obj.opened && !obj.has_loot()
                };
                if let Some(pool) = pool
                    && obj.kind == Kind::Container
                    && released
                {
                    codes.get_mut(&obj.code).unwrap().released = Some(pool);
                }
            }
            let exploration = visit.and_then(|v| Arc::unwrap_or_clone(v).restore(room));
            crate::play::events::clear_transient_switches(room);
            room.close_trial_exits();
            if matches!(purpose, Restore::Flash) {
                continue;
            }
            room.settle_detached_turrets();
            // Breaches determine the waterline before visibility is restored.
            room.advance_water(room.tiles.len() as f32);
            if let Some(field) = exploration {
                vision.remember(key, room, field);
            }
        }
        for (&key, room) in &mut region.rooms {
            if let Some(trial) = &room.trial {
                if names.contains_key(&room.name) {
                    let items = Journey::populate_room(
                        room,
                        &region.encounters,
                        &self.triggers,
                        &mut fastrand::Rng::new(),
                    )?;
                    if !items.is_empty() {
                        drops.insert(key, items);
                    }
                    continue;
                }
                if trial.closed {
                    room.release_trial_abilities();
                    crate::play::trials::retire_prizes(room);
                } else {
                    crate::play::trials::prepare(room, &self.triggers);
                }
            }
            for (i, object) in room.objects.iter().enumerate() {
                if object
                    .device
                    .as_ref()
                    .is_some_and(|device| device.rank == 0)
                    || object.kind == Kind::Mine && object.trap.is_none()
                {
                    return Err("missing saved mechanism");
                }
                if object.actor.as_ref().is_some_and(|a| !a.gear.is_empty())
                    && !equipped.contains(&(key, i))
                {
                    return Err("missing saved equipment");
                }
            }
        }
        if revisit {
            for (key, code) in self.pits {
                if let Some(room) = region.rooms.get_mut(&key)
                    && let Some(obj) = room.objects.iter_mut().find(|o| o.code == code)
                {
                    obj.fall_in_pit();
                }
            }
        }
        region.name_elites();
        let checkpoint = checkpoint_room.and_then(|at| {
            let (_, code) = self.checkpoint.as_ref()?;
            let room = region.rooms.get(&at)?;
            let point = room
                .objects
                .iter()
                .find(|o| &o.code == code && o.kind == Kind::Checkpoint && o.opened)?;
            let feet = point.checkpoint_feet();
            room.contains_point(feet).then_some((at, feet))
        });
        if let Some((name, code)) = self.checkpoint
            && checkpoint.is_none()
        {
            recovery::warn(format_args!(
                "{} {name}: checkpoint {code} unavailable, using entrance",
                self.region
            ));
        }
        let at = checkpoint.map_or(region.start, |(at, _)| at);
        let room = region.rooms.remove(&at).ok_or("unknown return room")?;
        let floor = drops.remove(&at).unwrap_or_default();
        let journey = Journey {
            scene: RoomState {
                at,
                ..Default::default()
            },
            campaign: Shared::from(CampaignState {
                triggers: self.triggers,
                ..Default::default()
            }),
            land: Box::new(super::LandState {
                region_id: room.region.clone(),
                loot_level: self.loot_level,
                region,
                checkpoint,
                rooms,
                drops,
                ..Default::default()
            }),
        };
        if matches!(purpose, Restore::Load(_)) {
            let feet = journey
                .arrival_feet(&room, false)
                .ok_or("missing return point")?;
            vision.enter(&room, at, &Player::new(feet));
        }
        Ok((journey, room, vision, floor))
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/play/journey/save.rs"]
mod tests;
