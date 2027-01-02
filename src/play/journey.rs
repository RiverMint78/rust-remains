//! Unloaded rooms keep their mutable world state. ECS identities are local to
//! one visit. Player entities and their inventories live across transitions.
use super::*;
use crate::{
    creature::{Brain, Emergence, Group, Pursuit, Remains, Resistance, Turret},
    pip_data::PipData,
    room::{ActorSpec, BodyPlacement, Lock, Object, Region},
};
use bevy::ecs::{change_detection::Tick, system::SystemChangeTick};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(feature = "coop")]
pub(super) mod active;
mod alarm;
#[cfg(feature = "client")]
mod difficulty;
mod dynamics;
#[cfg(all(feature = "client", feature = "coop"))]
mod view;
#[cfg(feature = "client")]
pub(crate) use difficulty::rescale_difficulty;
#[cfg(feature = "client")]
mod evacuation;
pub(super) mod offscreen;
mod rigid;
mod scheduler;
#[cfg(all(test, feature = "client"))]
#[path = "../../tests/unit/play/journey/settled.rs"]
mod settled;
pub(super) mod transfer;
use crate::room::RoomKey;
pub(crate) use transfer::depart_creature;
#[cfg(feature = "client")]
mod save;
mod supplies;
#[cfg(feature = "client")]
pub(crate) use save::JourneySave;

// Room-local entity handles are retired on departure. Active and sleeping
// offscreen rooms share the same component snapshot.
#[derive(Default)]
pub(super) struct ResidentsAtRest {
    pub creatures: BTreeMap<usize, SleepingCreature>,
    pub turrets: BTreeMap<usize, SleepingTurret>,
    // Only newly arrived units have a fade. Advance those few timers even
    // when every body in the room is at rest.
    pub arrivals: BTreeMap<usize, Emergence>,
    pub motion: RoomMotion,
    pub(super) after: offscreen::Window,
    pub(super) handoff: Option<Box<Handoff>>,
}

// An occupied room can change ECS worlds when the host crosses a seam.
// These clocks belong to the current visit only, never to a sleeping room.
#[derive(Default)]
pub(super) struct Handoff {
    score: CombatScore,
    last_spotted: Option<RoomKey>,
    ambush: bool,
    pub(super) boss: Option<usize>,
    pub(super) closing: BTreeMap<usize, events::AutoClose>,
    pub(super) emitters: BTreeMap<usize, electrical::Emitter>,
    pub(super) training: BTreeMap<usize, crate::creature::Ailments>,
}

impl ResidentsAtRest {
    pub(super) fn resume_signals(&mut self, commands: &mut Commands) {
        for event in self.motion.pending.drain(..) {
            commands.write_message(event);
        }
    }

    pub(super) fn stop_pursuits(&mut self) {
        self.motion.scene = None;
        for projectile in &mut self.motion.projectiles {
            projectile.entrance = None;
        }
        self.after.forget_entrances();
        // A siren may have woken residents without a departure or a shot.
        for unit in self.creatures.values_mut() {
            unit.brain.rest_pursuit();
        }
    }
}

// The casing, once deployed, keeps its remaining HP even if lifted again.
struct ParkedToss {
    item: toss::Toss,
    hp: Option<Health>,
    entrance: Option<Pursuit>,
}

// Box.setNull leaves the ordinary body and Interact.move timers alone.
// Location.resetUnits also retains ordinary corpses until destroyed.
#[derive(Default, Resource)]
pub(super) struct RoomMotion {
    status_clock: hazards::ContactClock,
    scene: Option<Box<rigid::Scene>>,
    revision: Option<u32>,
    support_lost: bool,
    pub contacts: overlap::RoomContacts,
    pub resting: BTreeMap<usize, (boxes::rest::Pose, boxes::rest::Supports)>,
    pub boxes: BTreeMap<usize, (LinearVelocity, AngularVelocity, Falling)>,
    pub tracks: BTreeMap<usize, (Vec2, platforms::Travel)>,
    projectiles: Vec<ParkedToss>,
    pending: Vec<Trigger>,
    corpses: Vec<(Prop, SleepingCreature, Remains)>,
    pub sensors: BTreeMap<usize, hazards::Clock>,
    pub devices: BTreeMap<usize, devices::Clock>,
}

impl RoomMotion {
    fn add_projectile(&mut self, item: toss::Toss, hp: Option<Health>, entrance: Option<Pursuit>) {
        self.projectiles.push(ParkedToss { item, hp, entrance });
    }

    fn keep_body(
        &mut self,
        prop: Prop,
        position: Position,
        brain: Brain,
        resistance: Resistance,
        remains: Remains,
    ) {
        // Keep the original damage cursor: ordinary deaths have paid out,
        // while a reforming zombie still has an outstanding defeat.
        let unit = SleepingCreature {
            position,
            health: Health(0.),
            brain,
            resistance,
            exposure: None,
        };
        self.corpses.push((prop, unit, remains));
    }

    fn restore_bodies(&mut self, commands: &mut Commands, room: &Room) {
        self.corpses.retain(|(prop, _, _)| {
            room.objects
                .get(prop.0)
                .is_some_and(|obj| obj.kind == Kind::Creature && obj.enabled && obj.hp == 0.)
        });
        commands.spawn_batch(
            std::mem::take(&mut self.corpses)
                .into_iter()
                .map(|(prop, unit, body)| (prop, unit.components(), body)),
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Boundary {
    Passage(RoomKey, Vec2),
    Fall,
}

#[derive(Clone, Copy)]
pub(super) struct Passage {
    to: RoomKey,
    feet: Vec2,
    arrival: Arrival,
}

#[derive(Clone, Copy)]
enum Arrival {
    Crossing,
    Door {
        kind: Kind,
        slot: usize,
        owner: PlayerId,
    },
    Recall,
    Relocate,
    Script,
}

pub(super) struct SleepingCreature {
    pub position: Position,
    pub health: Health,
    pub brain: Brain,
    pub resistance: Resistance,
    pub exposure: Option<health::Susceptible>,
}

impl SleepingCreature {
    fn components(self) -> (Position, Health, Brain, Resistance) {
        (self.position, self.health, self.brain, self.resistance)
    }

    pub(super) fn spawn<'a>(
        self,
        commands: &'a mut Commands,
        prop: Prop,
    ) -> bevy::ecs::system::EntityCommands<'a> {
        let exposure = self.exposure;
        let mut actor = commands.spawn((prop, self.components()));
        if let Some(subject) = exposure {
            actor.insert(subject);
        }
        actor
    }
}

pub(super) struct SleepingTurret {
    pub position: Position,
    pub mount: Turret,
    pub resistance: Resistance,
    pub travel: Option<platforms::Travel>,
}

impl Lock {
    // Land.setLocDif scales locks and mechanisms differently.
    fn scaled_level(&self, roll: f32) -> i32 {
        let extra = match self.kind {
            1 | 2 => (0.3 + roll) * (self.difficulty * 0.7),
            _ => roll * (self.difficulty / 4.),
        };
        (self.base + extra).min(100.).floor() as i32
    }

    fn mastery_at(level: i32, roll: f32) -> u8 {
        ((level - 2).max(0) as f32 * roll / 3.2).round().min(5.) as u8
    }

    fn adjust_level(&self, level: i32, halve: bool, bonus: i32) -> i32 {
        match self.kind {
            // Only the authored lock can be key-only. Scaling and the
            // separate fractional roll can both push a random level to 100.
            1 | 2 if self.base < 100. && (self.difficulty > 0. || self.boost) => {
                let ordinary = if halve { (level + 1) / 2 } else { level };
                let extra = if self.boost && level > 0 && self.low == 0. {
                    bonus
                } else {
                    0
                };
                // 20 trained ranks plus four permanent equipment ranks.
                const MAX_SKILL: i32 = 24;
                (ordinary.min(MAX_SKILL - 2) + extra).min(MAX_SKILL)
            }
            _ if level >= 100 => 100,
            1 | 2 if halve => ((level + 1) / 2).min(24),
            1 | 2 => level.min(24),
            _ => level.min(7),
        }
    }

    fn generate(&mut self, rng: &mut fastrand::Rng) {
        if self.base == 0. && self.difficulty == 0. {
            return;
        }
        // Interact rolls fractional levels independently, even if the
        // lockch roll failed. A 1.5 lock can therefore yield 0, 1 or 2.
        let mut level = if rng.f32() < self.chance {
            self.scaled_level(rng.f32())
        } else {
            0
        };
        if rng.f32() < self.base.fract() {
            level += 1;
        }
        let bonus = if self.boost && rng.f32() < 0.2 {
            rng.i32(2..=3)
        } else {
            0
        };
        level = self.adjust_level(level, rng.f32() < self.low, bonus);
        if matches!(self.kind, 1 | 2) && (3..100).contains(&level) && self.mastery == 0 {
            self.mastery = Self::mastery_at(level, rng.f32());
        }
        self.initial = level as u8;
        self.level = level;
    }
}

/// The world map starts an expedition. A checkpoint or a scripted exit
/// re-enters the existing land. Neither one implies taking the next floor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LandEntry {
    Transfer(Option<RoomKey>),
    Exit(Option<RoomKey>),
    Encounter {
        flag: String,
        passed: bool,
    },
    Checkpoint,
    #[cfg(feature = "client")]
    WorldMap,
    #[cfg(feature = "client")]
    ReturnRune,
    NextFloor,
}

/// One journey per map. Only the world running that map has this resource.
/// Other occupied rooms keep their own RoomState between simulation steps.
#[derive(Default, Resource)]
pub struct Journey {
    pub scene: RoomState,
    pub campaign: Shared<CampaignState>,
    pub land: Box<LandState>,
}

#[derive(Default)]
pub struct LandState {
    pub region: Region,
    // The active room is removed from Region. A single-room land can
    // therefore have no remaining room from which to infer its name.
    region_id: String,
    /// Land level for limited drops stays constant across visits.
    pub(super) loot_level: u32,
    pub(crate) travel: Option<(String, LandEntry)>,
    // Keep the local respawn available until a transfer to the clinic commits.
    pub(super) respawn_pending: bool,
    pub checkpoint: Option<(RoomKey, Vec2)>,
    // Land.aliAlarm outlives the current room but not a new land instance.
    pub(crate) alicorn_alarm: bool,
    drops: BTreeMap<RoomKey, Vec<Drop>>,
    // Only this expedition retains motion and fuses. A regenerated land
    // and a disk restore both start with a fresh Journey.
    rooms: BTreeMap<RoomKey, ResidentsAtRest>,
    // Reuse the initialized Avian schedules of the room just entered.
    // No live body or contact survives a return to the pool.
    idle_physics: Option<Box<rigid::Scene>>,
    schedule: scheduler::RoomSchedule,
    #[cfg(feature = "client")]
    evacuation: Option<Box<evacuation::Evacuation>>,
    traffic: transfer::Traffic,
    #[cfg(feature = "coop")]
    transits: Vec<active::Transit>,
    #[cfg(any(feature = "client", feature = "coop"))]
    pub(super) survey: vision::Survey,
    bosses: BTreeMap<RoomKey, BTreeMap<usize, SleepingCreature>>,
}

