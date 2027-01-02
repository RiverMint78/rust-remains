//! Thinking and windup run on the same clock as creature animation.
//! Firearms use a magazine and attack clock. Only melee commits to an
//! attack point during its windup.
use super::*;
use crate::{
    catalog::{Detail, Kind as Good},
    play::{Focus, Journey, health::Wound},
    pulse::{PulseData, PulseFx},
    room::{Object, RoomKey},
    story::StoryRequest,
};

mod chief;
mod club;
mod grenade;
mod ladder;
mod projectile;
pub(crate) use projectile::Projectile;
pub(super) use projectile::advance_projectiles;
mod tactics;
use tactics::Weapon;

impl Observer {
    fn sight_from_horn(&mut self, room: &Room, mut horn: Vec2) {
        if room.ray_blocker(horn).is_some() {
            horn.y -= 20. / TILE;
        }
        // Unit.look samples from inside the body. Our interaction ray
        // skips its first cell, so never move its origin into or past cover.
        if room.ray_blocker(horn).is_none() && room.line_open(self.eye, horn) {
            self.eye = horn;
        }
    }
}

// UnitRaider.aiState is a command, independent of the current gait. A
// stationary gunner can still be tracking and firing at a last sighting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Order {
    #[default]
    Patrol,
    React,
    Search,
    Advance,
    Hold,
    Escape,
    Prepare,
    Dash,
}

// UnitRaider keeps the direction of travel independent of the direction
// the body, eyes and weapon currently face. Count animation ticks, not TPS.
#[derive(Clone)]
struct Look {
    facing: f32,
    remaining: u8,
}

impl Look {
    fn tick(&mut self, desired: f32, grounded: bool) {
        if self.remaining == 0 && self.facing != desired {
            self.facing = desired;
            self.remaining = if grounded { 5 } else { 30 };
        }
        self.remaining = self.remaining.saturating_sub(1);
    }
}

#[derive(Default, Clone)]
pub(super) struct Combat {
    look: Option<Look>,
    pub(super) floating_grip: Option<Vec2>,
    order: Order,
    charging: bool,
    pub(super) jump_delay: u8,
    pub(super) recovery: u16,
    pub(super) arm_frame: u16,
    pub(super) crouched: bool,
    pub(super) windup: u8,
    pub(super) watched: Option<levitation::Lift>,
    confirmed: bool,
    remembered: u8,
    club: Option<Box<club::Club>>,
    grenades: Option<u8>,
    deployment_delay: u16,
    chief: Option<Box<chief::State>>,
    burst: u8,
    tactics: Option<Box<tactics::Tactics>>,
    grip: ladder::Grip,
    pub(super) alerted: bool,
    // areaTestTip expires on return to patrol. The observation bonus
    // granted by alarma and the no_agro wake-up persist beyond it.
    pub(super) siren_ready: bool,
}

impl Combat {
    pub(super) fn new(stats: &Stats, obj: &Object, facing: f32) -> Self {
        let rig = stats.rig;
        Self {
            look: stats.raider().then_some(Look {
                facing,
                remaining: 0,
            }),
            chief: (rig == Rig::Bossraider).then(|| Box::new(chief::State::new(obj))),
            tactics: tactics::Tactics::new(rig),
            ..default()
        }
    }

    // UnitRaider.alarma tests aiState <= 1. A suspicious sound can
    // change aiSpok before the next order is selected.
    pub(super) fn patrolling(&self) -> bool {
        self.order == Order::Patrol
    }

    // The deployment slots belong to the room. Only the short attack
    // cooldown belongs to this brain, independent of its primary weapon.
    fn request_deployment(&mut self, contact: bool) -> bool {
        if !contact || self.deployment_delay > 0 {
            return false;
        }
        self.deployment_delay = 300;
        true
    }

    #[cfg(feature = "client")]
    pub(super) fn reacting(&self) -> bool {
        self.order == Order::React
    }

    #[cfg(feature = "client")]
    pub(super) fn watching_lift(&self) -> bool {
        self.watched.is_some()
    }

    pub(super) fn forget_contacts(&mut self) {
        self.watched = None;
        self.remembered = 0;
    }

    pub(super) fn interrupt_search(&mut self) {
        self.grip.release();
        self.forget_contacts();
        self.order = Order::Advance;
        self.charging = false;
    }

    // UnitRaider.t_chCel counts unsuccessful sight checks, not frames.
    // A noise cannot establish a target, even when it interrupts a search.
    fn remembers(&mut self, contact: Detection, loud: bool) -> bool {
        if contact == Detection::Seen {
            self.remembered = 6;
            return false;
        }
        if loud || self.remembered == 0 {
            return false;
        }
        self.remembered -= 1;
        true
    }
}

impl Brain {
    fn sighted(&mut self, base: u8, ranged: bool) {
        self.combat.watched = None;
        self.combat.confirmed = true;
        // aiState 5 consumes the current order. A second sighting
        // during the delay must not start another reaction.
        if self.combat.patrolling() && base != 0 {
            let delay = if ranged { base } else { base / 4 };
            self.combat.order = Order::React;
            self.decision = delay + fastrand::u8(0..20);
        }
    }
}

