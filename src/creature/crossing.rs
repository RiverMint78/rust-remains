//! Unit.outLoc normally blocks NPCs at the map edge. A pursuer must reach
//! the player's exit under its own power. Throws and falls remain independent.
use super::*;
mod navigation;
use crate::{
    play::Boundary,
    room::{Object, RoomKey},
};

pub(crate) struct Departing {
    pub entity: Entity,
    pub to: RoomKey,
    pub center: Vec2,
    pub corpse: bool,
}

impl Object {
    pub(crate) fn boss_role(&self) -> bool {
        self.is_boss()
            || self
                .actor
                .as_ref()
                .is_some_and(|a| a.command_slot.is_some())
            || matches!(self.id.as_str(), "bloat7" | "bloat8" | "bloat9" | "bloat10")
    }

    // Script owners and linked objects reference slots in the authored room.
    // The same restriction applies to pursuit, forced movement and remains.
    pub(crate) fn may_cross_rooms(&self) -> bool {
        !self.boss_role()
            && !self.in_wave()
            && self.link.is_none()
            && self.script.is_empty()
            && self.on_die.is_empty()
            && self.actor.as_ref().is_none_or(|a| a.dialogue.is_empty())
    }
}

#[derive(Clone)]
pub(super) struct Origin {
    home: RoomKey,
    pursuer: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Pursuit {
    pub to: RoomKey,
    pub exit: Vec2,
}

// A local scan can choose a different candidate every tick without
// actually seeing them. Keep the original lead until a real contact.
#[derive(Clone, Copy)]
enum Lead {
    Player(PlayerId),
    Siren(Vec2), // In destination coordinates.
}

impl Pursuit {
    pub(crate) fn at_edge(room: &Room, from: RoomKey, to: RoomKey, mut point: Vec2) -> Self {
        if to[0] != from[0] {
            point.x = if to[0] > from[0] {
                room.columns as f32
            } else {
                0.
            };
        } else {
            point.y = if to[1] < from[1] {
                room.rows as f32
            } else {
                0.
            };
        }
        Self::through(to, point)
    }

    pub(crate) fn through(to: RoomKey, exit: Vec2) -> Self {
        Self { to, exit }
    }
}

#[derive(Clone, Default)]
pub(super) struct Inactive {
    phase: f32,
    saw_player: bool,
    pursuit: Option<(Pursuit, Lead)>,
    route: Option<navigation::Route>,
    inward: [i8; 2],
    pub(super) closing: bool,
    pub(super) local_target: Option<Offender>,
}

#[derive(Default)]
pub(crate) struct ResidentStep {
    pub exit: Option<ExitAttempt>,
    pub door: Option<DoorContact>,
    pub wall: Option<WallContact>,
}

/// One contact with the outer rim. A rejected passage must leave no
/// pending velocity or fall flag in the creature's persistent state.
pub(crate) struct ExitAttempt {
    direction: IVec2,
    bottom: bool,
    rim: Vec2,
    thrown: u8,
    shove: Vec2,
}

impl ExitAttempt {
    pub(crate) fn destination(
        &self,
        obj: &Object,
        passage: impl FnOnce(IVec2) -> Option<Boundary>,
    ) -> Option<Boundary> {
        passage(self.direction).filter(|boundary| match boundary {
            Boundary::Passage(..) => obj.may_cross_rooms(),
            // Flyers can cross a shaft without falling to their death at a dead end.
            Boundary::Fall => self.bottom,
        })
    }

    pub(crate) fn commit(self, brain: &mut Brain) {
        brain.cross_seam(self.rim, self.thrown);
        // Braking against the synthetic rim must not end a real impulse.
        brain.shove = Vec2::select(self.rim.cmpne(Vec2::ZERO), self.shove, brain.shove);
    }
}

enum Resident {
    Living { at: RoomKey, door_force: f32 },
    Body,
}

// A living guard can walk into the room edge without intending to leave.
// A passive body has no patrol movement to suppress.
enum Motion {
    Active(IVec2),
    Passive,
}

pub(super) struct Approach<'a> {
    pub contacts: &'a Contacts,
    pub body: Body<'a>,
    pub thrown: u8,
    pub dt: f32,
}

impl Approach<'_> {
    // Check the impulse before braking, once per step in either room.
    fn finish(
        &self,
        brain: &mut Brain,
        stats: &Stats,
        feet: Vec2,
        motion: Motion,
    ) -> Option<ExitAttempt> {
        let outward = brain.outward(&self.body, feet, self.contacts, motion, self.thrown);
        let shove = brain.shove;
        brain.decay_shove(stats, self.dt);
        (outward != IVec2::ZERO).then_some(ExitAttempt {
            direction: outward,
            bottom: self.contacts.bottom && outward.y < 0,
            rim: self.contacts.rim,
            thrown: self.thrown,
            shove,
        })
    }
}