/// Shared by the expedition and occupied camps. The save format remains a
/// separate projection of the persistent parts of this state.
#[derive(Default)]
pub struct CampaignState {
    /// Persistent story flags, including quest starts and one-shot item lessons.
    pub triggers: BTreeSet<String>,
    #[cfg(feature = "coop")]
    pub(crate) party: coop::Party,
    pub notes: Vec<String>,
    /// A recorded zero also reveals the entry for a rescued phoenix.
    pub defeats: BTreeMap<String, u32>,
    pub(crate) objectives: quests::QuestProgress,
    /// Current session reservations, including unclaimed rolls on the floor.
    /// Permanent pickup counts live in the corresponding trigger.
    pub(crate) book_drops: BTreeMap<String, u32>,
    /// Unlocked floors loaded without a live expedition. Once entered, the
    /// running floor owns its progress until the next save.
    #[cfg(feature = "client")]
    pub(crate) stages: BTreeMap<String, u8>,
    pub(crate) runs: BTreeMap<String, crate::room::expedition::Run>,
    #[cfg(feature = "client")]
    pub(crate) trial_plans: BTreeMap<String, crate::room::expedition::TrialPlan>,
    pub(crate) base: Option<String>,
    pub(crate) expedition: Option<String>,
    pub(crate) vendors: crate::play::trade::VendorLedger,
    #[cfg(feature = "client")]
    pub(crate) visited: BTreeMap<String, JourneySave>,
}

impl CampaignState {
    pub(super) fn mark_passed(&mut self, region: &str) {
        self.triggers.insert(format!("passed_{region}"));
    }

    pub(super) fn reach_home(&mut self) {
        self.base = Some(Journey::HOME.into());
        self.triggers.insert("rbl_visited".into());
        self.triggers.remove("noreturn");
        self.triggers.remove("nomed");
    }

    #[cfg(feature = "client")]
    pub(crate) fn unlocked_stage(&self, id: &str) -> Option<u8> {
        self.runs
            .get(id)
            .map(crate::room::expedition::Run::unlocked_stage)
            .or_else(|| self.stages.get(id).copied())
    }

    /// Flash records a visit independently of whether the floor can be restored.
    #[cfg(feature = "client")]
    pub(crate) fn visited_land(&self, id: &str) -> bool {
        self.visited.contains_key(id)
            || self.unlocked_stage(id).is_some()
            || self.triggers.contains(&format!("{id}_visited"))
    }

    /// The world map tracks the whole location, independent of individual floor exits.
    pub(crate) fn land_cleared(&self, id: &str) -> bool {
        self.triggers.contains(&format!("passed_{id}"))
    }

    pub(super) fn run_difficulty(&self, room: &Room, at: RoomKey, per_row: f32) -> Option<f32> {
        self.runs
            .get(&room.region)
            .map(|run| run.room_difficulty(room, at, per_row))
    }
}

/// Runtime state of one occupied room. Entity IDs never leave its world.
#[derive(Default, Resource)]
pub struct RoomState {
    cliff_rescue: Option<(RoomKey, Vec2)>,
    pub at: RoomKey,
    passage: Option<Passage>,
    battle: smallvec::SmallVec<[f32; 2]>,
    pub(crate) boss: Option<Entity>,
    surface_ambush: bool,
    pub(super) material_sounds: strike::MaterialSounds,
    last_spotted: Option<RoomKey>,
    pub(crate) score: CombatScore,
    pub(super) alert: encounters::Alert,
    // Terrain and velocity writeback observed by the active room's solver.
    last_solve: Option<(u32, Tick)>,
}

impl Object {
    fn is_bystander(&self) -> bool {
        self.kind == Kind::Npc
            && !self.interactive
            && self.condition.is_empty()
            && self.id.starts_with("ponpon/")
    }

    fn remember_position(&mut self, center: [f32; 2]) {
        // An observed pose is authoritative even if it exactly equals the
        // authored one. Its support may have moved or just been removed.
        if self.body && matches!(self.placement, BodyPlacement::Original) {
            self.placement = BodyPlacement::Moved {
                origin: self.center,
            };
        }
        self.center = center;
    }

    // The dormant slot must stay dead. Postmortem damage and resurrection
    // still need its full, difficulty-adjusted HP on the next visit.
    fn remember_corpse(&mut self) {
        let full = self.full_health();
        self.hp = 0.;
        if let Some(actor) = &mut self.actor {
            actor.spawn_hp = Some(full);
        }
    }

    // A reforming corpse still owes its defeat, loot and script.
    fn progress_hp(&self, health: Option<&Health>, remains: Option<&Remains>) -> f32 {
        if remains.is_some_and(Remains::reforming) {
            self.full_health()
        } else {
            health.map_or(self.hp, |hp| hp.0)
        }
    }

    fn remember_health(&mut self, hp: f32) {
        // A practice hit can still be visible until the next actor tick.
        // It must never become the dummy's new maximum on a save or exit.
        if self.kind == Kind::Training {
            return;
        }
        if self.kind == Kind::Creature || self.is_turret() {
            let full = self.full_health();
            if let Some(actor) = &mut self.actor {
                actor.spawn_hp = (hp > 0. && hp < full).then_some(full);
            }
        }
        self.hp = hp;
    }

    // Unit.setNull restores ordinary residents after a longer absence.
    fn keeps_boss_wounds(&self, base: bool) -> bool {
        !base && self.is_boss() && self.actor.as_ref().is_none_or(|a| a.campaign < 2)
    }

    fn leave_alive(&mut self, hp: f32, base: bool) {
        let hp = if self.keeps_boss_wounds(base) {
            hp
        } else {
            if self.has_second_life() {
                self.triggered = false;
            }
            self.full_health()
        };
        self.remember_health(hp);
    }

    // Keep the authored anchor, alarm and loot, replacing only the body
    // chosen from Location.randomCid and its corresponding unit stats.
    fn use_species(&mut self, unit: &Object) {
        self.center[1] += (unit.size[1] - self.size[1]) * 0.5;
        self.id.clone_from(&unit.id);
        self.label.clone_from(&unit.label);
        self.size = unit.size;
        self.hp = unit.hp;
        self.xp = unit.xp;
        self.mass = unit.mass;
        // putLoc assigns the side of a mine from its location, after
        // randomCid has chosen the payload. Keep it on a saved reroll too.
        let robot_mine = self.hazard.as_ref().is_some_and(|h| h.robot_mine);
        self.hazard.clone_from(&unit.hazard);
        if let Some(hazard) = &mut self.hazard {
            hazard.robot_mine = robot_mine;
        }
        if let (Some(actor), Some(source)) = (&mut self.actor, &unit.actor) {
            if actor.ai.is_empty() {
                actor.ai.clone_from(&source.ai);
            }
            actor.guide = source.guide;
            actor.elite_names.clone_from(&source.elite_names);
            actor.gear.clone_from(&source.gear);
            actor
                .gear
                .retain(|choice| choice.difficulty <= actor.difficulty);
        }
    }
}

impl ActorSpec {
    pub(super) fn choose_gear(&mut self, rng: &mut fastrand::Rng) {
        self.equipped = self
            .gear
            .iter()
            .find(|choice| choice.chance >= 1. || rng.f32() < choice.chance)
            .map(|choice| {
                if self.hero == 1
                    && let Some(arm) = choice.elite
                    && rng.f32() < arm.chance
                {
                    arm.equip(&choice.item)
                } else {
                    choice.item.clone()
                }
            });
    }
}

impl Room {
    /// The camp keeps the state of its workstations and containers, but
    /// starts each visit with the authored furniture layout.
    fn resets_furniture(&self, index: usize) -> bool {
        let obj = &self.objects[index];
        self.camp_base() && obj.body && !obj.absent_body() && obj.path.is_none() && !obj.summoned
    }

    // The camp's selectable fights occupy their own planes inside rbl.
    // They share the clinic and the return point of the main camp.
    fn camp_challenge(&self) -> bool {
        self.region == Journey::HOME && self.trial.as_ref().is_some_and(|trial| trial.combat)
    }

    pub(crate) fn encounter_boss(&self, index: usize) -> bool {
        let obj = &self.objects[index];
        obj.boss_role()
            && obj.combat_target()
            && Group::of(obj).is_some_and(|g| g.rival(Group::Player))
    }

    /// For rooms at rest. In the foreground Health belongs to the ECS.
    pub(crate) fn has_live_boss(&self) -> bool {
        self.objects
            .iter()
            .enumerate()
            .any(|(i, obj)| obj.hp > 0. && self.encounter_boss(i))
    }

    // A destination may be cleared through another entrance. Empty rooms
    // and encounters with even one remaining commander still need their hint.
    fn completed_encounter(&self) -> bool {
        if let Some(trial) = &self.trial {
            return trial.closed;
        }
        let mut bosses = self.objects.iter().filter(|o| o.boss_role()).peekable();
        bosses.peek().is_some() && bosses.all(|o| o.hp <= 0.)
    }