pub(super) struct Context<'a, 'w, 's> {
    pub source: usize,
    pub actor: &'a Player,
    pub id: PlayerId,
    pub pet: Option<Vec2>,
    pub vitals: &'a Vitals,
    pub targets: &'a mut grip::Targets<'w, 's>,
    pub senses: &'a mut Senses,
    pub population: &'a mut opponents::Population,
    pub journey: &'a mut Journey,
    pub content: &'a PipData,
    pub catalog: &'a Catalog,
    pub commands: &'a mut Commands<'w, 's>,
    pub enabled: bool,
}

impl Context<'_, '_, '_> {
    pub(super) fn active(&self) -> bool {
        self.enabled && self.vitals.active()
    }

    pub(super) fn boss_target(&mut self, room: &Room, stats: &Stats, chance: f32) -> (Vec2, bool) {
        boss_target(
            room,
            (self.id, self.actor),
            self.pet,
            chance,
            self.journey,
            stats.combat_track.as_ref(),
        )
    }

    pub(super) fn perception(&mut self) -> Perception<'_> {
        Perception {
            player: self.actor,
            bonuses: &self.vitals.bonuses,
            senses: self.senses,
            population: self.population,
            journey: self.journey,
        }
    }
}

#[derive(Message)]
pub(crate) struct Attack {
    origin: Vec2,
    source: Source,
    damage: f32,
    penetration: f32,
    critical: Critical,
    kind: u8,
    sound: String,
}

impl opponents::Population {
    // Gun volleys spawn after this frame's sweep. Save the target now, as
    // the room may already be cached by the time the shot first advances.
    fn shot_target(&self, id: Option<Entity>) -> Option<Offender> {
        let mark = self.get(id?)?;
        (mark.group != Group::Companions).then(|| mark.resident())
    }
}

enum Source {
    Club(Entity, club::Hit),
    Touch(Entity),
    Ranged(projectile::Volley),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShotScene {
    Visible,
    Scheduled,
    Evacuated,
}

// A linked wall gun aims horizontally, regardless of who activated it.
// Its pellets travel through the same world contacts as a hostile gun.
pub(crate) fn mount_shot(
    (origin, facing, faction): (Vec2, i8, i32),
    weapon: &crate::pip_data::RangedSpec,
    level: f32,
) -> Attack {
    Attack {
        origin,
        source: Source::Ranged(projectile::Volley {
            mount: WeaponMount::Separate,
            gunner: crate::pulse::Gunner::Fixed,
            rival: None,
            id: weapon.id.clone(),
            variant: 0,
            faction,
            aim: origin + Vec2::X * f32::from(facing),
            skill: 1.,
            precision: 1.,
            spread: weapon.deviation,
        }),
        damage: weapon.damage * (1. + level * 0.05),
        penetration: weapon.penetration,
        // UnitDamager scales damage but does not inherit Unit.setLevel.
        critical: Critical::weapon(weapon.crit, weapon.crit_damage, 0.),
        kind: weapon.kind,
        // The flamer fires every frame. Each pulse sustains the mixer voice.
        sound: weapon.sound.clone(),
    }
}

impl Attack {
    pub(crate) fn launch_hidden(
        &self,
        commands: &mut Commands,
        catalog: &Catalog,
        data: &PipData,
        location: (&Room, RoomKey, ShotScene),
        art: Option<&PulseData>,
        sound: impl FnOnce(&str),
    ) {
        if let Source::Ranged(volley) = &self.source {
            if !self.sound.is_empty() {
                sound(&self.sound);
            }
            volley.launch(self, catalog, data, location, art, commands);
        }
    }

    pub(super) fn touch(target: Entity, origin: Vec2, spec: &TurretSpec) -> Self {
        Self {
            origin,
            source: Source::Touch(target),
            critical: Critical::default(),
            penetration: 0.,
            damage: spec.damage * (0.8 + fastrand::f32() * 0.4),
            kind: spec.contact,
            sound: String::new(),
        }
    }
}

impl Brain {
    // UnitBossRaider.setNull returns to the starting point even on a
    // short revisit. UnitBossUltra.setNull only resets the AI phase.
    // Neither override restarts the countdown or recreates the shield.
    pub(crate) fn reenter_boss(&mut self, obj: &Object, position: &mut Position, hp: f32) {
        self.mode = Mode::Idle;
        self.tracking = false;
        self.aimed_at_pet = false;
        self.collapse = None;
        if let Some(state) = &mut self.ultra {
            state.reenter(hp);
        } else if let Some(moon) = &mut self.moon {
            moon.reenter(obj.triggered);
            self.veil = veil::Veil::None;
            self.clip = if moon.flying { Clip::Fly } else { Clip::Stay };
            self.frame = 0;
            self.cursor = 0.;
        } else {
            position.0 = obj.center.into();
            self.previous = position.0;
            self.velocity = Vec2::ZERO;
            self.ground = None;
            if let Some(state) = self.combat.chief.as_mut() {
                state.reset();
            }
            if let Some(state) = self.necr.as_mut() {
                state.reenter(obj.triggered);
                self.clip = Clip::Stay;
                self.frame = 0;
                self.cursor = 0.;
            }
        }
    }

    pub(super) fn look_direction(&self) -> f32 {
        // Unit.checkStairs sets storona from the ladder face. Combat look
        // hysteresis can point at a target behind the climbing sprite.
        if self.combat.climbing() {
            return self.facing;
        }
        self.combat
            .look
            .as_ref()
            .map_or(self.facing, |look| look.facing)
    }