impl CreatureItem<'_, '_> {
    pub(super) fn leave(
        &mut self,
        crossing: Approach,
        interact: &mut Interactions,
        players: &[AvatarItem],
        species: &Species,
        size: Vec2,
    ) -> bool {
        let room = crossing.body.room;
        let obj = &room.objects[self.prop.0];
        let motion = if self.remains.is_some() {
            Motion::Passive
        } else {
            Motion::Active(self.brain.pursuit_direction(interact.journey.scene.at))
        };
        let Some(attempt) = crossing.finish(
            &mut self.brain,
            &species.stats,
            Brain::feet_at(self.pos.0, size),
            motion,
        ) else {
            return false;
        };
        match attempt.destination(obj, |dir| {
            interact.journey.passage(room, self.pos.0, size, dir)
        }) {
            Some(Boundary::Passage(to, center)) => {
                attempt.commit(&mut self.brain);
                let from = interact.journey.scene.at;
                if self.remains.is_none() && self.brain.shove != Vec2::ZERO {
                    let next = &interact.journey.land.region.rooms[&to];
                    self.brain
                        .remember_knockback_exit(obj, from, to, next, center);
                }
                crate::play::depart_creature(
                    &mut interact.commands,
                    Departing {
                        entity: self.entity,
                        to,
                        center,
                        corpse: self.remains.is_some(),
                    },
                );
                true
            }
            Some(Boundary::Fall) => {
                if let Some(body) = &mut self.remains {
                    interact.commands.entity(self.entity).remove::<Remains>();
                    // Only a recoverable ghoul still has a defeat outstanding.
                    if !body.reforming() {
                        return true;
                    }
                    body.revival = 0;
                }
                let owner = self.brain.fall_owner(*self.health);
                self.brain.reward_owner = owner;
                self.health.0 = 0.;
                impact::defeat(&mut interact.commands, self.prop.0, obj, owner, None);
                self.react_to_damage(interact, players, room, species, true);
                true
            }
            None => false,
        }
    }
}

// Start turning with room to brake. Hold the chosen direction for another
// half body length, so a new patrol order cannot flip it on every AI pulse.
fn inward(last: i8, low: f32, high: f32, radius: f32, braking: f32, heading: f32) -> i8 {
    let span = (low + high).max(0.);
    let start = (radius + braking).min(span * 0.25);
    let release = (start + radius).min(span * 0.5);
    if last == 1 && low < release || last == -1 && high < release {
        last
    } else if heading < 0. && low < start {
        1
    } else if heading > 0. && high < start {
        -1
    } else {
        0
    }
}

impl Brain {
    // A throw owns the fall. An unassisted fall preserves credit only
    // for a body whose defeat was deferred until it could no longer rise.
    pub(crate) fn fall_owner(&self, health: Health) -> PlayerId {
        self.player_throw.unwrap_or(if health.alive() {
            PlayerId::HOST
        } else {
            self.reward_owner
        })
    }

    // Search memory also responds to sounds. Only a confirmed player contact
    // can start following, even if sight is broken just before the exit.
    pub(super) fn remembers_player(&self) -> bool {
        !self.aimed_at_pet
            && self.rival.is_none()
            && (self.tracking || self.inactive.saw_player && self.memory > 0)
    }

    pub(super) fn remember_player(&mut self) {
        self.inactive.saw_player = self.remembers_player();
    }

    fn remember_knockback_exit(
        &mut self,
        obj: &Object,
        from: RoomKey,
        to: RoomKey,
        next: &Room,
        entry: Vec2,
    ) {
        // The impulse must have driven this crossing. Walking off a ledge,
        // throwing a unit or hearing a noise supplies no such player trail.
        let dir = ivec2(to[0] - from[0], from[1] - to[1]);
        if self.shove.dot(dir.as_vec2()) > 0. && self.remembers_player() {
            self.follow_exit(obj, Some(Pursuit::at_edge(next, to, from, entry)));
        }
    }

    pub(crate) fn follow_exit(&mut self, obj: &Object, trail: Option<Pursuit>) {
        if self.emerging() {
            // A confirmed ambush belongs to the ground here. Forget sight,
            // but keep its last target and the remaining animation frames.
            self.inactive.saw_player = false;
            self.inactive.pursuit = None;
            self.tracking = false;
            return;
        }
        let spotted = self.remembers_player();
        self.inactive.saw_player = false;
        if !spotted && self.following().is_some() {
            return;
        }
        // advance_route waits for recoil to settle without losing the trail.
        self.inactive.pursuit = trail
            .filter(|_| spotted && self.can_pursue(obj) && self.thrown == 0)
            .map(|path| (path, Lead::Player(self.quarry)));
        self.tracking = false;
        if spotted && self.inactive.pursuit.is_none() {
            // A teleport leaves no direction of travel.
            self.lose_departed_player();
        }
    }

    pub(crate) fn respond_to_siren(&mut self, obj: &Object, trail: Pursuit, point: Vec2) {
        // A vague report never replaces a confirmed exit, even when a
        // different room triggers another alarm before the pursuer arrives.
        if self.can_pursue(obj) && self.pursuing_player().is_none() {
            self.wake_roost(trail.exit);
            self.inactive.pursuit = Some((trail, Lead::Siren(point)));
        }
    }

    fn can_pursue(&self, obj: &Object) -> bool {
        Group::of(obj).is_some_and(|g| g.rival(Group::Player))
            && obj.may_cross_rooms()
            && !obj.actor.as_ref().is_some_and(|a| a.no_agro)
            && self.anchor.is_none()
            && !self.collapsing()
            && self.field.is_none()
            && !self.veil.underground()
            && !self.veil.slime()
            && !self.combat.escaping()
    }

    pub(crate) fn pursuer(&self) -> bool {
        self.origin.as_ref().is_some_and(|o| o.pursuer)
    }

    pub(crate) fn following(&self) -> Option<Pursuit> {
        self.inactive.pursuit.map(|(path, _)| path)
    }

    pub(crate) fn pursuing_player(&self) -> Option<PlayerId> {
        match self.inactive.pursuit?.1 {
            Lead::Player(id) => Some(id),
            Lead::Siren(_) => None,
        }
    }

    pub(crate) fn investigating(&self) -> bool {
        matches!(self.inactive.pursuit, Some((_, Lead::Siren(_))))
    }

    fn pursuit_direction(&self, at: RoomKey) -> IVec2 {
        self.following().map_or(IVec2::ZERO, |trail| {
            ivec2(trail.to[0] - at[0], at[1] - trail.to[1])
        })
    }