    pub(super) fn refresh_residents(&mut self, journey: &Journey, returning: bool) {
        for obj in &mut self.objects {
            if obj.absent_body() {
                continue;
            }
            if obj.sign && journey.completed_entrance(obj) {
                obj.sign = false;
            }
            // Unit chooses an initial side once if the placement omitted
            // turn. Keep that choice on subsequent visits to this room.
            if obj.kind == Kind::Npc
                && let Some(actor) = &mut obj.actor
                && actor.facing == 0
            {
                actor.facing = if fastrand::bool() { 1 } else { -1 };
            }
            // Unit.addVisual checks @trig once on entry. A script may change
            // the flag during the encounter without removing its living actor.
            if obj.kind == Kind::Creature && !obj.condition.is_empty() {
                obj.enabled = journey.campaign.read().triggers.contains(&obj.condition);
            } else if !returning && obj.is_bystander() {
                // UnitPonPon.setNull keeps the crowd on an immediate round trip.
                obj.enabled = fastrand::f32() < 0.4;
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct CombatScore {
    current: Option<crate::creature::CombatTrack>,
    frames: f32,
    ending: bool,
}

impl CombatScore {
    fn sighted(&mut self, track: &crate::creature::CombatTrack) {
        if self.current.as_ref().is_some_and(|active| {
            active.name != track.name
                && (active.priority, active.boss) >= (track.priority, track.boss)
        }) {
            return;
        }
        if self
            .current
            .as_ref()
            .is_none_or(|active| active.name != track.name)
        {
            self.current = Some(track.clone());
        }
        self.ending = false;
        self.frames = if track.boss { 10_000. } else { 210. };
    }

    pub(crate) fn boss_defeated(&mut self, track: &crate::creature::CombatTrack) {
        self.current = Some(track.clone());
        self.frames = 90.;
        self.ending = true;
    }

    fn advance(&mut self, dt: f32) {
        if self.current.is_some() {
            self.frames -= dt;
            if self.frames <= 0. {
                *self = default();
            }
        }
    }

    #[cfg(any(feature = "client", test))]
    pub(crate) fn track(&self, fixed: bool) -> Option<&str> {
        self.current
            .as_ref()
            .filter(|_| !fixed || self.ending)
            .map(|t| t.name.as_str())
    }
}

/// Script flags use a bare key for 1 and key=value for later stages.
/// The sorted set also contains unnumbered event and supply markers.
pub(super) fn trigger_value(flags: &BTreeSet<String>, key: &str) -> i32 {
    if flags.contains(key) {
        return 1;
    }
    use std::ops::Bound::{Excluded, Unbounded};
    flags
        .range::<str, _>((Excluded(key), Unbounded))
        .take_while(|flag| flag.starts_with(key))
        .find_map(|flag| flag.strip_prefix(key)?.strip_prefix('=')?.parse().ok())
        .unwrap_or(0)
}

pub(super) fn set_trigger(flags: &mut BTreeSet<String>, key: &str, value: &str) {
    flags.retain(|flag| flag != key && flag.split_once('=').is_none_or(|(id, _)| id != key));
    match value {
        "0" | "" => {}
        "1" => {
            flags.insert(key.to_owned());
        }
        _ => {
            flags.insert(format!("{key}={value}"));
        }
    }
}

pub(super) fn record_limited_pickup(flags: &mut BTreeSet<String>, name: &str) {
    let count = trigger_value(flags, name).saturating_add(1);
    set_trigger(flags, name, &count.to_string());
}

impl RoomState {
    pub(crate) fn take_combat(&mut self, id: PlayerId) -> f32 {
        self.battle
            .get_mut(id.0 as usize)
            .map_or(0., std::mem::take)
    }

    pub(crate) fn resume_combat(&mut self, id: PlayerId, left: f32) {
        let seat = id.0 as usize;
        if seat >= self.battle.len() {
            if left == 0. {
                return;
            }
            self.battle.resize(seat + 1, 0.);
        }
        self.battle[seat] = left;
    }

    /// A pursuit or remembered target can sustain combat without a new
    /// sighting. In particular it must not spend another room's bonus.
    pub(crate) fn engage(&mut self, id: PlayerId, music: Option<&crate::creature::CombatTrack>) {
        if self.cliff_rescue.is_some() {
            return;
        }
        self.resume_combat(id, 120.);
        if let Some(track) = music {
            self.score.sighted(track);
        }
    }
}

impl Journey {
    fn reforming_slots(&self) -> impl Iterator<Item = transfer::Slot> {
        self.land.rooms.iter().flat_map(|(&at, cache)| {
            cache
                .motion
                .corpses
                .iter()
                .filter_map(move |(p, _, body)| body.reforming().then_some((at, p.0)))
        })
    }

    pub(crate) fn trigger_value(&self, key: &str) -> i32 {
        trigger_value(&self.campaign.read().triggers, key)
    }

    pub(crate) fn set_trigger(&mut self, key: &str, value: &str) {
        set_trigger(&mut self.campaign.write().triggers, key, value);
    }

    // Game.prepare assigns baseId once. Other settlements have main
    // teleporters to the mission, but never become the evacuation target.
    pub(crate) const HOME: &str = "rbl";

    // Only the active expedition has a floor exit. A camp can occupy the
    // same grid coordinates without unlocking that expedition's next floor.
    pub(super) fn clear_exit(&mut self, region: &str, at: RoomKey) {
        if self.land.region_id == region
            && self.land.region.exit == Some(at)
            && let Some(run) = self.campaign.write().runs.get_mut(region)
        {
            run.cleared = true;
        }
    }

    pub(super) fn mark_passed(&mut self, region: &str) {
        self.campaign.write().mark_passed(region);
    }

    pub(super) fn current_land_cleared(&self) -> bool {
        self.campaign.read().land_cleared(&self.land.region_id)
    }

    pub(crate) fn depart(
        &mut self,
        owner: PlayerId,
        destination: String,
        via: LandEntry,
        story: &mut StoryState,
    ) {
        if owner == PlayerId::HOST {
            self.land.travel = Some((destination, via));
            story.depart();
            return;
        }
        #[cfg(feature = "coop")]
        self.campaign
            .write()
            .party
            .guest_travel
            .push((owner, destination, via));
    }

    pub(super) fn reach_home(&mut self) {
        self.campaign.write().reach_home();
    }

    #[cfg(feature = "client")]
    fn emergency_base(&self, room: &Room, atlas: Option<&super::save::Atlas>) -> Option<String> {
        let game = self.campaign.read();
        let id = game.base.as_ref()?;
        (room.region != *id && game.visited.contains_key(id) && atlas?.includes(id))
            .then(|| id.clone())
    }

    /// Titles show the floor being entered. The world map shows the
    /// highest unlocked floor, which can be one ahead at an exit.
    #[cfg(feature = "client")]
    pub(crate) fn floor(&self, region: &str) -> Option<u32> {
        self.land.region.exit?;
        self.campaign
            .read()
            .runs
            .get(region)
            .map(|run| u32::from(run.stage) + 1)
    }

    pub(crate) fn exit_blocked(&self) -> bool {
        self.in_battle() || self.scene.alert.active()
    }

    pub(crate) fn room_locked(&self) -> bool {
        self.boss_fight() || self.scene.surface_ambush
    }

    pub(crate) fn boss_fight(&self) -> bool {
        self.scene.boss.is_some()
    }

    pub(crate) fn in_battle(&self) -> bool {
        self.boss_fight() || self.scene.battle.iter().any(|&left| left > 0.)
    }

    pub(crate) fn in_combat(&self, id: PlayerId) -> bool {
        self.boss_fight()
            || self
                .scene
                .battle
                .get(id.0 as usize)
                .is_some_and(|&left| left > 0.)
    }

    /// Record the room where contact was confirmed, independent of the
    /// observer's spawn room. An actual boss engagement also counts.
    pub(crate) fn spotted(&mut self, id: PlayerId, music: Option<&crate::creature::CombatTrack>) {
        if self.scene.cliff_rescue.is_some() {
            return;
        }
        self.scene.engage(id, music);
        if self.scene.last_spotted != Some(self.scene.at) {
            self.scene.last_spotted = Some(self.scene.at);
            self.campaign
                .write()
                .triggers
                .insert(Self::discovery_key(&self.land.region_id, self.scene.at));
        }
    }

    // Room contact and its music end here. Pursuit can keep the battle
    // timer alive across an exit.
    fn clear_encounter(&mut self) {
        self.scene.boss = None;
        self.scene.last_spotted = None;
        self.scene.score = default();
    }

    pub(crate) fn enemy_died(&mut self, id: PlayerId) {
        if let Some(left) = self.scene.battle.get_mut(id.0 as usize) {
            *left = (*left).min(30.);
        }
    }

    pub fn enter(region: Region, start: Option<RoomKey>) -> Result<(Self, Room), &'static str> {
        Self::enter_with_triggers(region, start, &BTreeSet::new())
    }

    fn populate_room(
        room: &mut Room,
        encounters: &BTreeMap<String, Object>,
        triggers: &BTreeSet<String>,
        rng: &mut fastrand::Rng,
    ) -> Result<Vec<Drop>, &'static str> {
        let mut surfaces = Vec::new();
        for (index, obj) in room.objects.iter_mut().enumerate() {
            if let Some(item) = Drop::on_surface(obj, room.template.is_some(), room.base, rng) {
                surfaces.push((index, item));
            }
            if !obj.condition.is_empty() {
                obj.enabled = false;
            }
            obj.lock.generate(rng);
            if let Some(trap) = &mut obj.trap {
                trap.generate(rng);
            }
            if obj.kind == Kind::Door && obj.opened {
                obj.disarm_open_door();
            } else {
                obj.select_terminal_security();
            }
            if let Some(device) = &mut obj.device {
                device.generate(rng);
            }
            if let Some(actor) = &obj.actor
                && !actor.variants.is_empty()
            {
                let choice = if obj.kind == Kind::Mine {
                    usize::from(rng.f32() < (actor.difficulty / 20.).min(0.75))
                } else if obj.id == "zombie5" {
                    let form = crate::room::population::canter_ghoul(actor.difficulty, rng);
                    (form - 5) as usize
                } else {
                    rng.usize(..actor.variants.len())
                };
                let id = actor
                    .variants
                    .get(choice)
                    .ok_or("missing resident variant")?;
                let species = encounters.get(id).ok_or("unknown resident variant")?;
                obj.use_species(species);
            }
            if obj.kind == Kind::Mine {
                // Mine rolls its independent mechanism after choosing a variant.
                let difficulty = obj
                    .actor
                    .as_ref()
                    .map_or(0., |a| a.difficulty)
                    .clamp(0., 5.);
                let rank = if matches!(obj.id.as_str(), "zebmine" | "balemine") {
                    rng.u8(5..=7)
                } else {
                    (1. + rng.f32() * (difficulty + 1.)).round() as u8
                };
                obj.trap = Some(crate::room::Trap::mine(rank));
            }
            obj.initialize_unit(None);
            obj.assign_garrison(&room.region);
            if let Some(actor) = &mut obj.actor {
                actor.choose_gear(rng);
                // Location.createUnit checks @trigger when generating the
                // land. Preserve the slot and gear roll for saved rooms.
                if actor
                    .exclude_trigger
                    .as_deref()
                    .is_some_and(|flag| triggers.contains(flag))
                {
                    obj.enabled = false;
                }
            }
        }
        trials::prepare(room, triggers);
        // Location.createSur uses the table's final top. Resolve it before
        // the first checkpoint, including rooms not yet visited.
        if !surfaces.is_empty() {
            let positions = boxes::rest_positions(room, &default());
            let items = surfaces.into_iter().map(|(index, mut item)| {
                item.feet += positions[index] - Vec2::from(room.objects[index].center);
                item
            });
            return Ok(items.collect());
        }
        Ok(Vec::new())
    }

    pub(super) fn enter_with_triggers(
        mut region: Region,
        start: Option<RoomKey>,
        triggers: &BTreeSet<String>,
    ) -> Result<(Self, Room), &'static str> {
        // A direct start in a level-scaled land (including a skipped
        // tutorial) has no previous location. Apply the same zero-level
        // rules as restore before rolling any of its locks or traps.
        if region.scaled_level == Some(0) {
            region.scale_land(0);
        }
        let at = start.unwrap_or(region.start);
        let mut rng = fastrand::Rng::new();
        let mut drops = BTreeMap::<_, Vec<Drop>>::new();
        for (&key, room) in &mut region.rooms {
            let items = Self::populate_room(room, &region.encounters, triggers, &mut rng)?;
            if !items.is_empty() {
                drops.insert(key, items);
            }
        }
        #[cfg(feature = "client")]
        let plan = region
            .rooms
            .iter()
            .filter_map(|(&[x, y, _], room)| {
                room.trial.as_ref().map(|trial| ([x, y], trial.id.clone()))
            })
            .collect();
        region.name_elites();
        let mut room = region.rooms.remove(&at).ok_or("unknown entry room")?;
        let spawn = room.spawn_point().ok_or("entry room has no player start")?;
        let procedural = region.run.is_some();
        // Location.createCheck(true) registers the entrance before the first
        // area scan. Only walking into a new point grants activation rewards.
        let mut checkpoint = None;
        if procedural
            && at == region.start
            && let Some(point) = room.objects.iter_mut().find(|o| {
                o.kind == Kind::Checkpoint
                    && o.enabled
                    && !o.main
                    && o.lock.level == 0
                    && o.active_trap().is_none()
                    && o.center == [spawn.x, spawn.y + o.size[1] * 0.5]
            })
        {
            point.opened = true;
            point.interactive = false;
            checkpoint = Some((at, point.checkpoint_feet()));
        }
        let runs = region
            .run
            .take()
            .map(|run| (room.region.clone(), run))
            .into_iter()
            .collect();
        let mut journey = Self {
            scene: RoomState { at, ..default() },
            campaign: Shared::from(CampaignState {
                #[cfg(feature = "client")]
                trial_plans: region
                    .exit
                    .is_some()
                    .then(|| (room.region.clone(), plan))
                    .into_iter()
                    .collect(),
                runs,
                expedition: procedural.then(|| room.region.clone()),
                ..default()
            }),
            land: Box::new(LandState {
                checkpoint,
                region_id: room.region.clone(),
                loot_level: region.scaled_level.unwrap_or(0),
                drops,
                region,
                ..default()
            }),
        };
        if room.region == Self::HOME {
            journey.reach_home();
        }
        Ok((journey, room))
    }

    /// A detector affects only a newly generated floor. Once placed,
    /// these items follow the same transfer and save path as surface loot.
    #[cfg(feature = "client")]
    pub(super) fn detect_metal(
        &mut self,
        active: &Room,
        data: &crate::pip_data::PipData,
        stats: &Vitals,
    ) {
        let chance = stats.bonuses.value("modMetal", 0.);
        if chance <= 0. {
            return;
        }
        let game = self.campaign.read();
        let Some(run) = game.runs.get(&active.region) else {
            return;
        };
        let mut rng = fastrand::Rng::new();
        for (&at, room) in self
            .land
            .region
            .rooms
            .iter()
            .chain(std::iter::once((&self.scene.at, active)))
        {
            if rng.f32() >= chance {
                continue;
            }
            let level = run.room_difficulty(room, at, self.land.region.difficulty_per_row);
            if let Some(drop) = super::loot::detected_metal(room, level, data, stats, &mut rng) {
                self.land.drops.entry(at).or_default().push(drop);
            }
        }
    }

    /// The active room transfers its floor items to ECS exactly once.
    pub(super) fn take_floor(&mut self) -> Vec<Drop> {
        self.land.drops.remove(&self.scene.at).unwrap_or_default()
    }

    pub(super) fn take_residents(&mut self, at: RoomKey) -> ResidentsAtRest {
        self.land.rooms.remove(&at).unwrap_or_default()
    }

    #[cfg(feature = "client")]
    pub(super) fn reset_visit(&mut self, id: &str, color: Option<String>) {
        let at = self.scene.at;
        self.land.rooms.remove(&at);
        self.land.bosses.remove(&at);
        self.land.drops.remove(&at);
        self.scene.passage = None;
        self.land.checkpoint = self.land.checkpoint.filter(|(key, _)| *key != at);
        self.clear_encounter();
        self.campaign
            .write()
            .triggers
            .remove(&Self::discovery_key(id, at));
        self.scene.alert = default();
        self.scene.battle.clear();
        self.scene.surface_ambush = false;
        self.land.region.colors.remove(&at);
        if let Some(color) = color {
            self.land.region.colors.insert(at, color);
        }

        // Transfers commit in FixedLast. Discard foreign slots in the room
        // being replaced. Retire any exported copy of its restored objects
        // without shifting another room's indices or waking its neighbours.
        self.land.traffic.origins.retain(|&(to, index), origin| {
            if to == at {
                return false;
            }
            if origin.0 == at {
                let obj = &mut self.land.region.rooms.get_mut(&to).unwrap().objects[index];
                obj.placement = BodyPlacement::Fallen;
                obj.enabled = false;
                obj.raised_rank = None;
                if let Some(cache) = self.land.rooms.get_mut(&to) {
                    cache.creatures.remove(&index);
                    cache.motion.remove_body(index);
                    cache.motion.sensors.remove(&index);
                    cache.motion.corpses.retain(|(p, ..)| p.0 != index);
                }
            }
            true
        });
    }

    pub(super) fn set_power(&mut self, room: &mut Room, power: crate::room::GridPower) {
        room.set_power(power);
        self.land
            .region
            .colors
            .insert(self.scene.at, power.color().into());
    }

    #[cfg(feature = "client")]
    pub fn tint(&self) -> Color {
        let [r, g, b] = crate::room::tint_rgb(
            self.land
                .region
                .colors
                .get(&self.scene.at)
                .map_or("", String::as_str),
        );
        Color::srgb(r, g, b)
    }

    pub(crate) fn other_floor(&self) -> RoomKey {
        let [x, y, z] = self.scene.at;
        [x, y, 1 - z]
    }

    fn gate_destination(&self, door: &Object) -> Option<RoomKey> {
        match door.kind {
            Kind::Trial => self
                .land
                .region
                .trial_destination(self.scene.at, &door.label),
            Kind::StageGate => self.land.region.exit,
            _ => None,
        }
    }

    fn completed_entrance(&self, door: &Object) -> bool {
        let to = if door.kind == Kind::Passage && door.id == "doorboss" {
            Some(self.other_floor())
        } else {
            self.gate_destination(door)
        };
        to.and_then(|key| self.land.region.rooms.get(&key))
            .is_some_and(Room::completed_encounter)
    }

    // Door sound, rewards and gate changes commit with the transition.
    // Simultaneous requests open the door only once.
    pub(super) fn use_door(
        &mut self,
        room: &Room,
        slot: usize,
        owner: PlayerId,
        size: Vec2,
    ) -> bool {
        let door = &room.objects[slot];
        if self.scene.passage.is_some() {
            return true;
        }
        let Some((to, feet)) = self.door_entry(room, door, size) else {
            return false;
        };
        self.scene.passage = Some(Passage {
            to,
            feet,
            arrival: Arrival::Door {
                kind: door.kind,
                slot,
                owner,
            },
        });
        true
    }

    pub(super) fn door_entry(
        &self,
        room: &Room,
        door: &Object,
        size: Vec2,
    ) -> Option<(RoomKey, Vec2)> {
        if !door.enabled || self.room_locked() {
            return None;
        }
        // Indoor doors keep their local coordinates and check the other
        // floor's clearance, just like an opening at a room boundary.
        if door.kind == Kind::Passage {
            if room.open_sky {
                return None;
            }
            let to = self.other_floor();
            let dest = self.land.region.rooms.get(&to)?;
            return Some((to, Self::entry_feet(dest, door.threshold(), size)?));
        }
        let trial = room.trial.as_ref().map(|t| t.id.as_str());
        let to = match door.kind {
            Kind::Backtrack if trial.is_some() => {
                *self.land.region.trial_origins.get(&self.scene.at)?
            }
            Kind::Backtrack => self.campaign.read().runs.get(&room.region)?.entrance?,
            Kind::StageGate if !self.campaign.read().runs.contains_key(&room.region) => {
                return None;
            }
            _ => self.gate_destination(door)?,
        };
        let dest = self.land.region.rooms.get(&to)?;
        let feet = if door.kind == Kind::Backtrack {
            dest.objects
                .iter()
                .find(|o| match trial {
                    Some(id) => o.kind == Kind::Trial && o.label == id,
                    None => o.kind == Kind::StageGate,
                })?
                .threshold()
        } else {
            dest.spawn_point()?
        };
        Some((to, feet))
    }

    #[cfg(feature = "client")]
    pub(super) fn debug_passage(&mut self, to: RoomKey, feet: Vec2) -> bool {
        if self.scene.passage.is_some()
            || to == self.scene.at
            || !self.land.region.rooms.contains_key(&to)
            || self.boss_fight() && self.land.region_id != super::debug::QUEST_HALL
        {
            return false;
        }
        self.scene.passage = Some(Passage {
            to,
            feet,
            arrival: Arrival::Relocate,
        });
        true
    }

    // Land.gotoXY is a scripted transfer to the area's spawn marker. Use
    // the regular crossing so objects, checkpoint and floor drops survive.
    pub(super) fn go_to(&mut self, [x, y]: [i32; 2]) -> bool {
        let to = [x, y, 0];
        let Some(feet) = self.land.region.rooms.get(&to).and_then(Room::spawn_point) else {
            return false;
        };
        self.scene.passage = Some(Passage {
            to,
            feet,
            arrival: Arrival::Script,
        });
        true
    }

    pub(super) fn sweeping_prizes(&self, room: &Room) -> bool {
        room.cleared_trial()
            && self
                .scene
                .passage
                .is_some_and(|p| p.owner() == PlayerId::HOST)
    }

    // The active room is the sole hole in the region. Both a real move and
    // a borrowed simulation step must put the old geometry back at its key.
    fn exchange_room(&mut self, current: &mut Room, to: RoomKey) -> Result<(), &'static str> {
        let next = self
            .land
            .region
            .rooms
            .remove(&to)
            .ok_or("unknown arrival room")?;
        self.land
            .region
            .rooms
            .insert(self.scene.at, std::mem::replace(current, next));
        Ok(())
    }