    pub(super) fn advance_look(&mut self) {
        self.combat.jump_delay = self.combat.jump_delay.saturating_sub(1);
        if let Some(look) = &mut self.combat.look {
            let desired = self
                .combat
                .tactics
                .as_mut()
                .and_then(|t| t.aim_side.take())
                .unwrap_or(self.facing);
            look.tick(desired, self.ground.is_some());
        }
    }

    // UnitRaider.control lets a search order finish after aiSpok reaches
    // zero, but its old destination must no longer steer, climb or drop.
    fn rest_aim(&mut self, body: &Body) {
        if self.memory == 0 {
            self.target = body.feet + vec2(self.look_direction() * body.size.x * 2., body.size.y);
        }
    }

    // Unit.findCel never considers the player for F_PLAYER residents.
    // Prisoners can still walk and fade in and out with their stride.
    pub(super) fn peaceful_patrol(
        &mut self,
        stats: &Stats,
        body: &Body,
        obj: &Object,
        enabled: bool,
    ) {
        self.memory = 0;
        self.tracking = false;
        self.through = false;
        self.combat.windup = 0;
        self.combat.club = None;
        self.combat.charging = false;
        self.combat.grip.release();
        self.combat.arm_frame = 0;
        self.combat.tick_weapon();
        if enabled
            && !body.lifted
            && self.stun == 0
            && let Some(spec) = &obj.actor
        {
            if self.decision == 0 || !self.combat.patrolling() {
                self.start_patrol(&spec.ai, stats.no_stroll);
            } else {
                self.decision -= 1;
            }
            self.patrol_step(stats, body);
            self.rest_aim(body);
        } else {
            self.mode = Mode::Idle;
            self.decision = 0;
        }
    }

    // True only when a free-roaming patrol chose to rest this turn.
    fn start_patrol(&mut self, ai: &str, no_stroll: bool) -> bool {
        self.combat.interrupt_search();
        self.combat.order = Order::Patrol;
        self.combat.siren_ready = false;
        self.decision = fastrand::u8(40..90);
        let stroll = !no_stroll && !matches!(ai, "stay" | "quiet" | "sniper");
        self.mode = if stroll && fastrand::bool() {
            Mode::Patrol
        } else {
            Mode::Idle
        };
        stroll && self.mode == Mode::Idle
    }

    fn patrol_step(&mut self, stats: &Stats, body: &Body) {
        if body.wet {
            self.mode = Mode::Patrol;
        }
        let leap = self.patrol(body, false);
        if body.wet || leap {
            self.raider_jump(stats, body, if body.wet { 1. } else { 0.5 });
        }
    }

    // Check a short gap only when a quarter of the body overhangs.
    // An uninterrupted walk doesn't choose a new heading on each order.
    pub(super) fn patrol(&mut self, body: &Body, hunter: bool) -> bool {
        if self.mode != Mode::Patrol {
            return false;
        }
        let ahead = body.feet.x + self.facing * body.size.x * 0.25;
        if !self
            .wall
            .take()
            .is_some_and(|wall| wall.blocks(self.facing))
        {
            if !self.at_edge(ahead) {
                return false;
            }
            let heading = if hunter {
                self.facing
            } else {
                self.look_direction()
            };
            if body.try_gap_jump(heading) {
                return true;
            }
        }
        let back = body.feet.x - self.facing * body.size.x * 0.25;
        // Only a raider checks the other side of a narrow platform before turning.
        if !hunter && self.at_edge_toward(back, -self.facing) {
            self.mode = Mode::Idle;
            return false;
        }
        self.facing = -self.facing;
        if self.ground.is_some() && fastrand::f32() < 0.1 {
            self.mode = Mode::Idle;
        }
        false
    }

    // Weapon.step lets a levitated gun pivot independently. A gun fixed
    // to the body aims into its current forward half-plane until it turns.
    pub(super) fn weapon_target(&self, stats: &Stats, origin: Vec2) -> Vec2 {
        if stats.floating_weapon {
            self.target
        } else {
            vec2(
                origin.x + (self.target.x - origin.x).abs() * self.look_direction(),
                self.target.y,
            )
        }
    }

    fn attack_origin(&self, species: &Species, body: &Body) -> Vec2 {
        if species.stats.frame_mount() {
            self.mount_pose(species, body.feet).grip
        } else {
            body.feet + Vec2::Y * body.size.y * 0.6
        }
    }

    // UnitRaider and UnitZombie both check two heights directly above
    // the feet and one tile ahead before attempting a full jump.
    pub(super) fn jump_clear(&self, body: &Body) -> bool {
        [0., self.look_direction() * 40. / TILE]
            .into_iter()
            .all(|x| {
                [85., 125.].into_iter().all(|height| {
                    let p = (body.feet + vec2(x, height / TILE)).floor().as_ivec2();
                    !body.room.tile(p.x, p.y).solid
                })
            })
    }

    pub(super) fn jump_vertical(&mut self, speed: f32) {
        self.combat.jump_delay = fastrand::u8(30..80);
        self.velocity.y = speed * SPEED;
    }

    pub(super) fn try_wall_hop(&mut self, wall: WallSide, hop: bool, lift: &mut f32) {
        self.turn_at_wall(wall, hop, self.ground.is_some());
        if hop {
            *lift = 1.;
        }
    }