    pub(crate) fn stop_following(&mut self) {
        self.inactive.route = None;
        self.inactive.pursuit = None;
    }

    // The room is unchanged but the previous ECS entity cannot be reused.
    // Population::observe resolves the same resident by slot and generation.
    pub(crate) fn relocate_target(&mut self, room: &Room, props: &Query<&Prop>) {
        if let Some(entity) = self.rival
            && let Ok(&Prop(slot)) = props.get(entity)
        {
            self.inactive.local_target = Some(room.objects[slot].offender(slot));
            self.rival = None;
        }
        self.clear_rival();
        self.combat.watched = None;
        self.release_local_lift();
    }

    pub(crate) fn player_left(&mut self, id: PlayerId, exit: Option<(&Object, Pursuit)>) {
        // The first hit can come from someone other than the current target.
        if matches!(self.retaliation, Some((Offender::Player(owner), _)) if owner == id) {
            self.retaliation = None;
        }
        // A previous crossing can leave a confirmed trail in another room.
        // A siren or gunshot still has its own location to investigate.
        if self.pursuing_player() == Some(id) {
            self.rest_pursuit();
        } else if self.quarry == id && self.remembers_player() {
            if let Some((obj, trail)) = exit {
                self.follow_exit(obj, Some(trail));
                if self.pursuing_player().is_none() {
                    return;
                }
            }
            // Other players may keep this room active. Do not attribute
            // the departing player's detection to the next local candidate.
            self.lose_departed_player();
        }
    }

    pub(super) fn lose_departed_player(&mut self) {
        self.inactive.saw_player = false;
        self.memory = 0;
        self.tracking = false;
        self.decision = 0;
        self.through = false;
        if self.mode.chasing() {
            self.mode = Mode::Idle;
        }
        self.reported_target(self.previous);
        self.combat.interrupt_search();
    }

    pub(crate) fn rest_pursuit(&mut self) {
        self.inactive.closing = false;
        self.inactive.local_target = None;
        self.inactive.route = None;
        if self.inactive.pursuit.take().is_none() {
            return;
        }
        self.lose_departed_player();
        if self.thrown == 0 && self.shove == Vec2::ZERO {
            self.velocity.x = 0.;
            if self.flight.is_some() || self.soaring() {
                self.velocity.y = 0.;
            }
        }
    }

    /// Called after teleport has installed the new local position.
    pub(crate) fn displaced(&mut self, home: RoomKey, at: RoomKey) {
        let trail = std::mem::take(&mut self.inactive).pursuit;
        // Reaching a pursuit destination consumes its trail. A knockback
        // instead leaves a trail pointing back through the arrival opening.
        self.inactive.pursuit =
            trail.filter(|(path, lead)| path.to != at && matches!(lead, Lead::Player(_)));
        let lead = trail.and_then(|(path, lead)| (path.to == at).then_some(lead));
        self.clear_rival();
        self.ailments.pending_acid = None;
        self.hostility.leave_room();
        if matches!(self.retaliation, Some((Offender::Resident(..), _))) {
            self.retaliation = None;
        }
        self.origin = (home != at).then_some(Origin {
            home,
            pursuer: lead.is_some(),
        });
        // Search the arrival room, but require fresh contact before following another exit.
        let searching = if let Some(Lead::Player(id)) = lead {
            self.quarry = id;
            true
        } else {
            false
        };
        self.memory = if searching { MEMORY } else { 0 };
        self.decision = 0;
        self.tracking = false;
        self.mode = if searching { Mode::Search } else { Mode::Idle };
        self.target = self.previous;
        self.through = false;
        if let Some(Lead::Siren(point)) = lead {
            self.alert(point);
            self.facing = if point.x < self.previous.x { -1. } else { 1. };
        }
    }

    pub(crate) fn home(&self) -> Option<RoomKey> {
        self.origin.as_ref().map(|origin| origin.home)
    }

    /// An impulse grants passage only on the axis it actually drives.
    /// Reversing, stopping or braking it away restores normal patrol limits.
    fn decay_shove(&mut self, stats: &Stats, dt: f32) {
        if self.shove == Vec2::ZERO {
            return;
        }
        let brake = stats.brake.max(stats.acceleration) * SPEED * REFERENCE_HZ * dt;
        for i in 0..2 {
            let speed = self.velocity[i];
            self.shove[i] = if speed * self.shove[i] > 0. {
                self.shove[i]
                    .abs()
                    .min(speed.abs())
                    .copysign(speed)
                    .move_towards(0., brake)
            } else {
                0.
            };
        }
    }

    /// The contact has to survive the board and ghost-tile pass. Side
    /// contacts against an ordinary wall never populate Contacts::rim.
    fn outward(
        &self,
        body: &Body,
        feet: Vec2,
        contacts: &Contacts,
        motion: Motion,
        thrown: u8,
    ) -> IVec2 {
        if contacts.rim == Vec2::ZERO || body.lifted || body.room.open_sky {
            return IVec2::ZERO;
        }
        let mut outward = IVec2::ZERO;
        let pushed = |axis: usize| {
            let speed = contacts.rim[axis];
            match motion {
                Motion::Passive => true,
                Motion::Active(pursuit) => {
                    thrown > 0 || speed * self.shove[axis] > 0. || speed * pursuit[axis] as f32 > 0.
                }
            }
        };
        let half = body.size.x * 0.5;
        if pushed(0) {
            if contacts.rim.x < 0. && feet.x <= half {
                outward.x = -1;
            } else if contacts.rim.x > 0. && feet.x >= body.room.columns as f32 - half {
                outward.x = 1;
            }
        }
        // A beam already stopped a normal fall. Once below its top,
        // passage_at checks both footprints like any other exit.
        if contacts.rim.y > 0. && pushed(1) && feet.y + body.size.y >= body.room.rows as f32 {
            outward.y = 1;
        } else if contacts.rim.y < 0.
            && feet.y <= 0.
            && self.ride.is_none()
            && (contacts.bottom && !self.soaring() || pushed(1))
        {
            outward.y = -1;
        }
        outward
    }