    // An explicit land coordinate takes priority over the current checkpoint
    // for this arrival only. Keep the checkpoint for ordinary returns.
    #[cfg(any(feature = "client", test))]
    pub(super) fn arrive_at(
        &mut self,
        at: RoomKey,
        room: &mut Room,
        floor: &mut Vec<Drop>,
    ) -> Result<(), &'static str> {
        if at != self.scene.at {
            self.exchange_room(room, at)?;
            let next = self.land.drops.remove(&at).unwrap_or_default();
            let previous = std::mem::replace(floor, next);
            if !previous.is_empty() {
                self.land.drops.insert(self.scene.at, previous);
            }
            self.scene.at = at;
        }
        Ok(())
    }

    pub(super) fn cliff_below(&self, room: &Room) -> bool {
        let [x, y, z] = self.scene.at;
        !room.open_sky
            && (!self.boss_fight() || room.camp_challenge())
            && (room.trial.is_some() || !self.land.region.rooms.contains_key(&[x, y + 1, z]))
            && self.recall_point(room).is_some()
    }

    pub(super) fn recall_point(&self, room: &Room) -> Option<(RoomKey, Vec2)> {
        self.land
            .checkpoint
            .filter(|(key, _)| {
                !room.camp_challenge() || !self.land.region.trial_origins.contains_key(key)
            })
            .or_else(|| {
                let start = self.land.region.start;
                let entrance = if start == self.scene.at {
                    room
                } else {
                    self.land.region.rooms.get(&start)?
                };
                Some((start, entrance.spawn_point()?))
            })
    }

    // Land.gotoLoc allows two pixels of clearance per side. Keep that
    // tolerance, but seat the full body flush with the jamb before the
    // first movement step. A narrow probe alone can leave feet in a wall.
    fn entry_feet(dest: &Room, feet: Vec2, size: Vec2) -> Option<Vec2> {
        if dest.clear_for(feet, size) {
            return Some(feet);
        }
        let half = size.x * 0.5;
        let left = (feet.x - half).ceil() + half;
        let right = (feet.x + half).floor() - half;
        [left, right]
            .into_iter()
            .filter(|x| {
                (feet.x - 2. / TILE..=feet.x + 2. / TILE).contains(x)
                    && *x >= half
                    && *x + half <= dest.columns as f32
            })
            .map(|x| vec2(x, feet.y))
            .find(|&at| dest.clear_for(at, size))
    }

    fn exit(&self, room: &Room, actor: &Player, focus: &Focus) -> Option<Boundary> {
        // The ship interior is entered by the defeat script alone.
        if room.open_sky || actor.fetter.is_some() {
            return None;
        }
        self.boundary(room, actor.feet, actor.size(room), actor.outward)
            .filter(|edge| *edge == Boundary::Fall || !focus.busy_at_passage(actor))
    }

    pub(crate) fn boundary(
        &self,
        room: &Room,
        mut feet: Vec2,
        size: Vec2,
        outward: Vec2,
    ) -> Option<Boundary> {
        let half = size.x * 0.5;
        let [x, y, z] = self.scene.at;
        // Land.gotoLoc treats each trial as a separate map. Its entrance
        // coordinates must never connect two unrelated trial interiors.
        let neighbor = |key| {
            self.land
                .region
                .rooms
                .get(&key)
                .filter(|_| room.trial.is_none())
        };
        // Unit.run tests horizontal motion first. A blocked side exit must
        // still allow the same step's fall or jump through a corner shaft.
        if outward.x != 0. {
            let target = [x + outward.x.signum() as i32, y, z];
            if let Some(dest) = neighbor(target) {
                let inset = half + 9. / TILE;
                let entry_x = if target[0] > x {
                    inset
                } else {
                    dest.columns as f32 - inset
                };
                let entry = vec2(entry_x, feet.y + 1. / TILE);
                if let Some(entry) = Self::entry_feet(dest, entry, size) {
                    return Some(Boundary::Passage(target, entry));
                }
            }
        }
        if outward.y == 0. {
            return None;
        }
        let target = [x, y - outward.y.signum() as i32, z];
        let Some(dest) = neighbor(target) else {
            return (target[1] > y).then_some(Boundary::Fall);
        };
        feet.y = if target[1] > y {
            dest.rows as f32 - size.y - 10. / TILE
        } else {
            10. / TILE
        };
        Self::entry_feet(dest, feet, size).map(|at| Boundary::Passage(target, at))
    }
}