    // UnitRaider.jump modifies the incoming stride, including a backstep.
    fn raider_jump(&mut self, stats: &Stats, body: &Body, lift: f32) {
        if self.ground.is_some() {
            self.jump_vertical(stats.jump * lift);
            if self.facing < 0. {
                self.velocity.x *= 0.8;
            } else {
                self.velocity.x += self.look_direction() * stats.acceleration * 2. * SPEED;
            }
        } else {
            self.combat.jump_delay = fastrand::u8(30..80);
        }
        if body.wet {
            self.velocity.y += stats.acceleration * SPEED;
        } else if self.swimming > 0 {
            self.velocity.y = stats.jump * 0.6 * SPEED;
        }
    }

    fn pursue_on_foot(&mut self, stats: &Stats, body: &Body) {
        if body.lifted {
            // UnitRaider uses levitaccel instead of jumps or wall detours.
            return;
        }
        let rise = self.target.y - (body.feet.y + body.size.y);
        self.through = rise < -REACH && body.feet.y >= REACH;
        if self.wings.is_some() && (self.soaring() || body.wet || rise > REACH) {
            // Keep the contact for wing steering.
            return;
        }
        let climb = rise > 40. / TILE
            && self.combat.jump_delay == 0
            && self.decision % 2 == 1
            && self.jump_clear(body);
        let mut lift = if climb || body.wet && rise > 0. && fastrand::f32() < 0.7 {
            1.
        } else {
            0.
        };
        if self.at_edge(body.feet.x) && rise >= -40. / TILE && fastrand::bool() {
            lift = 0.5;
        }
        // aiTTurn measures actual pressure against a wall. A ceiling
        // impact, low passage or a lower target uses it up faster.
        let heading = self.facing;
        if let Some(wall) = self.wall.take().filter(|wall| wall.blocks(self.facing)) {
            if (self.target.x - body.feet.x) * self.facing < 0. {
                self.facing = wall.away();
                self.turn = fastrand::i16(5..25);
            } else {
                let hop = !self.jump_blocked
                    && rise >= -100. / TILE
                    && self.jump_clear(body)
                    && fastrand::f32() >= 0.1;
                self.try_wall_hop(wall, hop, &mut lift);
            }
        }
        // A detour or a leap writes tstor after the fixed gun's aim.
        // Keep the backward gait rule, but turn the body with the legs.
        if (self.facing != heading || lift > 0.)
            && let Some(side) = self
                .combat
                .tactics
                .as_mut()
                .and_then(|t| t.aim_side.as_mut())
        {
            *side = self.facing;
        }
        if lift > 0. {
            self.raider_jump(stats, body, lift);
        }
    }