    /// The room rim was a passage, so undo only its collision response.
    /// A simultaneous landing or contact with a real wall stays resolved.
    pub(super) fn cross_seam(&mut self, rim: Vec2, thrown: u8) {
        for i in 0..2 {
            if rim[i] != 0. {
                self.velocity[i] = rim[i];
            }
        }
        self.thrown = thrown;
    }

    // Both live and cached creatures integrate here. A falling walker
    // keeps its trajectory; only independently mobile flyers steer vertically.
    pub(super) fn steer_inside(&mut self, body: &Body, stats: &Stats, dt: f32) {
        if body.lifted
            || self.thrown != 0
            || self.shove != Vec2::ZERO
            || self.stun != 0
            || self.shock != 0
            || self.tracking
            || self.inactive.pursuit.is_some()
            || matches!(self.mode, Mode::Strike | Mode::Spray)
            || self.flight.as_ref().is_some_and(|f| {
                matches!(f.phase, flight::Phase::Hanging | flight::Phase::Clinging)
            })
        {
            self.inactive.inward = [0, 0];
            return;
        }
        let free = self.flight.is_some() || self.soaring() || body.wet && stats.rig == Rig::Fish;
        if !free && self.ground.is_none() {
            return;
        }
        let radius = body.size * 0.5;
        let low = body.feet - Vec2::X * radius.x;
        let high = vec2(body.room.columns as f32, body.room.rows as f32) - body.size - low;
        let acceleration = stats.acceleration * SPEED * REFERENCE_HZ;
        let speed = self.walk * SPEED;
        let braking = if acceleration > 0. {
            speed * speed / (2. * acceleration)
        } else {
            0.
        };
        let roosting = self
            .flight
            .as_ref()
            .is_some_and(|f| f.phase == flight::Phase::SeekCeiling);
        let vertical = free && !roosting;
        if !vertical {
            self.inactive.inward[1] = 0;
        }
        for axis in 0..=usize::from(vertical) {
            let heading = if axis == 0 && !free && self.mode.moving() {
                self.guard.heading(self.facing)
            } else {
                self.velocity[axis]
            };
            let latch = &mut self.inactive.inward[axis];
            *latch = inward(
                *latch,
                low[axis],
                high[axis],
                radius[axis],
                braking,
                heading,
            );
            let direction = f32::from(*latch);
            if direction == 0. {
                continue;
            }
            if axis == 0 {
                self.facing = direction;
                if stats.rig.robot_guard() {
                    self.guard.redirect(direction);
                }
            }
            if free {
                if let Some(flight) = &mut self.flight {
                    flight.direction[axis] = flight.direction[axis].abs() * direction;
                }
                if let Mobility::Swim(swim) = &mut self.mobility {
                    swim.direction[axis] = swim.direction[axis].abs() * direction;
                }
                self.velocity[axis] =
                    self.velocity[axis].move_towards(direction * speed, acceleration * dt);
            } else {
                // A short ledge may have no space to turn around on.
                self.mode = if self.at_edge_toward(body.feet.x + direction * radius.x, direction) {
                    Mode::Idle
                } else {
                    Mode::Patrol
                };
            }
        }
    }

    fn approach_point(&mut self, body: &Body, stats: &Stats, goal: Vec2, dir: IVec2, dt: f32) {
        let center = body.center();
        let delta = goal - center;
        self.target = goal;
        let free = self.flight.is_some() || self.soaring() || body.wet && stats.rig == Rig::Fish;
        if free {
            let desired = delta.normalize_or_zero() * self.walk.max(stats.run) * SPEED;
            // Some flyers set their course directly and have no thrust stat.
            self.velocity = if stats.acceleration > 0. {
                self.velocity
                    .move_towards(desired, stats.acceleration * SPEED * REFERENCE_HZ * dt)
            } else {
                desired
            };
            if delta.x.abs() > body.size.x * 0.5 {
                self.facing = delta.x.signum();
            }
            return;
        }
        let aligned = dir.x == 0 && delta.x.abs() <= 0.5;
        if self.climb_route(body, stats, if aligned { dir.y } else { 0 }, dt) {
            return;
        }
        if !aligned {
            self.mode = Mode::Pursue;
            self.facing = delta.x.signum();
            if stats.rig.robot_guard() {
                self.guard.redirect(self.facing);
            }
        } else {
            self.mode = Mode::Idle;
            // Continue lining up with the shaft while airborne. The last
            // walking impulse alone may carry us past a narrow opening.
            let max = self.walk.max(stats.run) * SPEED;
            self.velocity.x = (delta.x / dt).clamp(-max, max);
        }
        self.through = aligned && dir.y < 0 || dir.x != 0 && body.feet.y > goal.y;
        if (self.wall_ahead()
            || aligned && dir.y > 0
            || delta.y > 0.5 && delta.x.abs() < body.size.x)
            && stats.jump > 0.
            && !self.jump_blocked
        {
            let approach = self.velocity.x;
            self.jump(stats, 1., body.wet);
            if aligned && dir.y > 0 {
                // The regular jump includes a forward kick. At a shaft
                // that kick can miss the exact opening we just aligned to.
                self.velocity.x = approach;
            }
        }
    }

    fn emerging(&self) -> bool {
        matches!(self.veil, veil::Veil::Stirring | veil::Veil::Digging)
    }