impl Room {
    // Restored walls and narrow entrances can invalidate a player's old
    // position. Keep it if possible, otherwise find the nearest clear spot.
    #[cfg(any(feature = "client", test))]
    pub(super) fn safe_feet(&self, feet: Vec2, size: Vec2) -> Option<Vec2> {
        self.nearest_feet(feet, |at| self.clear_for(at, size).then_some(at))
    }

    pub(super) fn guarded_entry(&self) -> bool {
        self.trial.is_some() || self.objects.iter().any(|obj| obj.boss_role())
    }

    fn nearest_feet(&self, feet: Vec2, place: impl Fn(Vec2) -> Option<Vec2>) -> Option<Vec2> {
        if let Some(at) = place(feet) {
            return Some(at);
        }
        (1..self.rows)
            .flat_map(|y| (1..self.columns).map(move |x| vec2(x as f32, y as f32)))
            .filter_map(place)
            .min_by(|a, b| {
                a.distance_squared(feet)
                    .total_cmp(&b.distance_squared(feet))
            })
    }
}

#[cfg(any(test, feature = "coop"))]
impl Room {
    // Move just past each overlapping body on the same ledge. If both
    // sides are blocked, sharing the original landing is safer.
    pub(super) fn beside_entry(&self, feet: Vec2, size: Vec2, occupied: &[(Vec2, Vec2)]) -> Vec2 {
        let beside = |side: f32| {
            let mut at = feet;
            while let Some(x) = occupied.iter().find_map(|&(other, body)| {
                let gap = (size.x + body.x) * 0.5;
                (other.y < at.y + size.y
                    && at.y < other.y + body.y
                    && other.x - gap < at.x
                    && at.x < other.x + gap)
                    .then_some(other.x + side * gap)
            }) {
                let next = vec2(x, feet.y);
                let sweep = size + Vec2::X * (x - at.x).abs();
                if !self.clear_for((at + next) * 0.5, sweep)
                    || self.floor_below(next, size, 2. / TILE).is_none()
                {
                    return None;
                }
                at = next;
            }
            Some(at)
        };
        [-1., 1.]
            .into_iter()
            .filter_map(beside)
            .min_by(|a, b| (a.x - feet.x).abs().total_cmp(&(b.x - feet.x).abs()))
            .unwrap_or(feet)
    }

    fn floor_below(&self, feet: Vec2, size: Vec2, depth: f32) -> Option<Vec2> {
        let hit = self.vertical_contact(feet, size, -depth, crate::terrain::Platforms::All);
        (hit.support.is_some() && hit.y > 0.).then_some(vec2(feet.x, hit.y))
    }

    // A hovering teammate can be directly above the same cliff. Respawning
    // cancels flight, so prefer a real floor over an empty patch of air.
    pub(super) fn rescue_feet(&self, feet: Vec2, size: Vec2) -> Option<Vec2> {
        // A bigger body may need to leave a crawlspace, but never put
        // the revived player on the other side of a wall.
        let clear = |at| {
            let probe = Vec2::Y / TILE;
            self.clear_for(at, size) && self.line_open(feet + probe, at + probe)
        };
        self.nearest_feet(feet, |at| {
            self.floor_below(at, size, 1.)
                .filter(|&landing| clear(landing))
        })
        .or_else(|| self.nearest_feet(feet, |at| clear(at).then_some(at)))
    }
}

impl Focus {
    // A pending kick or a held interaction belongs to its original room.
    // Equipment changes can finish on either side of the passage.
    pub(super) fn busy_at_passage(&self, actor: &Player) -> bool {
        actor.strike.is_some() || self.working.is_some()
    }
}

#[cfg(all(test, feature = "client"))]
pub(super) fn init_transfer(world: &mut World) {
    world.init_resource::<LootRolls>();
    world.init_resource::<Time<Real>>();
    world.init_resource::<ContactGraph>();
    world.init_resource::<ranged::Flights>();
    world.init_resource::<Messages<burst::Burst>>();
}

pub(super) fn record_solve(room: Res<Room>, mut journey: ResMut<Journey>, tick: SystemChangeTick) {
    journey.scene.last_solve = Some((room.sight.revision, tick.this_run()));
}

#[derive(QueryData)]
#[query_data(mutable)]
pub(super) struct Controller {
    brain: &'static mut Brain,
    resistance: &'static Resistance,
    exposure: Option<&'static health::Susceptible>,
}

impl ControllerItem<'_, '_> {
    // Both a resident crossing a seam and a player leaving the room retire
    // the entity. Capture any pursuit before clearing its local targets.
    fn retire(mut self, position: Position, health: Health) -> SleepingCreature {
        self.brain.forget_lift();
        self.capture(position, health)
    }

    fn capture(self, position: Position, health: Health) -> SleepingCreature {
        SleepingCreature {
            position,
            health,
            brain: std::mem::take(self.brain.into_inner()),
            resistance: self.resistance.clone(),
            exposure: self.exposure.copied(),
        }
    }
}

#[derive(QueryData)]
#[query_data(mutable)]
struct LeavingProp {
    active: ActiveProp,
    creature: Option<Controller>,
    turret: Option<(&'static mut Turret, &'static Resistance)>,
    travel: Option<&'static platforms::Travel>,
    sensor: Option<&'static hazards::Clock>,
    device: Option<&'static devices::Clock>,
    closing: Option<&'static events::AutoClose>,
    emitter: Option<&'static electrical::Emitter>,
    training: Option<&'static crate::creature::Ailments>,
    body: Option<rigid::Body>,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Residents<'w, 's> {
    #[cfg(feature = "client")]
    atlas: Option<Res<'w, super::save::Atlas>>,
    flights: ResMut<'w, ranged::Flights>,
    bursts: ResMut<'w, Messages<burst::Burst>>,
    pip: Res<'w, crate::pip_data::PipData>,
    terrain: Query<'w, 's, Entity, With<Terrain>>,
    projectiles: Query<'w, 's, (&'static toss::Toss, Option<&'static Health>)>,
    tails: Query<'w, 's, &'static burst::Tail>,
    bells: Query<'w, 's, &'static traps::Ringing>,
    mines: Query<'w, 's, (&'static Prop, &'static Health), With<hazards::Clock>>,
    contacts: rigid::Contacts<'w, 's>,
    tick: SystemChangeTick,
    velocities: Query<'w, 's, (Ref<'static, LinearVelocity>, Ref<'static, AngularVelocity>)>,
    props: Query<'w, 's, LeavingProp, Without<Player>>,
}

impl Residents<'_, '_> {
    // Strike damage follows both mine updates. Resolve the blast and any
    // chain reaction in this room before consuming an exit.
    fn pending_blast(&self, room: &Room) -> bool {
        self.projectiles
            .iter()
            .any(|(_, hp)| hp.is_some_and(|hp| !hp.alive()))
            || self.mines.iter().any(|(prop, hp)| {
                let obj = &room.objects[prop.0];
                obj.kind == Kind::Mine && obj.enabled && !obj.broken && !hp.alive()
            })
    }