    pub(super) fn raider(
        &mut self,
        species: &Species,
        object: &Object,
        body: &Body,
        ctx: &mut Context,
    ) -> bool {
        let stats = &species.stats;
        let Some(spec) = &object.actor else {
            return false;
        };
        self.combat.charging = false;
        if self.combat.arm_frame > 0 {
            self.combat.arm_frame = (self.combat.arm_frame + 1) % 9;
        }
        if spec.no_agro && !self.combat.alerted {
            self.peaceful_patrol(stats, body, object, ctx.enabled);
            return false;
        }
        self.combat.tick_weapon();
        self.swimming = if body.wet {
            10
        } else {
            self.swimming.saturating_sub(1)
        };
        self.through = false;
        if !ctx.active() {
            self.pause_control();
            self.combat.grip.release();
            self.combat.windup = 0;
            self.combat.club = None;
            self.decision = 0;
            return false;
        }
        let origin = self.attack_origin(species, body);
        let weapon = self.combat.weapon(stats, spec, ctx.content);
        // Weapon.actions ticks dkol even if the owner can no longer
        // pull the trigger. These are the later shots, not a new burst.
        if let Weapon::Gun(gun) = weapon
            && self.combat.follow_up(gun)
        {
            self.squad_action(species, spec, gun, origin, tactics::Fire::FollowUp, ctx);
        }
        // UnitRaider.control resets aiState only for stun. Weapon.actions
        // still advances the swing or burst already in flight.
        if self.stun > 0 {
            self.mode = Mode::Idle;
            self.combat.order = Order::Patrol;
            self.combat.grip.release();
            self.decision = 2; // aiTCh = 3 followed by its normal decrement
            if let Weapon::Club(club) = weapon {
                self.swing_club(stats, club, origin, body, ctx);
            }
            return false;
        }
        let ranged = matches!(weapon, Weapon::Gun(_) | Weapon::Throw(_));
        let alicorn = stats.rig == Rig::Alicorn;
        // A completed reaction or a fresh sighting during combat can
        // release a Vortex. A sound or a remembered point cannot.
        let mut deploy = self.combat.order == Order::React && self.decision == 0 && self.tracking;
        if alicorn {
            if self.rival.is_none() && self.calls_alicorn() {
                ctx.commands
                    .write_message(nest::Hatch::Reinforce(crate::play::ReserveCall::Alicorn));
            }
            if self.decision > 0 {
                self.decision -= 1;
            } else {
                // UnitAlicorn changes aiState on the decision clock. A
                // sighting raises aiSpok first, without changing patrol.
                if self.alicorn_decision() && self.rival.is_none() {
                    if !self.tracking {
                        self.target = body.feet;
                    }
                    ctx.commands.write_message(Alarm::AlicornCall {
                        source: ctx.source,
                        group: stats.current_group(self.allegiance),
                        target: self.target,
                    });
                }
                if self.mode.chasing() {
                    self.decision = fastrand::u8(100..200);
                } else if self.start_patrol(&spec.ai, stats.no_stroll)
                    && !body.wet
                    && !self.soaring()
                    && stats.aspect == Some(Aspect::Veil)
                    && fastrand::bool()
                {
                    self.hide_at_rest();
                }
            }
        } else {
            let delta = self.target - (body.feet + Vec2::Y * body.size.y);
            if self.next_order(stats, &spec.ai, weapon, delta) && self.rival.is_none() {
                let radius = if matches!(stats.rig, Rig::Ranger | Rig::Encl) {
                    2000.
                } else {
                    500.
                };
                ctx.commands.write_message(Alarm::call(
                    body.feet,
                    radius,
                    stats.current_group(self.allegiance),
                ));
            }
            if self.evade_grenade(stats, body, &ctx.population.grenades) {
                return false;
            }
        }
        let sense = self.decision % 10 == 1;
        if sense {
            let calm = self.memory == 0;
            let mut observer =
                body.observer(stats, self.look_direction(), self.level, self.notice_delay);
            observer.vision = match stats.rig {
                Rig::Zebra => stats.vision * 1.3,
                Rig::Alicorn if self.memory > 0 => 2.,
                Rig::Alicorn if ctx.journey.land.alicorn_alarm => 1.5,
                Rig::Alicorn => 0.7,
                _ => stats.vision,
            };
            if !calm && stats.rig != Rig::Alicorn {
                observer.vision *= 1.5;
            }
            if stats.rig == Rig::Ranger && self.combat.alerted {
                observer.perception += 5.;
            }
            if alicorn {
                observer.sight_from_horn(body.room, origin);
            }
            let look_around = if alicorn {
                self.mode.chasing()
            } else {
                !matches!(self.combat.order, Order::Patrol | Order::React)
            };
            if look_around {
                observer.facing = None;
            }
            let scan = self.decision % 30 == 1;
            let previous = self.rival;
            let (detected, loud) = self.scan_target(stats, body, observer, &mut ctx.perception());
            // A lost rival cannot become a remembered sighting of the player.
            if previous.is_some() || self.rival.is_some() {
                self.combat.remembered = 0;
            }
            let remembered =
                stats.raider() && self.rival.is_none() && self.combat.remembers(detected, loud);
            if remembered {
                ctx.journey
                    .scene
                    .engage(self.quarry, stats.combat_track.as_ref());
                self.target = player_target(body.room, ctx.actor);
                self.tracking = true;
            }
            if self.tracking {
                if alicorn && scan && self.rival.is_none() {
                    ctx.commands.write_message(Alarm::Telepathy {
                        source: ctx.source,
                        group: stats.current_group(self.allegiance),
                        player: self.quarry,
                        target: self.target,
                    });
                }
                if remembered {
                    self.combat.watched = None;
                } else {
                    self.memory = self.memory_limit() + 10;
                    if self.rival.is_none()
                        && !spec.alarm.is_empty()
                        && ctx
                            .journey
                            .campaign
                            .write()
                            .triggers
                            .insert(spec.alarm.clone())
                    {
                        ctx.commands.write_message(StoryRequest::Script {
                            id: spec.alarm.clone(),
                            owner: object.code.clone(),
                        });
                        self.mode = Mode::Idle;
                        self.combat.windup = 0;
                        return false;
                    }
                    if !alicorn {
                        deploy |= !self.combat.patrolling();
                        self.sighted(stats.reaction, ranged);
                    }
                }
            } else {
                // UnitRaider searches around the last contact, without
                // following the player's current position after losing it.
                if !loud && self.memory > 0 && self.combat.watched.is_none() {
                    let range = if alicorn && self.mode.chasing() && self.decision % 50 == 1 {
                        vec2(320., 160.)
                    } else if stats.raider() && self.memory % 5 == 1 {
                        Vec2::splat(80.)
                    } else {
                        Vec2::ZERO
                    };
                    if range != Vec2::ZERO {
                        self.target +=
                            vec2(fastrand::f32() - 0.5, fastrand::f32() - 0.5) * range / TILE;
                    }
                }
                self.lose_sight(detected, loud, ctx.actor, observer.eye);
                if !alicorn {
                    // An unconfirmed sound is abandoned earlier than a
                    // search for someone this guard has already seen.
                    if !loud && !self.combat.confirmed && self.memory < 15 {
                        self.memory = 0;
                    }
                    if self.memory == 0 {
                        self.combat.watched = None;
                    }
                }
                if loud {
                    self.combat.watched = None;
                }
                if scan
                    && matches!(
                        stats.rig,
                        Rig::Normal | Rig::Zebra | Rig::Merc | Rig::Ranger | Rig::Encl
                    )
                    && ctx.vitals.active()
                    && let Some(lift) = ctx.senses.carried
                    && lift.visible(
                        observer.center,
                        body.size.y,
                        observer.facing,
                        observer.vision,
                        |a, b| body.room.line_open(a, b),
                    )
                {
                    // Ordinary lifted objects only raise suspicion. They
                    // never replace the guard's waypoint or command a turn.
                    if lift.mine.is_some() {
                        // UnitRaider calls alarma on a levitated mine before
                        // choosing to escape or shoot at it.
                        if self.combat.patrolling() {
                            self.alarm_guard(lift.center, ctx.journey.land.alicorn_alarm);
                        }
                        self.target = lift.center;
                        self.memory = self.memory_limit() + 10;
                    } else {
                        self.memory = 8;
                    }
                    self.combat.watched = Some(lift);
                }
            }
        }
        // A foreign placement has no deployment slots in this room.
        if spec.deployments > 0 && self.home().is_none() && self.combat.request_deployment(deploy) {
            let center = body.feet + Vec2::Y * body.size.y * 0.5;
            ctx.commands
                .write_message(nest::Hatch::Deploy(ctx.source, center));
        }
        if stats.raider() || alicorn {
            self.rest_aim(body);
        }
        if let Weapon::Club(club) = weapon {
            self.swing_club(stats, club, origin, body, ctx);
        } else {
            self.combat.club = None;
        }
        if self.combat.order == Order::React {
            self.mode = Mode::Idle;
            return false;
        }
        if alicorn && !self.mode.chasing() {
            self.patrol_step(stats, body);
            return false;
        }
        let mut mine = None;
        if let Some(watched) = self.combat.watched.filter(|lift| lift.mine.is_some()) {
            let active = ctx.senses.carried.filter(|lift| {
                lift.mine.is_some()
                    && lift.mine == watched.mine
                    && body.room.line_open(origin, lift.center)
            });
            if let Some(lift) = active {
                self.target = lift.center;
                let delta =
                    lift.center - Vec2::Y * lift.half.y - body.feet - Vec2::Y * body.size.y * 0.5;
                if delta.length_squared() < (400. / TILE).powi(2) {
                    self.flee_explosive(delta.x);
                    return false;
                }
                if matches!(weapon, Weapon::Gun(_)) {
                    mine = lift.enemy_mine(stats.faction_for(object));
                }
            }
        }
        if !alicorn && self.combat.patrolling() && mine.is_none() {
            self.patrol_step(stats, body);
            return false;
        }
        if !body.lifted
            && stats.climb > 0.
            && mine.is_none()
            && spec.ai != "sniper"
            && self.combat.can_climb()
        {
            if self.seek_ladder(body, stats.climb)
                && stats.rig != Rig::Ranger
                && !matches!(weapon, Weapon::Throw(_))
            {
                return false;
            }
        } else {
            self.combat.grip.release();
        }
        if alicorn {
            let delta = self.target - body.feet - Vec2::Y * body.size.y;
            if self.decision % 15 == 1 && delta.x.abs() > 100. / TILE && fastrand::f32() < 0.8 {
                self.facing = delta.x.signum();
            }
            self.through = delta.y < -REACH && body.feet.y >= REACH;
            return false;
        }
        self.squad_step(species, spec, body, ctx, weapon, mine)
    }
}

#[test]
fn deployment_needs_a_contact_and_its_own_three_hundred_frame_cooldown() {
    let mut combat = Combat {
        recovery: 40,
        ..default()
    };
    assert!(!combat.request_deployment(false));
    assert!(combat.request_deployment(true));
    assert_eq!(combat.recovery, 40);
    for _ in 1..300 {
        combat.tick_weapon();
        assert!(!combat.request_deployment(true));
    }
    combat.tick_weapon();
    assert!(!combat.request_deployment(false));
    assert!(combat.request_deployment(true));
}

#[test]
fn patrol_keeps_its_turn_when_momentum_hits_the_old_wall() {
    let mut room = crate::creature::tests::arena();
    room.tiles[8 + 4].solid = true;
    let body = Body::dry(&room, vec2(3.5, 1.), Vec2::ONE);
    let mut brain = Brain {
        facing: 1.,
        velocity: Vec2::X,
        mode: Mode::Patrol,
        decision: 20,
        ..default()
    };
    let dt = 1. / crate::SIMULATION_HZ as f32;
    brain.travel(&body, dt, 0.);
    brain.patrol(&body, false);
    assert_eq!(brain.facing, -1.);
    brain.velocity = Vec2::X;
    brain.travel(&body, dt, 0.);
    brain.patrol(&body, false);
    assert_eq!(brain.facing, -1.);
    brain.wall = None;
    brain.ground = Some(vec2(0., 8.));
    brain.start_patrol("", false);
    assert_eq!(brain.facing, -1.);
    assert!((40..90).contains(&brain.decision));

    // On a narrow support the raider cannot retreat. A hunter still
    // turns away from the same wall, even if it then pauses.
    brain.mode = Mode::Patrol;
    brain.wall = Some(WallSide::Left);
    brain.ground = Some(vec2(3.4, 3.6));
    let mut hunter = brain.clone();
    brain.patrol(&body, false);
    hunter.move_hunter(&body, 18., Vec2::ZERO);
    assert!(brain.mode == Mode::Idle && brain.facing == -1.);
    assert_eq!(hunter.facing, 1.);
}

#[test]
#[ignore = "requires the compiled raider definition"]
fn low_ceiling_blocks_a_raider_jump_and_the_detour_survives_retargeting() {
    let data = &crate::content::CREATURES;
    let stats = &data.entries["raider1"].stats;
    let room = crate::creature::tests::arena();
    let runner = || Brain {
        facing: 1.,
        ground: Some(vec2(0., 8.)),
        wall: Some(WallSide::Right),
        target: vec2(7., 2.),
        turn: 10,
        ..default()
    };
    let body = Body::dry(&room, vec2(3.5, 1.), vec2(1., 2.));
    let mut clear = runner();
    clear.wall = None;
    clear.target.y = body.feet.y + body.size.y + 2.;
    clear.decision = 3;
    clear.pursue_on_foot(stats, &body);
    assert_eq!(clear.velocity.y, stats.jump * SPEED);
    assert_eq!(clear.velocity.x, stats.acceleration * 2. * SPEED);
    clear.velocity = Vec2::ZERO;
    clear.pursue_on_foot(stats, &body);
    assert_eq!(clear.velocity.y, 0.);

    for side in [1., -1.] {
        let mut gunner = Brain {
            facing: side,
            ..runner()
        };
        gunner.step_back_from_target(stats, &body, side);
        assert!(gunner.velocity.x * side < 0.);
        assert_eq!(gunner.velocity.y, stats.jump * 0.4 * SPEED);
        assert_eq!(gunner.look_direction(), side);
    }
    let mut tunnel = crate::creature::tests::arena();
    tunnel.tiles[3 * 8 + 4].solid = true;
    let body = Body {
        room: &tunnel,
        ..body
    };
    let mut blocked = runner();
    blocked.combat.look = Some(Look {
        facing: 1.,
        remaining: 0,
    });
    blocked
        .combat
        .tactics
        .get_or_insert_with(Default::default)
        .aim_side = Some(1.);
    blocked.pursue_on_foot(stats, &body);
    assert!((5..25).contains(&blocked.turn));
    blocked.advance_look();
    assert_eq!(blocked.look_direction(), -1.);
    blocked.decision = 15;
    blocked.steer_raider(stats.rig, blocked.target.x - body.feet.x);
    assert_eq!(blocked.velocity, Vec2::ZERO);
    assert_eq!(blocked.facing, -1.);
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled creature animations"]
fn retreat_reverses_the_pose_but_preserves_hoof_timing_and_landing_material() {
    let data = &crate::content::CREATURES;
    let guard = &data.entries["encl1"];
    let mut brain = Brain {
        combat: Combat {
            order: Order::Advance,
            look: Some(Look {
                facing: -1.,
                remaining: 5,
            }),
            ..default()
        },
        mode: Mode::Patrol,
        ground: Some(vec2(0., 2.)),
        ground_mat: 1,
        facing: 1.,
        velocity: Vec2::X * SPEED,
        memory: MEMORY,
        ..default()
    };
    for _ in 0..6 {
        brain.animate(guard, false);
    }
    assert_eq!((brain.clip, brain.frame), (Clip::Trot, 5));
    let reversed = guard.clips[&Clip::Trot].frames.len() - 1 - 5;
    assert_eq!(brain.pose_frame(guard), reversed);
    brain.velocity.x *= -1.;
    assert_eq!(brain.pose_frame(guard), reversed);
    let sound =
        |falling, pulse| brain.footstep(&guard.stats, Vec2::ZERO, Vec2::ZERO, falling, pulse);
    assert!(matches!(
        sound(0., true),
        Some(MotionEvent::Step {
            phase: 5,
            mat: 1,
            ..
        })
    ));
    assert!(sound(0., false).is_none());
    assert!(matches!(
        sound(6., false),
        Some(MotionEvent::UnitLand { mat: 1, .. })
    ));

    let raider = &data.entries["raider1"];
    brain.velocity.x = 7. * SPEED;
    brain.animate(raider, false);
    assert_eq!(brain.clip, Clip::Trot);
    brain.mode = Mode::Pursue;
    assert!(brain.raider_run(&raider.stats));
    brain.animate(raider, false);
    assert_eq!(brain.clip, Clip::Trot);
    brain.combat.charging = true;
    brain.animate(raider, false);
    assert_eq!(brain.clip, Clip::Run);
}

#[test]
fn raider_turn_interval_depends_on_ground_at_the_turn() {
    let mut look = Look {
        facing: 1.,
        remaining: 0,
    };
    for (grounded, interval) in [(true, 5), (false, 30)] {
        look.tick(-1., grounded);
        for _ in 1..interval {
            look.tick(1., !grounded);
            assert_eq!(look.facing, -1.);
        }
        look.tick(1., grounded);
        assert_eq!(look.facing, 1.);
        for _ in 1..interval {
            look.tick(1., grounded);
        }
    }
}

#[test]
fn only_a_confirmed_raider_target_survives_six_missed_scans() {
    let mut combat = Combat::default();
    assert!(!combat.remembers(Detection::Heard, true));
    assert!(!combat.remembers(Detection::None, false));
    combat.remembers(Detection::Seen, true);
    for _ in 0..6 {
        assert!(combat.remembers(Detection::None, false));
    }
    assert!(!combat.remembers(Detection::None, false));
    combat.remembers(Detection::Seen, true);
    combat.interrupt_search();
    assert!(!combat.remembers(Detection::None, false));
    let mut brain = Brain::default();
    brain.combat.remembers(Detection::Seen, true);
    brain.forget_lift();
    assert!(!brain.combat.remembers(Detection::None, false));
}

#[test]
fn alicorn_horn_cannot_see_through_the_wall_it_overlaps() {
    let mut room = super::tests::arena();
    let feet = vec2(4.125, 1.);
    let eye = feet + vec2(70. * 0.25, 100. * 0.75) / TILE;
    let horn = feet + vec2(37., 113.) / TILE;
    let target = vec2(6.5, 2.5);
    let sight = |room: &Room| {
        let mut observer = Observer::test_at(eye, Some(1.));
        observer.sight_from_horn(room, horn);
        (observer.eye, room.line_open(observer.eye, target))
    };
    assert_eq!(sight(&room), (horn, true));
    room.tiles[3 * 8 + 5].solid = true;
    assert_eq!(sight(&room), (eye, true));
    room.tiles[2 * 8 + 5].solid = true;
    assert_eq!(sight(&room), (eye, false));
}

#[test]
fn raider_reacts_once_and_does_not_lock_onto_a_noise() {
    let mut guard = Brain::default();
    guard.sighted(40, true);
    let delay = guard.decision;
    assert!((40..60).contains(&delay));
    assert_eq!(guard.combat.order, Order::React);
    assert!(!guard.combat.siren_ready);
    guard.sighted(10, false);
    assert_eq!(guard.decision, delay);
    let mut melee = Brain::default();
    melee.sighted(40, false);
    assert!((10..30).contains(&melee.decision));
    guard.alert(Vec2::ZERO);
    assert_eq!(guard.combat.order, Order::Advance);
    assert!(guard.combat.siren_ready);

    let actor = Player::new(vec2(50., 10.));
    let mut listener = Brain {
        facing: 1.,
        ..default()
    };
    listener.search(Detection::None, true, &actor, Vec2::ZERO);
    assert!(!listener.tracking);
    assert_eq!(listener.memory, MEMORY - 1);
    assert!(listener.target.x < actor.feet.x - 100. / TILE);
    listener.search(Detection::Heard, true, &actor, Vec2::ZERO);
    assert!(!listener.tracking);
    assert!((listener.target - actor.feet).abs().max_element() <= 100. / TILE);
    listener.mode = Mode::Pursue;
    listener.through = true;
    listener.decision = 65;
    for _ in 0..MEMORY - 1 {
        listener.search(Detection::None, false, &actor, Vec2::ZERO);
    }
    assert!(listener.mode == Mode::Idle && !listener.through);
    assert_eq!((listener.memory, listener.decision), (0, 0));
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Output<'w, 's> {
    sound: MessageWriter<'w, SpatialCue>,
    numbers: MessageWriter<'w, CombatNumber>,
    art: Option<Res<'w, PulseData>>,
    commands: Commands<'w, 's>,
}

pub(super) fn resolve(
    mut actions: MessageReader<Attack>,
    (room, journey, story): (Res<Room>, Res<Journey>, Res<crate::story::StoryState>),
    (catalog, data, time): (Res<Catalog>, Res<PipData>, Res<Time<Fixed>>),
    mut victims: Query<ballistics::VictimBody>,
    mut out: Output,
) {
    for attack in actions.read() {
        let from = attack.origin;
        if !attack.sound.is_empty() {
            out.sound
                .write(SpatialCue(Cue(attack.sound.clone(), 1.), from));
        }
        if room.protects_player() {
            continue;
        }
        let target = match &attack.source {
            Source::Touch(entity) | Source::Club(entity, _) => *entity,
            Source::Ranged(volley) => {
                if !victims.iter().any(|(_, _, stats, _, _)| stats.active()) {
                    continue;
                }
                volley.launch(
                    attack,
                    &catalog,
                    &data,
                    (&room, journey.scene.at, ShotScene::Visible),
                    out.art.as_deref(),
                    &mut out.commands,
                );
                continue;
            }
        };
        let Ok((&id, mut actor, mut vitals, mut inventory, mut focus)) = victims.get_mut(target)
        else {
            continue;
        };
        let (player, stats, bag) = (&mut *actor, &mut *vitals, &mut *inventory);
        if !stats.active() {
            continue;
        }
        let center = player.center(&room);
        // Re-read protection for each pellet. An earlier hit can consume
        // the shield or break armor before the next pellet arrives.
        let protection = Protection::equipped(bag, &catalog, &data).during(&story, id);
        // WClub is a tipBullet=1 hit and shares the base dexterity gate.
        // Body contacts bypass it. Arriving rounds already rolled in flight.
        let can_dodge = match attack.source {
            Source::Club(..) => ballistics::dexterity(stats, &protection) > 0.,
            Source::Touch(_) => true,
            Source::Ranged(_) => false,
        };
        if can_dodge && ballistics::dodges_contact(player, stats, &protection, 0.) {
            out.numbers.write(CombatNumber {
                center,
                kind: NumberKind::Miss(id),
                amount: 0.,
                time: time.elapsed_secs_f64(),
            });
            continue;
        }
        if attack.damage <= 0. {
            continue;
        }
        let hit = DirectHit {
            penetration: attack.penetration,
            critical: attack.critical.roll(),
            ..DirectHit::new(attack.damage, attack.kind)
        };
        let wound = protection.hit(player, stats, hit, bag, &mut focus);
        let amount = wound.amount();
        let defense = (&*data, protection.after_hit(bag));
        if let Source::Club(_, club) = &attack.source {
            club.apply(
                attack,
                (hit, wound),
                (player, stats, &room),
                defense,
                &mut focus,
                &mut out,
            );
        } else if matches!(attack.source, Source::Touch(_)) {
            contact_feedback(
                &mut out.commands,
                (player.feet, center, from),
                hit,
                Some((player, stats, &room, amount)),
                false,
            );
        }
        out.numbers.write(CombatNumber {
            center: if matches!(attack.source, Source::Touch(_)) {
                center
            } else {
                from
            },
            kind: hit.number(id),
            amount,
            time: time.elapsed_secs_f64(),
        });
    }
}