    // A corner mount belongs to the single surface selected at placement.
    // Removing it never arms a mine or interrupts a transmitter's field.
    pub(super) fn check_mount(&mut self, room: &Room, resistance: &mut Resistance) {
        let Some(Anchor::Surface(_, cell)) = self.anchor else {
            return;
        };
        if room.tile(cell.x, cell.y).solid {
            return;
        }
        self.anchor = None;
        if matches!(self.field, Some(field::Field::Transmitter { .. })) {
            self.rotation = 0.;
            self.frame = 0;
            self.cursor = 0.;
            resistance.enabled = true;
        }
    }

    pub(crate) fn refresh_support(
        &mut self,
        room: &Room,
        center: Vec2,
        size: Vec2,
        resistance: &mut Resistance,
    ) {
        self.check_mount(room, resistance);
        if self.ground.is_some() && self.ride.is_none() {
            let feet = Self::feet_at(center, size);
            let hit = room.vertical_contact(feet, size, 0., crate::terrain::Platforms::All);
            self.record_ground(hit, false);
        }
    }

    pub(crate) fn needs_offscreen_step(&self, support_changed: bool) -> bool {
        if self.emerging() {
            return true;
        }
        self.anchor.is_none()
            && !matches!(self.field, Some(field::Field::Spectre { .. }))
            && !self.collapsing()
            && !self.veil.underground()
            && !self.veil.slime()
            && (!self.combat.climbing() || self.inactive.pursuit.is_some())
            && (self.inactive.closing
                || self.inactive.pursuit.is_some()
                || self.thrown != 0
                || self.velocity != Vec2::ZERO
                || self.ride.is_some() && support_changed
                // Water can hold a resting body still, but a breach may
                // have taken away its anchor or the bed it was lying on.
                || self.ground.is_none()
                    && (self.immersion != Immersion::Swimming || support_changed)
                    && self.flight.is_none()
                    && !self.soaring())
    }

    pub(crate) fn step_displaced(
        &mut self,
        room: &Room,
        obj: &Object,
        pos: &mut Position,
        resistance: &mut Resistance,
        at: RoomKey,
        frames: f32,
        data: &CreatureData,
        shelves: &mut dyn support::ShelfSource,
    ) -> ResidentStep {
        let Some(species) = data.entries.get(&obj.id) else {
            return default();
        };
        let stats = &species.stats;
        if self.emerging() {
            let size = obj.size.into();
            let feet = Self::feet_at(pos.0, size);
            for _ in 0..self.resident_ticks(frames) {
                self.advance_ambush(room, feet, size);
                if !self.veil.underground() {
                    resistance.enabled = stats.levit;
                    break;
                }
            }
            return default();
        }
        if stats.fixed || obj.is_boss() || obj.in_wave() {
            self.stop_following();
            return default();
        }
        self.step_resident(
            room,
            stats,
            pos,
            obj.size.into(),
            Resident::Living {
                at,
                door_force: self.door_force(stats, obj),
            },
            frames,
            shelves,
        )
    }

    pub(crate) fn step_displaced_body(
        &mut self,
        room: &Room,
        obj: &Object,
        pos: &mut Position,
        body: &Remains,
        frames: f32,
        data: &CreatureData,
        shelves: &mut dyn support::ShelfSource,
    ) -> ResidentStep {
        if obj.in_wave() || obj.is_boss() {
            return default();
        }
        let Some(species) = data.entries.get(&obj.id) else {
            return default();
        };
        self.step_resident(
            room,
            &species.stats,
            pos,
            body.size,
            Resident::Body,
            frames,
            shelves,
        )
    }

    // Only motion-specific clocks pause when a scheduled body comes to rest.
    fn resident_ticks(&mut self, frames: f32) -> u8 {
        self.inactive.phase += frames;
        let ticks = self.inactive.phase.trunc() as u8;
        self.inactive.phase = self.inactive.phase.fract();
        ticks
    }