    pub(super) fn player_left(
        &mut self,
        journey: &mut Journey,
        id: PlayerId,
        exit: Option<(&Room, Pursuit)>,
    ) {
        if journey.scene.passage.as_ref().and_then(Passage::door_owner) == Some(id) {
            journey.scene.passage = None;
        }
        for prop in &mut self.props {
            if let Some(mut unit) = prop.creature {
                let trail = exit.map(|(room, path)| (&room.objects[prop.active.prop.0], path));
                unit.brain.player_left(id, trail);
            }
            if let Some((mut turret, _)) = prop.turret {
                turret.player_vanished(id);
            }
        }
        // A witness in an earlier room still knows only its own exit.
        // Death or teleport breaks the pursuit altogether.
        if exit.is_none() {
            for cache in journey.land.rooms.values_mut() {
                for unit in cache.creatures.values_mut() {
                    unit.brain.player_left(id, None);
                }
            }
        }
    }
}

// Both crossing a seam and leaving for the clinic retire the same ECS state.
fn park(
    land: &mut LandState,
    scene: &mut RoomState,
    room: &mut Room,
    residents: &mut Residents,
    drops: &mut loot::FloorItems,
    trail: Option<Pursuit>,
    held: &[Entity],
) {
    let from = scene.at;
    let live = land.schedule.occupied(from);
    let mut leaving = ResidentsAtRest::default();
    if live {
        leaving.handoff = Some(Box::new(Handoff {
            score: std::mem::take(&mut scene.score),
            last_spotted: scene.last_spotted,
            ambush: scene.surface_ambush,
            boss: scene
                .boss
                .and_then(|id| residents.contacts.props.get(id).ok())
                .map(|p| p.0),
            ..default()
        }));
    }
    let training = !live && room.train;
    let trial = room.trial.as_ref().filter(|_| !live);
    let motion = &mut leaving.motion;
    if !training {
        for (item, hp) in &residents.projectiles {
            if (trial.is_none() || hp.is_some())
                && let Some(item) = item.for_departure()
            {
                motion.add_projectile(item, hp.copied(), None);
            }
        }
    }
    // Location.reactivate forces a reset inside unfinished trials even
    // after an immediate round trip. Killed residents remain dead.
    let stacking = trial.is_some() && room.stacking_trial();
    let reset_trial = trial.is_some_and(|trial| !trial.closed);
    let flights = std::mem::take(&mut *residents.flights);
    let free = !training && trial.is_none();
    let trail = trail.filter(|_| free);
    if free {
        leaving.after = offscreen::Window::depart(residents);
        flights.park(&mut leaving.after.shots);
        leaving.after.alert = std::mem::take(&mut scene.alert);
    }
    // A fracture after landing invalidates support for the next step. Its
    // impulse updates Avian velocities before Sleeping is removed, so only
    // carry writes newer than the solve, never residual sleeping drift.
    let now = residents.tick.this_run();
    let (revision, since) = scene
        .last_solve
        .take()
        .unwrap_or((room.sight.revision, now));
    motion.revision = Some(revision);
    let terrain_changed = motion.terrain_changed(room);
    let impulse = |entity| {
        if !terrain_changed {
            return None;
        }
        let (velocity, spin) = residents.velocities.get(entity).ok()?;
        (velocity.last_changed().is_newer_than(since, now)
            || spin.last_changed().is_newer_than(since, now))
        .then_some((velocity.0, spin.0))
    };
    let base = room.base;
    let reset_ring = !live
        && room
            .objects
            .iter()
            .any(|actor| actor.is_blood_moon() && !actor.keeps_boss_wounds(base));
    for mut prop in &mut residents.props {
        let active = prop.active;
        let entity = active.entity;
        let index = active.prop.0;
        let pos = *active.position;
        let reset_pose = !live
            && room.resets_furniture(index)
            && !land.traffic.origins.contains_key(&(from, index));
        if let Some(visit) = &mut leaving.handoff {
            if let Some(clock) = prop.closing {
                visit
                    .closing
                    .insert(index, events::AutoClose(clock.0, clock.1));
            }
            if let Some(clock) = prop.emitter {
                visit.emitters.insert(index, *clock);
            }
            if let Some(status) = prop.training {
                visit.training.insert(index, status.clone());
            }
            if let Some(controller) = &mut prop.creature {
                controller
                    .brain
                    .relocate_target(room, &residents.contacts.props);
            }
        }
        let obj = &mut room.objects[index];
        if training && (obj.body || obj.kind == Kind::Training)
            || stacking && matches!(obj.kind, Kind::Movable | Kind::Platform | Kind::Button)
        {
            continue;
        }
        if !live && obj.in_wave() {
            // The wave is removed during room deactivation. Its slots must
            // not supply dormant actors when a new attempt reuses them.
            continue;
        }
        if reset_ring && obj.bound_blade() {
            // The reset restores the first life. Its old orbit must not
            // survive or occupy a slot when the shield breaks again.
            obj.remember_health(0.);
            continue;
        }
        let alive = active.health.copied().filter(Health::alive);
        if !reset_trial
            && let Some(timer) = active.emergence
            && alive.is_some()
        {
            leaving.arrivals.insert(
                index,
                if live {
                    timer.clone()
                } else {
                    timer.for_return()
                },
            );
        }
        if obj.is_turret()
            && let Some(health) = alive
            && let Some((ref mount, resistance)) = prop.turret
        {
            if reset_trial {
                obj.remember_health(obj.full_health());
                continue;
            }
            leaving.turrets.insert(
                index,
                SleepingTurret {
                    position: pos,
                    mount: if live {
                        mount.handoff()
                    } else {
                        mount.for_return()
                    },
                    resistance: resistance.clone(),
                    travel: prop.travel.cloned(),
                },
            );
            // A severed turret also needs the rigid body's pose and motion
            // below. Its cached controller alone never enters a land save.
            if !obj.severed() {
                obj.remember_health(health.0);
                continue;
            }
        }
        if obj.kind == Kind::Creature
            && let Some(mut controller) = prop.creature
        {
            if let Some(health) = alive {
                if live {
                    obj.remember_health(health.0);
                    leaving
                        .creatures
                        .insert(index, controller.capture(pos, health));
                    continue;
                }
                let displaced = land.respawn_pending || controller.brain.home().is_some();
                if displaced {
                    obj.remember_health(health.0);
                } else {
                    obj.leave_alive(health.0, base);
                }
                // A shelf transmitter may have fallen or ridden a moved crate.
                // Keep that location even after the short-term AI cache expires.
                if displaced || obj.shelf_transmitter() {
                    obj.remember_position(pos.0.into());
                }
                let persistent = obj.keeps_boss_wounds(base);
                if persistent || !reset_trial {
                    controller.brain.follow_exit(obj, trail);
                    let mut unit = controller.retire(pos, health);
                    if obj.is_boss() {
                        unit.brain.reenter_boss(obj, &mut unit.position, health.0);
                    }
                    let units = if persistent {
                        land.bosses.entry(from).or_default()
                    } else {
                        &mut leaving.creatures
                    };
                    units.insert(index, unit);
                }
                continue;
            }
            if let Some(body) = active.remains.filter(|body| body.intact()) {
                obj.remember_corpse();
                motion.keep_body(
                    *active.prop,
                    pos,
                    std::mem::take(controller.brain.into_inner()),
                    controller.resistance.clone(),
                    *body,
                );
                continue;
            }
        }
        if let Some(health) = active.health {
            obj.remember_health(health.0);
        }
        if reset_pose {
            // Only the live ECS pose changed. Keep authored positions
            // and don't let a released or settling body carry momentum.
            continue;
        }
        // A bite removes the collider after physics. Its fragments can
        // still be present when leaving before the next contact pass.
        if obj.kind == Kind::Snare && obj.broken {
            motion.support_lost = true;
        } else if matches!(obj.kind, Kind::Mine | Kind::Snare)
            && !obj.broken
            && alive.is_some()
            && let Some(clock) = prop.sensor
        {
            motion.sensors.insert(index, clock.clone());
        }
        if obj.timed_device()
            && let Some(clock) = prop.device
        {
            motion.devices.insert(index, clock.clone());
        }
        if obj.path.is_some()
            && prop.turret.is_none()
            && let Some(track) = prop.travel.and_then(|travel| travel.for_return(pos.0))
        {
            motion.tracks.insert(index, track);
        }
        if obj.body || obj.kind == Kind::Npc {
            obj.remember_position(pos.0.into());
        }
        obj.raised_rank = active.depth.filter(|_| obj.has_body()).map(|d| d.0);
        if obj.body
            && let Some(rotation) = active.rotation
        {
            obj.angle = rotation.as_radians();
            if let Some(body) = prop.body {
                residents.contacts.capture(
                    motion,
                    obj,
                    &active,
                    body,
                    Some(rigid::Departure {
                        held: held.contains(&entity),
                        impulse: impulse(entity).is_some(),
                    }),
                );
            }
        }
    }
    land.rooms.insert(from, leaving);
    if !live {
        if room.cleared_trial() {
            trials::retire_prizes(room);
        }
        room.reset_stack();
        events::clear_transient_switches(room);
        trials::waves::reset(room);
    }
    if !drops.is_empty() {
        let floor = land.drops.entry(from).or_default();
        floor.extend(
            drops
                .iter_mut()
                .filter(|(_, drop)| live || room.keeps_drop(drop))
                .map(|(entity, mut drop)| {
                    if let Some((velocity, spin)) = impulse(entity) {
                        drop.read_impulse(velocity, spin);
                    }
                    drop.retire(held.contains(&entity), live)
                }),
        );
        floor.sort_unstable_by_key(|drop| drop.stack);
    }
}

/// AI sightings and player hits enter the same encounter. Retain its
/// identity across attack pauses and phase changes, but never across rooms.
pub(super) fn track_encounter(
    mut journey: ResMut<Journey>,
    room: Res<Room>,
    units: Query<(Entity, &Prop, &Brain, &Health)>,
) {
    if journey.scene.cliff_rescue.is_some() {
        return;
    }
    // The surface ambush ends on the last defeat, even when the raiders
    // lose sight of the player or Calamity lands behind cover.
    let ambush = room.region == "surf"
        && !journey.campaign.read().triggers.contains("passed_surf")
        && room.objects.iter().any(|o| o.uid == "surfCalam");
    journey.scene.surface_ambush = false;
    let mut first = None;
    let mut engaged = journey.boss_fight()
        || journey.scene.last_spotted == Some(journey.scene.at) && journey.in_battle();
    for (entity, prop, brain, hp) in &units {
        if !hp.alive() {
            continue;
        }
        if ambush {
            let obj = &room.objects[prop.0];
            journey.scene.surface_ambush |= obj.kind == Kind::Creature
                && obj.combat_target()
                && Group::of(obj).is_some_and(|g| g.rival(Group::Player));
        }
        if !room.encounter_boss(prop.0) {
            continue;
        }
        // Some scripted attacks track a player before the next sight
        // check. A fight between residents must not break player stealth.
        if !engaged && let Some(id) = brain.tracked_player() {
            journey.spotted(id, None);
            engaged = true;
        }
        if first.is_none_or(|(index, _)| prop.0 < index) {
            first = Some((prop.0, entity));
        }
    }
    journey.scene.boss = first.filter(|_| engaged).map(|(_, entity)| entity);
}

// One recall clock per player. A fall uses the same motion without the
// death penalty. The campaign script retains the solo / finale clock.
#[derive(Clone, Copy, Default)]
pub(crate) struct Downed {
    pub(crate) elapsed: f32,
    pub(crate) fall: bool,
}

impl Downed {
    pub(crate) const TRANSFER: f32 = 150.;
    pub(crate) const REVIVE: f32 = 200.;
    const END: f32 = 299.;
}

#[derive(QueryData)]
#[query_data(mutable)]
pub(super) struct Passenger {
    entity: Entity,
    id: &'static PlayerId,
    actor: &'static mut Player,
    position: &'static mut Position,
    stats: &'static mut Vitals,
    collider: &'static mut Collider,
    inventory: &'static mut Inventory,
    input: &'static mut Controls,
    focus: &'static mut Focus,
    pointer: &'static mut Pointer,
    waiting: &'static mut ShortcutWait,
    aim: &'static mut ranged::Aim,
    swing: &'static mut swing::Swing,
    sats: &'static mut sats::Sats,
}

impl Object {
    fn threshold(&self) -> Vec2 {
        Vec2::from(self.center) - Vec2::Y * self.size[1] * 0.5
    }
}

impl Passage {
    fn dispatch(self, _owner: PlayerId, commands: &mut Commands) {
        commands.queue(move |world: &mut World| {
            #[cfg(feature = "coop")]
            if world.contains_resource::<coop::Rules>() {
                world.resource_mut::<Journey>().queue_crossing(_owner, self);
                return;
            }
            self.settle_trial(world);
            world.run_system_cached_with(enter_primary, self).unwrap();
        });
    }

    fn settle_trial(self, world: &mut World) {
        if world.resource::<Room>().cleared_trial() {
            world
                .run_system_cached_with(collect_trial, self.feet)
                .unwrap();
        }
    }

    fn vertical_step(self, from: RoomKey) -> Option<i32> {
        matches!(self.arrival, Arrival::Crossing).then(|| self.to[1] - from[1])
    }

    fn trail(self, room: &Room, from: RoomKey, actor: &Player) -> Option<Pursuit> {
        // Indoor doors have no edge to follow. Only physical exits leave a trail.
        (matches!(self.arrival, Arrival::Crossing)
            && room.trial.is_none()
            && !room.player_only_exits())
        .then(|| Pursuit::at_edge(room, from, self.to, actor.center(room)))
    }

    fn owner(&self) -> PlayerId {
        self.door_owner().unwrap_or(PlayerId::HOST)
    }

    fn door_owner(&self) -> Option<PlayerId> {
        match self.arrival {
            Arrival::Door { owner, .. } => Some(owner),
            _ => None,
        }
    }
}

fn activate(
    commands: &mut Commands,
    room: &mut Room,
    journey: &mut Journey,
    catalog: &Catalog,
    pip: &crate::pip_data::PipData,
) {
    let mut returning = journey.take_residents(journey.scene.at);
    let backtracking = returning.motion.revision.is_some();
    returning.motion.recycle(journey);
    if let Some(bosses) = journey.land.bosses.remove(&journey.scene.at) {
        returning.creatures.extend(bosses);
    }
    journey.clear_encounter();
    if let Some(visit) = &mut returning.handoff {
        journey.scene.score = std::mem::take(&mut visit.score);
        journey.scene.last_spotted = visit.last_spotted;
        journey.scene.surface_ambush = visit.ambush;
    } else {
        if let Some(floor) = journey.land.drops.get_mut(&journey.scene.at) {
            floor.iter_mut().for_each(Drop::cancel_pickup);
        }
        room.refresh_residents(journey, backtracking);
        journey.scene.surface_ambush = false;
    }
    journey.scene.alert = std::mem::take(&mut returning.after.alert);
    {
        let motion = &mut returning.motion;
        returning.after.finish_charges(motion, pip, catalog);
        for ParkedToss { item, hp, .. } in motion.projectiles.drain(..) {
            if let Some(hp) = hp {
                if returning.handoff.is_some() {
                    commands.spawn((Terrain, item, hp));
                } else if let Some((item, hp)) = item.for_return(hp) {
                    commands.spawn((Terrain, item, hp));
                }
            } else {
                commands.spawn((Terrain, item));
            }
        }
        motion.restore_bodies(commands, room);
    }
    spawn_environment(commands, room, journey, returning);
    let floor = journey.take_floor();
    loot::restore_floor(commands, floor);
}

pub(super) fn cross(
    mut commands: Commands,
    mut sounds: MessageWriter<Cue>,
    mut room: ResMut<Room>,
    mut journey: ResMut<Journey>,
    time: Res<Time<Fixed>>,
    mut story: ResMut<StoryState>,
    mut residents: Residents,
    party: Option<Res<PartyRules>>,
    mut players: Query<Passenger>,
) {
    let dt = time.delta_secs() * REFERENCE_HZ;
    let mut recall = None;
    let mut blast = None;
    let multiplayer = party.is_some();
    for mut player in &mut players {
        let recovered = player.stats.finish_rescue(&residents.pip, |id| {
            Focus::queue_effect_end(&mut commands, player.entity, id, false, player.position.0);
        });
        if let Some(number) = CombatNumber::healing(recovered, player.position.0, &time) {
            commands.write_message(number);
        }
        let id = *player.id;
        let defeated = player.stats.health <= 0.;
        #[cfg(feature = "coop")]
        if multiplayer
            && (player.stats.downed.is_some()
                || (defeated && !(player.stats.alicorn && id == PlayerId::HOST)))
        {
            player.advance_defeat(
                &room,
                &mut journey,
                &mut residents,
                &mut story,
                dt,
                &mut commands,
                &mut sounds,
            );
            continue;
        }
        let door = journey.scene.passage.is_some_and(|p| p.owner() == id);
        let recalling = id == PlayerId::HOST
            && (defeated || story.defeat > 0. || journey.scene.cliff_rescue.is_some());
        if !recalling && !door && player.actor.outward == Vec2::ZERO {
            continue;
        }
        let exit = (!door && player.actor.outward != Vec2::ZERO)
            .then(|| journey.exit(&room, &player.actor, &player.focus))
            .flatten();
        // A co-op fall is resolved locally even while the next map loads.
        let falling = exit == Some(Boundary::Fall);
        if !(multiplayer && falling) {
            if recalling {
                recall = Some(player.entity);
                continue;
            }
            if journey.land.travel.is_some()
                || story.game_over()
                || *blast.get_or_insert_with(|| residents.pending_blast(&room))
            {
                continue;
            }
        }
        if falling {
            if journey.boss_fight() && !room.camp_challenge() {
                player.block_exit(&room, true, "info/noOutLoc");
                continue;
            }
            let Some((to, feet)) = journey.recall_point(&room) else {
                player.actor.stop_at_bottom();
                continue;
            };
            #[cfg(feature = "coop")]
            if multiplayer {
                player.begin_recall(&mut journey, &mut residents, true);
                continue;
            }
            journey.scene.cliff_rescue = Some((to, feet));
            player.actor.velocity = Vec2::ZERO;
            player.actor.outward = Vec2::ZERO;
            recall = Some(player.entity);
            continue;
        }
        if let Some(passage) = player.request_passage(&mut room, &mut journey, exit, &mut commands)
        {
            if multiplayer {
                let exit = passage
                    .trail(&room, journey.scene.at, &player.actor)
                    .map(|path| (&*room, path));
                residents.player_left(&mut journey, id, exit);
            }
            passage.dispatch(id, &mut commands);
        }
    }
    if journey.land.travel.is_some() || story.game_over() {
        return;
    }
    for left in &mut journey.scene.battle {
        *left = (*left - dt).max(0.);
    }
    journey.scene.score.advance(dt);

    // Recovery can clear the encounter lock. Everyone crosses against the
    // same lock state, regardless of the ECS iteration order.
    if let Some(entity) = recall {
        let mut player = players.get_mut(entity).unwrap();
        if let Some(passage) = player.advance_recall(
            &room,
            &mut journey,
            &mut residents,
            &mut story,
            dt,
            &mut commands,
            &mut sounds,
        ) {
            passage.dispatch(*player.id, &mut commands);
        }
    }
    if journey
        .scene
        .passage
        .as_ref()
        .and_then(Passage::door_owner)
        .is_some_and(|owner| !players.iter().any(|p| *p.id == owner))
    {
        journey.scene.passage = None;
    }
}

fn collect_trial(
    In(feet): In<Vec2>,
    mut commands: Commands,
    room: Res<Room>,
    mut journey: ResMut<Journey>,
    catalog: Res<Catalog>,
    pip: Res<PipData>,
    mut rolls: ResMut<LootRolls>,
    real: Res<Time<Real>>,
    drops: loot::FloorItems,
    host: crate::LocalActor<(&mut Inventory, &Vitals)>,
) {
    let (mut bag, stats) = host.into_inner();
    journey.claim_trial(
        &room,
        drops.iter().map(|(_, d)| d),
        (&catalog, &pip, &mut rolls),
        (PlayerId::HOST, &mut bag, stats),
        real.elapsed(),
        &mut commands,
        feet,
    );
}

fn enter_primary(
    In(passage): In<Passage>,
    mut commands: Commands,
    mut room: ResMut<Room>,
    mut journey: ResMut<Journey>,
    catalog: Res<Catalog>,
    mut residents: Residents,
    mut drops: loot::FloorItems,
    mut players: Query<Passenger>,
) {
    let to = passage.to;
    let from = journey.scene.at;
    let held = Focus::held_entities(players.iter().map(|p| p.focus));
    let mut requester = players
        .iter_mut()
        .find(|p| *p.id == PlayerId::HOST)
        .unwrap();
    let trail = passage.trail(&room, from, &requester.actor);
    for entity in &residents.terrain {
        commands.entity(entity).despawn();
    }
    if journey.land.schedule.occupied(from) {
        residents.player_left(&mut journey, PlayerId::HOST, None);
    }
    let Journey { land, scene, .. } = &mut *journey;
    park(
        land,
        scene,
        &mut room,
        &mut residents,
        &mut drops,
        trail,
        &held,
    );
    journey.land.schedule.enter(from, to);
    for entity in residents
        .props
        .iter()
        .map(|p| p.active.entity)
        .chain(drops.iter().map(|d| d.0))
    {
        commands.entity(entity).despawn();
    }
    journey
        .exchange_room(&mut room, to)
        .expect("verified neighbor");
    journey.scene.at = to;
    room.prepare_deliveries(&journey, &requester.inventory, &catalog, &residents.pip);
    activate(
        &mut commands,
        &mut room,
        &mut journey,
        &catalog,
        &residents.pip,
    );
    requester.arrive(
        from,
        passage,
        &room,
        &journey,
        (&catalog, &residents.pip),
        &mut commands,
    );
}

impl PassengerItem<'_, '_> {
    fn arrive(
        &mut self,
        from: RoomKey,
        passage: Passage,
        room: &Room,
        journey: &Journey,
        (catalog, pip): (&Catalog, &PipData),
        commands: &mut Commands,
    ) {
        self.enter(
            room,
            passage.feet,
            passage.arrival,
            passage.vertical_step(from),
        );
        if *self.id != PlayerId::HOST {
            return;
        }
        let returning_to_base = room.base
            && !journey.land.region.rooms[&from].base
            && !matches!(passage.arrival, Arrival::Recall | Arrival::Relocate);
        if returning_to_base {
            self.actor.refill_stamina();
            self.stats
                .replenish_for_travel(&self.inventory, catalog, pip);
            self.sats.refill_for_transition(&self.stats);
        }
        if let Some(trial) = &room.trial {
            // Probation.over uses the land-title layer on each entry, including
            // a second visit after the objective has already been completed.
            commands.write_message(StoryRequest::Message {
                id: format!("map/{}", trial.id),
                down: (room.rows as f32 - self.actor.feet.y) * TILE < 300.,
            });
        }
    }