    fn step_resident(
        &mut self,
        room: &Room,
        stats: &Stats,
        pos: &mut Position,
        size: Vec2,
        resident: Resident,
        frames: f32,
        shelves: &mut dyn support::ShelfSource,
    ) -> ResidentStep {
        let ticks = self.resident_ticks(frames);
        self.previous = pos.0;
        let profile = match resident {
            Resident::Living { .. } => Some(stats),
            Resident::Body => None,
        };
        let body = self.resident_body(room, pos.0, size, profile);
        let dt = frames / REFERENCE_HZ;
        let mode = self.mode;
        self.mode = Mode::Idle;
        let thrown = self.thrown;
        let (next, contacts, motion, door) = match resident {
            Resident::Living { at, door_force } => {
                // Ghost blocks are local to the active player. A phased
                // pursuer still has to clear the room's actual terrain.
                if ticks > 0 && self.phasing() {
                    self.materialize(&body, std::iter::empty());
                }
                let pursuit = self.advance_route(&body, stats, at, dt, door_force);
                if ticks > 0 {
                    self.jump_blocked = false;
                }
                let (next, contacts) =
                    shelves.move_on_boards(self, stats, body, dt, Brain::integrate);
                let door = if pursuit != IVec2::ZERO {
                    self.door_contact(stats, &body, &contacts, next, door_force)
                } else {
                    None
                };
                (next, contacts, Motion::Active(pursuit), door)
            }
            Resident::Body => {
                let (next, contacts) = self.move_body(stats, &body, dt, shelves);
                (next, contacts, Motion::Passive, None)
            }
        };
        self.mode = mode;
        pos.0 = body.authored_center(next, size);
        let mut exit = Approach {
            body,
            contacts: &contacts,
            thrown,
            dt,
        }
        .finish(self, stats, Self::feet_at(pos.0, size), motion);
        self.thrown = self.thrown.saturating_sub(ticks);
        if let Some(attempt) = &mut exit {
            attempt.thrown = attempt.thrown.saturating_sub(ticks);
        }
        ResidentStep {
            door,
            exit,
            wall: contacts.impact,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::creature::tests::arena;

    #[test]
    #[ignore = "requires compiled creature tables"]
    fn a_ground_pursuer_climbs_to_the_upper_room_and_uses_the_exit_contact() {
        let data = &crate::content::CREATURES;
        let stats = &data.entries["raider1"].stats;
        assert!(stats.climb > 0.);
        let mut room = arena();
        for y in 1..5 {
            room.tiles[y * 8 + 3].ladder = -1;
        }
        let mut pos = Position(vec2(3.5, 1.5));
        let mut brain = Brain {
            facing: 1.,
            ..default()
        };
        brain.inactive.pursuit = Some((
            Pursuit::through([0, -1, 0], vec2(3.5, 5.)),
            Lead::Player(PlayerId::HOST),
        ));
        for _ in 0..crate::SIMULATION_HZ * 5 {
            assert!(brain.needs_offscreen_step(false));
            let step = brain.step_resident(
                &room,
                stats,
                &mut pos,
                Vec2::ONE,
                Resident::Living {
                    at: [0; 3],
                    door_force: 0.,
                },
                REFERENCE_HZ / crate::SIMULATION_HZ as f32,
                &mut [],
            );
            if let Some(outward) = step.exit {
                assert_eq!(outward.direction, IVec2::Y);
                assert_eq!(pos.0, vec2(3.5, 4.5));
                return;
            }
        }
        panic!("stopped at {:?}", pos.0);
    }

    #[test]
    #[ignore = "requires compiled creature tables"]
    fn knockback_leaves_only_one_exit_for_a_recent_player_contact() {
        let data = &crate::content::CREATURES;
        let mut obj = crate::content::LIBRARIES["random_plant"].encounters["alicorn1"].clone();
        obj.enabled = true;
        obj.initialize_unit(None);
        let home = [0; 3];
        let below = [0, 1, 0];
        let mut room = Room::test_grid(8, 10);
        room.tiles[..8].fill(crate::room::Tile {
            solid: true,
            ..default()
        });
        let entry = vec2(4., 10. - obj.size[1] * 0.5 - 1. / TILE);
        let mut pos = Position(vec2(4., 1. + obj.size[1] * 0.5));
        let (mut brain, mut resistance) =
            data.resident(&room, &obj, &mut pos, Health(obj.hp), false);
        brain.memory = MEMORY;
        brain.shove = Vec2::NEG_Y;
        brain.remember_knockback_exit(&obj, home, below, &room, entry);
        assert!(brain.following().is_none(), "noise alone");
        brain.tracking = true;
        brain.remember_player();
        brain.tracking = false;
        brain.remember_knockback_exit(&obj, home, below, &room, entry);
        brain.teleport(entry);
        brain.displaced(home, below);
        assert!(!brain.tracking && !brain.pursuer());
        assert_eq!(brain.following().unwrap().exit, vec2(4., 10.));
        // Once the knockback ends, the caster must take off from the floor.
        brain.shove = Vec2::ZERO;
        for _ in 0..5 * crate::SIMULATION_HZ {
            let step = brain.step_displaced(
                &room,
                &obj,
                &mut pos,
                &mut resistance,
                below,
                REFERENCE_HZ / crate::SIMULATION_HZ as f32,
                data,
                &mut [],
            );
            if let Some(exit) = step.exit {
                assert_eq!(exit.direction, IVec2::Y);
                exit.commit(&mut brain);
                brain.displaced(home, home);
                assert!(brain.following().is_none() && !brain.remembers_player());
                return;
            }
        }
        panic!("grounded caster stopped at {:?}", pos.0);
    }

    #[test]
    #[ignore = "requires compiled creature tables"]
    fn level_corridor_pursuit() {
        let data = &crate::content::CREATURES;
        for name in ["raider1", "tarakan", "bloodwing", "spritebot", "alicorn1"] {
            let mut obj = crate::content::LIBRARIES["random_plant"].encounters[name].clone();
            obj.enabled = true;
            obj.initialize_unit(None);
            for cut in 0..4 {
                for sign in [-1, 1] {
                    let mut room = arena();
                    for tile in &mut room.tiles[..8] {
                        tile.cut = cut;
                    }
                    let ground = 1. - cut as f32 * 0.25;
                    let mut pos = Position(vec2(4., ground + obj.size[1] * 0.5));
                    let (mut b, mut res) =
                        data.resident(&room, &obj, &mut pos, Health(obj.hp), false);
                    b.facing = sign as f32;
                    b.tracking = true;
                    b.memory = MEMORY;
                    b.remember_player();
                    let exit = vec2(
                        if sign > 0 { 8. } else { 0. },
                        ground + room.player.height * 0.5,
                    );
                    b.follow_exit(&obj, Some(Pursuit::through([sign, 0, 0], exit)));
                    let mut crossed = None;
                    for _ in 0..5 * crate::SIMULATION_HZ {
                        let step = b.step_displaced(
                            &room,
                            &obj,
                            &mut pos,
                            &mut res,
                            [0; 3],
                            REFERENCE_HZ / crate::SIMULATION_HZ as f32,
                            data,
                            &mut [],
                        );
                        if let Some(attempt) = step.exit {
                            crossed = Some(attempt.direction);
                            break;
                        }
                        if !b.needs_offscreen_step(false) {
                            break;
                        }
                    }
                    assert_eq!(
                        crossed,
                        Some(IVec2::X * sign),
                        "{name} on cut {cut} stopped at {:?}",
                        pos.0
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "requires compiled bloodwing data"]
    fn bloodwing_follows_the_player_from_above() {
        let data = &crate::content::CREATURES;
        let region = crate::content::test_land("raiders");
        let obj = region
            .rooms
            .values()
            .flat_map(|r| &r.objects)
            .find(|o| o.id == "bloodwing")
            .unwrap();
        let mut room = arena();
        for y in 3..5 {
            for x in 5..8 {
                room.tiles[y * 8 + x].solid = true;
            }
        }
        let stats = &data.entries[&obj.id].stats;
        let (mut brain, mut ward) = crate::creature::tests::alerted_walker(stats);
        brain.flight = Some(flight::Flight::new(1., true));
        brain.velocity = vec2(10. * SPEED, 0.);
        brain.direct_hit(0., vec2(-2. * SPEED, 0.));
        let mut pos = Position(vec2(3., 4.));
        brain.follow_exit(obj, Some(Pursuit::through([1, 0, 0], vec2(8., 2.))));
        assert!(brain.following().is_some());
        for _ in 0..5 * crate::SIMULATION_HZ {
            let step = brain.step_displaced(
                &room,
                obj,
                &mut pos,
                &mut ward,
                [0, 0, 0],
                REFERENCE_HZ / crate::SIMULATION_HZ as f32,
                data,
                &mut [],
            );
            if let Some(attempt) = step.exit {
                assert_eq!(attempt.direction, IVec2::X);
                return;
            }
        }
        panic!(
            "stopped at {:?}, size {:?}, jump {}, following {}",
            pos.0,
            obj.size,
            stats.jump,
            brain.following().is_some()
        );
    }

    #[test]
    #[ignore = "requires compiled ghoul data"]
    fn spotted_ghoul_finishes_its_dig_in_a_loaded_neighbour_without_new_sight() {
        let game = crate::content::test_game();
        let data = &crate::content::CREATURES;
        let region: crate::room::Region = game.decode("region").unwrap();
        let (id, species) = data
            .entries
            .iter()
            .find(|(_, s)| s.stats.ghoul && s.stats.levit)
            .unwrap();
        let mut obj = region
            .rooms
            .values()
            .flat_map(|r| &r.objects)
            .find(|o| o.kind == crate::room::Kind::Creature)
            .unwrap()
            .clone();
        obj.id = id.clone();
        obj.size = [1., 2.];
        let room = arena();
        let mut pos = Position(vec2(4., 2.025));
        let mut resistance = Resistance::new(&species.stats);
        resistance.enabled = false;
        let target = vec2(6., 1.);
        let mut brain = Brain {
            veil: veil::Veil::Stirring,
            decision: 3,
            tracking: true,
            target,
            ..default()
        };
        for frame in 0..28 {
            if frame == 0 || frame == 10 {
                let remaining = brain.decision;
                brain.follow_exit(&obj, Some(Pursuit::through([1, 0, 0], Vec2::X)));
                assert_eq!(brain.decision, remaining);
            }
            assert!(brain.needs_offscreen_step(false) && brain.intangible());
            assert!(!brain.tracking && brain.following().is_none());
            for _ in 0..2 {
                brain.step_displaced(
                    &room,
                    &obj,
                    &mut pos,
                    &mut resistance,
                    [0; 3],
                    0.5,
                    data,
                    &mut [],
                );
            }
        }
        assert!(!brain.intangible() && resistance.enabled);
        assert_eq!(brain.target, target);
        assert!(!brain.tracking);
    }

    #[test]
    fn a_thrown_creature_can_cross_a_floor_beam_but_walking_cannot() {
        let mut room = arena();
        room.tiles[3] = default();
        room.tiles[4] = default();
        room.tiles[3].shelf = true;
        room.tiles[4].shelf = true;
        let body = Body::dry(&room, vec2(4., 1.05), vec2(1.25, 1.));
        for thrown in [0, 45] {
            let mut brain = Brain {
                velocity: Vec2::NEG_Y * 8.,
                thrown,
                ..default()
            };
            let (center, contacts) = brain.travel(&body, 0.2, 0.);
            let feet = Brain::feet_at(center, body.size);
            assert_eq!(feet.y, if thrown > 0 { 0. } else { 1. });
            assert_eq!(
                brain.outward(&body, feet, &contacts, Motion::Active(IVec2::ZERO), thrown),
                if thrown > 0 {
                    IVec2::NEG_Y
                } else {
                    IVec2::ZERO
                }
            );
        }
    }

    #[test]
    fn only_a_real_side_wall_consumes_a_thrown_body() {
        let mut room = arena();
        let size = vec2(1., 19. / TILE);
        let speed = 24. * SPEED;
        for wall in [false, true] {
            room.tiles[8 + 7].solid = wall;
            let body = Body {
                room: &room,
                feet: vec2(if wall { 6.45 } else { 7.45 }, 1.),
                size,
                wet: false,
                lifted: false,
            };
            let mut brain = Brain::default();
            brain.telekinetic_blast(Vec2::X * speed, 0, Some(crate::play::PlayerId::HOST));
            let thrown = brain.thrown;
            let (center, contact) = brain.sweep_body(&body, 0.01, 10., 0., 0., true);
            let feet = Brain::feet_at(center, size);
            let dir = brain.outward(&body, feet, &contact, Motion::Passive, thrown);
            if wall {
                assert_eq!(dir, IVec2::ZERO);
                assert!(contact.impact.unwrap().player_throw.is_some());
                assert!(brain.player_throw.is_none() && brain.thrown == 0);
            } else {
                assert_eq!(dir, IVec2::X);
                assert!(contact.impact.is_none());
                assert!(brain.player_throw.is_some() && brain.thrown == thrown);
                assert_eq!(brain.velocity.x, 0.);
                brain.cross_seam(contact.rim, thrown);
                assert_eq!(brain.velocity.x, speed);
            }
        }
    }

    #[test]
    #[ignore = "requires the compiled ground creatures"]
    fn patrol_turns_inward_until_clear_but_yields_to_a_shove_and_a_chase() {
        let data = &crate::content::CREATURES;
        let stats = &data.entries["molerat"].stats;
        let room = arena();
        let dt = 1. / REFERENCE_HZ;
        let body = Body::dry(&room, vec2(7.35, 1.), Vec2::ONE);
        let mut walker = Brain {
            ground: Some(vec2(0., 8.)),
            walk: stats.walk,
            mode: Mode::Patrol,
            ..default()
        };
        // Even if patrol orders point right on consecutive decisions, the
        // walker must first get clear of the edge before it can turn back.
        for (x, expected) in [(7.35, -1.), (6.95, -1.), (4., 1.)] {
            walker.facing = 1.;
            walker.steer_inside(
                &Body {
                    feet: vec2(x, 1.),
                    ..body
                },
                stats,
                dt,
            );
            assert_eq!(walker.facing, expected);
        }
        walker.inactive.pursuit = Some((
            Pursuit::through([1, 0, 0], vec2(8., 1.5)),
            Lead::Player(PlayerId::HOST),
        ));
        walker.steer_inside(&body, stats, dt);
        assert_eq!(walker.facing, 1.);
        walker.stop_following();
        walker.direct_hit(0., Vec2::X);
        walker.steer_inside(&body, stats, dt);
        assert_eq!(walker.facing, 1.);
        assert_eq!(walker.velocity, Vec2::X);

        let mut flyer = Brain {
            flight: Some(flight::Flight::new(1., false)),
            walk: stats.walk,
            velocity: Vec2::ONE,
            ..default()
        };
        flyer.steer_inside(
            &Body {
                feet: vec2(7.35, 3.95),
                ..body
            },
            stats,
            dt,
        );
        assert_eq!(flyer.inactive.inward, [-1, -1]);
        assert!(flyer.velocity.x < 1. && flyer.velocity.y < 1.);
    }

    #[test]
    #[ignore = "requires the compiled ground creatures"]
    fn an_offscreen_shove_preserves_momentum_only_when_the_passage_commits() {
        let data = &crate::content::CREATURES;
        let stats = &data.entries["molerat"].stats;
        let room = arena();
        let mut pos = Position(vec2(7.45, 1.5));
        let mut brain = Brain {
            walk: stats.walk,
            ..default()
        };
        brain.direct_hit(0., Vec2::X * (10. * SPEED));
        let step = |brain: &mut Brain, pos: &mut Position, at| {
            brain
                .step_resident(
                    &room,
                    stats,
                    pos,
                    Vec2::ONE,
                    Resident::Living { at, door_force: 0. },
                    1.,
                    &mut [],
                )
                .exit
        };
        let home = [0, 0, 0];
        let other = [1, 0, 0];
        let exit = step(&mut brain, &mut pos, home).unwrap();
        assert_eq!(exit.direction, IVec2::X);
        assert_eq!(brain.velocity.x, 0.);
        assert!(!exit.bottom);
        exit.commit(&mut brain);
        pos.0.x = 0.5 + 1. / TILE;
        brain.teleport(pos.0);
        brain.displaced(home, other);
        assert!(brain.velocity.x > 0.);
        assert!((0..150).all(|_| step(&mut brain, &mut pos, other).is_none()));
        assert!(pos.0.x > 0.5 && brain.home() == Some(home));
        let below = [0, 1, 0];
        let mut walker = Brain::default();
        let mut low_room = arena();
        low_room.rows = 3;
        let mut pos = Position(vec2(3.5, 1.5));
        walker.teleport(pos.0);
        walker.displaced(home, below);
        for _ in 0..30 {
            assert!(
                walker
                    .step_resident(
                        &low_room,
                        stats,
                        &mut pos,
                        Vec2::ONE,
                        Resident::Living {
                            at: below,
                            door_force: 0.
                        },
                        1.,
                        &mut [],
                    )
                    .exit
                    .is_none()
            );
            assert_eq!(pos.0.y, 1.5);
        }
    }

    #[test]
    fn only_a_free_fall_reaches_the_bottom_contact() {
        let mut room = arena();
        room.tiles[3] = default();
        let mut body = Body {
            room: &room,
            feet: vec2(3.5, 0.25),
            size: Vec2::splat(0.75),
            wet: false,
            lifted: true,
        };
        let mut brain = Brain::default();
        brain.velocity.y = -2.;
        assert!(!brain.travel(&body, 1., 0.).1.bottom);
        body.lifted = false;
        brain.velocity.y = -2.;
        assert!(brain.travel(&body, 1., 0.).1.bottom);
        brain.velocity.y = 1.;
        assert!(!brain.travel(&body, 1., 0.).1.bottom);
    }
}

#[test]
fn only_confirmed_breachers_attack_closed_doors() {
    let mut brain = Brain {
        mode: Mode::Search,
        memory: MEMORY,
        ..default()
    };
    assert!(!brain.breach_target());
    let pursuit = Pursuit::through([1, 0, 0], Vec2::X);
    brain.inactive.pursuit = Some((pursuit, Lead::Siren(Vec2::Y)));
    assert!(!brain.breach_target());
    brain.inactive.pursuit = Some((pursuit, Lead::Player(PlayerId::HOST)));
    assert!(brain.breach_target());

    brain.inactive.pursuit = None;
    brain.tracking = true;
    assert!(brain.breach_target());
    brain.tracking = false;
    brain.register_hit(
        Some(Offender::Player(crate::play::PlayerId::HOST)),
        Vec2::ZERO,
        Vec2::X,
    );
    assert!(brain.breach_target());
}