    fn request_passage(
        &mut self,
        room: &mut Room,
        journey: &mut Journey,
        exit: Option<Boundary>,
        commands: &mut Commands,
    ) -> Option<Passage> {
        let host = *self.id == PlayerId::HOST;
        let passage = if let Some(p) = journey.scene.passage.take_if(|p| p.owner() == *self.id) {
            p
        } else if let Some(Boundary::Passage(to, feet)) = exit {
            Passage {
                to,
                feet,
                arrival: Arrival::Crossing,
            }
        } else {
            self.actor.stop_at_bottom();
            return None;
        };
        // Only the host may start an encounter. A guest leaving it does not
        // close its gates or settle it for the remaining players.
        if !host
            && !journey.occupied(passage.to)
            && journey.land.region.rooms[&passage.to].guarded_entry()
        {
            self.block_exit(room, passage.to[1] > journey.scene.at[1], "info/coopFirst");
            return None;
        }
        if journey.room_locked() && !matches!(passage.arrival, Arrival::Script) {
            let reason = "info/noOutLoc";
            if host && !matches!(passage.arrival, Arrival::Crossing) {
                self.focus.notify(reason);
            } else {
                self.block_exit(room, passage.to[1] > journey.scene.at[1], reason);
            }
            return None;
        }
        if let Arrival::Door { kind, slot, .. } = passage.arrival {
            let door = &room.objects[slot];
            if !door.open_sound.is_empty()
                && (kind != Kind::Passage || door.action_time <= 0. || door.all_action != "comein")
            {
                commands.write_message(SpatialCue(
                    Cue(door.open_sound.clone(), 1.),
                    door.center.into(),
                ));
            }
            if host {
                match kind {
                    Kind::StageGate => {
                        journey
                            .campaign
                            .write()
                            .runs
                            .get_mut(&room.region)
                            .unwrap()
                            .entrance = Some(journey.scene.at)
                    }
                    Kind::Backtrack => room.close_trial_exits(),
                    _ => {}
                }
            }
        }
        Some(passage)
    }

    fn block_exit(&mut self, room: &Room, descending: bool, reason: &'static str) {
        // A locked exit bounces a fall, but lets a climber wait or reverse.
        let hanging = descending && self.actor.ladder != 0;
        if !hanging || self.actor.previous.y > 0. || self.input.pressed(Action::Down) {
            self.focus.notify(reason);
        }
        if descending && !hanging {
            self.actor.jump_from_edge(room);
        }
    }

    fn advance_recall(
        &mut self,
        room: &Room,
        journey: &mut Journey,
        residents: &mut Residents,
        story: &mut StoryState,
        dt: f32,
        commands: &mut Commands,
        sounds: &mut MessageWriter<Cue>,
    ) -> Option<Passage> {
        // World.ggDieStep counts 300 original frames. At 150 the camera is
        // black, at 200 the resurrection starts. Inventory survives the trip.
        let rescue = journey.scene.cliff_rescue;
        let died = rescue.is_none();
        let last = story.defeat;
        if last == 0. {
            journey.scene.passage = None;
            #[cfg(feature = "client")]
            if died
                && self.stats.progress.rules.hardcore.is_none()
                && self.stats.emergency()
                && (room.camp_challenge()
                    || journey
                        .emergency_base(room, residents.atlas.as_deref())
                        .is_some())
            {
                commands.write_message(StoryRequest::Message {
                    id: "gameover".into(),
                    down: false,
                });
            }
            journey.clear_encounter();
            self.leave_combat(journey, residents, died);
        }
        let mut clock = Downed {
            elapsed: last,
            fall: !died,
        };
        let blackout = self.advance_clock(&mut clock, dt, commands, &residents.pip, sounds);
        if died && self.stats.progress.rules.hardcore.is_some() {
            // UnitPlayer.animate still finishes its 205 -> 70 fade. There
            // is no World.t_die countdown, checkpoint transfer or revival.
            story.defeat = clock.elapsed.min(135.);
            return None;
        }
        story.defeat = clock.elapsed;
        if blackout && died && self.stats.alicorn {
            story.fail_finale();
            return None;
        }
        if story.defeat >= Downed::END {
            story.defeat = 0.;
            journey.scene.cliff_rescue = None;
        }
        if blackout {
            journey.land.respawn_pending = true;
            #[cfg(feature = "client")]
            if died
                && self.stats.emergency()
                && let Some(id) = journey.emergency_base(room, residents.atlas.as_deref())
            {
                journey.land.travel = Some((id, LandEntry::Transfer(None)));
                return None;
            }
        }
        // A successful evacuation replaces Journey. If the transfer failed,
        // the old world is still live and reaches this fallback next tick.
        if !std::mem::take(&mut journey.land.respawn_pending) {
            return None;
        }
        // World.ggDieStep evacuates a collapsed player to the base. When
        // the challenge is already inside that land, use the normal local
        // recall without reloading the land or resetting the defeat clock.
        let (target, foot) = rescue
            .or_else(|| {
                if room.camp_challenge() {
                    journey.recall_point(room)
                } else {
                    journey.land.checkpoint
                }
            })
            .unwrap_or_else(|| {
                (
                    journey.scene.at,
                    room.spawn_point().unwrap_or(self.actor.feet),
                )
            });
        if target == journey.scene.at {
            self.respawn(room, foot);
            self.inventory.reset_primary();
            return None;
        }
        Some(Passage {
            to: target,
            feet: foot,
            arrival: Arrival::Recall,
        })
    }

    fn advance_clock(
        &mut self,
        clock: &mut Downed,
        dt: f32,
        commands: &mut Commands,
        pip: &crate::pip_data::PipData,
        sounds: &mut MessageWriter<Cue>,
    ) -> bool {
        let last = clock.elapsed;
        clock.elapsed += dt;
        // Emit at the original animation ticks, so attaching a new view
        // or transferring rooms never replays a burst.
        for _ in (last as u32 + 1).max(36)..=(clock.elapsed as u32).min(84) {
            let at = self.actor.feet + Vec2::X * (20. * f32::from(self.actor.facing) / TILE);
            commands.write_message(PlayerEmission::DefeatSpark(at));
        }
        if !clock.fall && last < Downed::REVIVE && clock.elapsed >= Downed::REVIVE {
            self.revive(pip, sounds);
        }
        last < Downed::TRANSFER && clock.elapsed >= Downed::TRANSFER
    }

    fn revive(&mut self, pip: &crate::pip_data::PipData, sounds: &mut MessageWriter<Cue>) {
        if self.stats.resurrect() {
            let perk = pip.progression.find("dead").expect("ERS perk");
            self.focus
                .grant_perk(&mut self.stats.progress, perk, sounds);
        }
        self.sats.refill_for_transition(&self.stats);
    }

    // A downed player and one awaiting recall both lose their actions
    // and pursuers. Existing shots and a reload can still finish.
    fn leave_combat(&mut self, journey: &mut Journey, residents: &mut Residents, died: bool) {
        journey.scene.take_combat(*self.id);
        self.sats.clear();
        self.inventory.finish_switch();
        *self.aim = default();
        *self.swing = default();
        self.actor.fall_on_defeat();
        *self.focus = default();
        residents.player_left(journey, *self.id, None);
        if died {
            self.stats.begin_defeat(&residents.pip);
        }
    }

    fn respawn(&mut self, room: &Room, at: Vec2) {
        self.actor.respawn(at);
        let size = self.actor.size(room);
        *self.collider = Collider::rectangle(size.x, size.y);
        self.position.0 = at + Vec2::Y * size.y * 0.5;
    }

    fn enter(&mut self, room: &Room, feet: Vec2, arrival: Arrival, passage_dy: Option<i32>) {
        // A recall also resets anyone escorted out of the encounter.
        // Console relocation keeps the current stance and movement.
        if matches!(arrival, Arrival::Recall) {
            self.respawn(room, feet);
        }
        let Self {
            actor,
            position,
            inventory,
            stats,
            sats,
            focus,
            aim,
            swing,
            input,
            ..
        } = self;
        let old_feet = actor.feet;
        actor.enter_room(room, feet, passage_dy);
        let walking = match arrival {
            Arrival::Crossing => true,
            // UnitPlayer.outLoc(5) keeps vertical velocity and steps forward.
            Arrival::Door {
                kind: Kind::Passage,
                ..
            } => {
                actor.velocity.x = f32::from(actor.facing) * 3. * SPEED_UNIT;
                true
            }
            Arrival::Recall
            | Arrival::Relocate
            | Arrival::Door {
                kind: Kind::Backtrack,
                ..
            } => false,
            // Land.gotoXY calls setGGToSpawnPoint, never the ladder exit logic.
            Arrival::Door { .. } | Arrival::Script => {
                actor.velocity = Vec2::X * 3. * SPEED_UNIT;
                false
            }
        };
        if !walking || room.base {
            sats.clear();
        }
        stats.enter_room();
        position.0 = actor.center(room);
        if walking {
            // Practice bursts and swings cannot finish in a no-attack room.
            // Keep reload progress and hand positions as on any other walk.
            if room.base {
                aim.stop_firing();
                swing.stop_attack();
            }
            // Translate after attaching to the new ladder or landing on the sill.
            let delta = actor.feet - old_feet;
            aim.translate(delta, sats);
            swing.translate(delta);
        } else {
            inventory.reset_primary();
            aim.move_to(position.0);
            swing.move_to(position.0);
            focus.pickup_time = 0.;
        }
        **focus = Focus {
            pickup_time: focus.pickup_time,
            notices: std::mem::take(&mut focus.notices),
            used: input.held(Action::Interact),
            tele_key: focus.tele_key,
            ..default()
        };
    }
}

#[cfg(all(test, feature = "client"))]
fn adjoining_rooms() -> (World, Entity, Entity, RoomKey) {
    use crate::creature::{
        CreatureData,
        tests::{alerted_walker, arena},
    };
    let (mut world, _, target, _) = strike::mortal_target();
    init_transfer(&mut world);
    let mut source = arena();
    source.tiles.fill(default());
    let obj = world.resource::<Room>().objects[0].clone();
    let (brain, resistance) =
        alerted_walker(&world.resource::<CreatureData>().entries[&obj.id].stats);
    source.objects.push(obj);
    world.entity_mut(target).insert((brain, resistance));
    let checkpoint = [1, 0, 0];
    let mut journey = Journey::default();
    journey.land.checkpoint = Some((checkpoint, vec2(3., 1.)));
    journey.land.region.rooms.insert(checkpoint, arena());
    world.insert_resource(journey);
    world.insert_resource(source);
    world.init_resource::<StoryState>();
    world.init_resource::<Messages<Cue>>();
    world.init_resource::<Messages<PlayerEmission>>();
    let avatar = world
        .query_filtered::<Entity, With<Player>>()
        .single(&world)
        .unwrap();
    world
        .entity_mut(avatar)
        .insert((Position(Vec2::ZERO), Collider::rectangle(1., 1.)));
    (world, avatar, target, checkpoint)
}

#[cfg(test)]
#[path = "../../tests/unit/play/journey.rs"]
mod tests;
