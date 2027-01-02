//! The Thunderhead orbits one flight arena. Its gun sockets use coordinates
//! on the 2000 × 1000 source image, independent of the smaller damage box.
use super::{barrel::Barrel, *};
use crate::room::{Object, RoomKey};

pub(super) const ZOOM: f32 = 3.;
const CLEARANCE: f32 = 200. / TILE;
const INTRO: u16 = 150;
const SWEEP: u16 = 180;
const PAUSE: u16 = 30 + 100;
// AS UnitThunderHead.run sets the vulnerable interval from (300,170)
// to (1670,750) on the bitmap. Rust world Y increases upwards.
pub(super) const HIT_OFFSET: Vec2 = Vec2::new(-45. / TILE, 120. / TILE);

struct Socket {
    weapon: usize,
    local: Vec2,
    shield: bool,
}

impl Socket {
    const fn new(weapon: usize, x: i16, y: i16, shield: bool) -> Self {
        Self {
            weapon: weapon - 1,
            local: Vec2::new(x as f32 * ZOOM / TILE, -(y as f32) * ZOOM / TILE),
            shield,
        }
    }

    fn pose(&self) -> usize {
        usize::from(self.local.y < 0.) + 2 * usize::from(self.shield)
    }
}

const SOCKETS: &[Socket] = &[
    Socket::new(1, -850, -340, false),
    Socket::new(1, -770, -340, false),
    Socket::new(1, -690, -340, false),
    Socket::new(2, -610, -340, true),
    Socket::new(2, -530, -340, false),
    Socket::new(3, 370, -336, false),
    Socket::new(3, 420, -336, false),
    Socket::new(3, 470, -336, false),
    Socket::new(3, 520, -336, false),
    Socket::new(4, 750, -173, false),
    Socket::new(4, 820, -173, false),
    Socket::new(4, 890, -173, true),
    Socket::new(5, 585, -17, false),
    Socket::new(5, -585, -17, true),
    Socket::new(6, 710, -17, false),
    Socket::new(6, 770, -17, true),
    Socket::new(1, 420, 402, false),
    Socket::new(1, 500, 402, false),
    Socket::new(2, 580, 402, false),
    Socket::new(2, 660, 402, false),
    Socket::new(2, 740, 402, false),
    Socket::new(3, -110, 304, true),
    Socket::new(3, -60, 304, false),
    Socket::new(4, -10, 304, false),
    Socket::new(4, 40, 304, false),
    Socket::new(5, 90, 304, false),
    Socket::new(5, -470, 470, false),
    Socket::new(6, -420, 470, false),
    Socket::new(6, -370, 470, false),
];
pub(super) const GUNS: u8 = SOCKETS.len() as u8;

fn socket(obj: &Object) -> Option<&'static Socket> {
    let (_, slot) = obj.code.rsplit_once('/')?;
    SOCKETS.get(slot.parse::<usize>().ok()?)
}

pub(super) fn shielded(obj: &Object) -> bool {
    socket(obj).is_some_and(|s| s.shield)
}

fn drone_limits(obj: &Object) -> (u8, u8) {
    match obj.actor.as_ref().map(|a| a.campaign) {
        Some(1) => (3, 18),
        Some(2) => (1, 21),
        _ => (5, 15),
    }
}

#[cfg(feature = "client")]
pub(super) fn valid_child(obj: &Object, kind: &str, slot: u8) -> bool {
    let (spent, total) = drone_limits(obj);
    match kind {
        "ttur" => slot < GUNS,
        "dront" => (GUNS + spent..GUNS + total).contains(&slot),
        _ => false,
    }
}

#[derive(Component)]
pub(super) struct Carrier {
    middle: Vec2,
    intro: u16,
    leg: u16,
    angle: f32,
    radius: f32,
    pull: u16,
    spent: u8,
    total: u8,
    reload_divisor: f32,
    previous: Vec2,
    next: Vec2,
}

pub(super) struct Formation {
    center: Vec2,
    extent: Vec2,
    target: (PlayerId, Vec2),
    armed: bool,
    reload_divisor: f32,
}

impl Carrier {
    pub(super) fn new(obj: &Object, room: &Room) -> Self {
        let middle = vec2(room.columns as f32, room.rows as f32) * 0.5;
        let (spent, total) = drone_limits(obj);
        let mut ship = Self {
            middle,
            intro: INTRO,
            leg: 0,
            angle: 90.,
            radius: 6000.,
            pull: 800,
            spent,
            total,
            reload_divisor: 1.,
            previous: Vec2::ZERO,
            next: Vec2::ZERO,
        };
        // Slots of destroyed turrets and already deployed interceptors
        // still count if the player resumes a save during this encounter.
        for child in room.objects.iter().filter(|c| c.summoned) {
            match child.id.as_str() {
                "ttur" if child.hp == 0. => ship.lost_gun(),
                "dront" => ship.spent += 1,
                _ => {}
            }
        }
        ship.next = ship.orbit();
        ship.previous = ship.next;
        ship
    }

    pub(super) fn position(&self, phase: f32) -> Vec2 {
        self.previous.lerp(self.next, phase) + HIT_OFFSET
    }

    pub(super) fn lost_gun(&mut self) {
        self.reload_divisor += 0.1;
    }

    fn orbit(&self) -> Vec2 {
        let radians = self.angle.to_radians();
        let theta = radians - 12f32.to_radians() * (4. * radians).sin();
        let radius = self.radius + (2. * radians).sin().powi(4) * 1000.;
        self.middle + vec2(theta.sin(), -theta.cos() / 1.6) * (radius / TILE)
    }

    fn maneuver(&mut self) {
        if self.intro > 0 {
            self.intro -= 1;
            self.radius -= f32::from(self.intro.min(20));
        } else {
            if self.leg < SWEEP {
                self.angle = (self.angle + 90. / f32::from(SWEEP)) % 360.;
            }
            self.leg = (self.leg + 1) % (SWEEP + PAUSE);
        }
        self.next = self.orbit();
    }

    pub(super) fn advance(
        &mut self,
        hull: &mut CreatureItem,
        room: &Room,
        players: &mut [AvatarItem],
        commands: &mut Commands,
        pulse: bool,
        phase: f32,
    ) -> Formation {
        let obj = &room.objects[hull.prop.0];
        let alive = hull.health.alive();
        hull.brain.previous = hull.pos.0;
        hull.brain.facing = 1.;
        if pulse {
            // Finish the last leg even if the hull died between control ticks.
            self.previous = self.next;
            if alive {
                self.maneuver();
            }
        }
        hull.pos.0 = self.position(phase);
        let center = hull.pos.0 - HIT_OFFSET;
        let extent = self.middle * 2.;
        let nearest = players
            .iter()
            .min_by_key(|actor| {
                (
                    !actor.vitals.active(),
                    actor.player.feet.distance_squared(center).to_bits(),
                    *actor.id,
                )
            })
            .unwrap();
        hull.brain.quarry = *nearest.id;
        hull.brain.tracking = alive && nearest.vitals.active();
        let target = (*nearest.id, player_target(room, &nearest.player));
        if pulse {
            hull.brain.emission = hull.brain.emission.wrapping_add(1);
            let hp = hull.health.0 / obj.full_health();
            let force = if obj.triggered {
                for actor in players.iter_mut().filter(|p| p.vitals.active()) {
                    actor.player.facing = if actor.player.velocity.x > 0. { 1 } else { -1 };
                }
                5.
            } else if alive {
                self.pull -= 1;
                let strong = self.pull < 120;
                #[cfg(feature = "client")]
                if strong && self.pull.is_multiple_of(3) {
                    for player in players.iter().filter(|p| p.vitals.active()) {
                        commands.write_message(view::StatusParticle {
                            source: hull.entity,
                            position: player.player.feet + Vec2::Y * (40. / TILE),
                            name: "vsos",
                        });
                    }
                }
                if self.pull == 0 {
                    self.pull = 450;
                }
                if strong {
                    3.
                } else if hp < 0.2 {
                    1.
                } else if hp < 0.5 {
                    0.5
                } else {
                    0.
                }
            } else {
                0.
            };
            for actor in players.iter_mut().filter(|p| p.vitals.active()) {
                let player = &mut *actor.player;
                player.velocity += (center - player.feet).normalize_or_zero() * (force * SPEED);
            }
            if alive && (1. - hp) * f32::from(self.total) > f32::from(self.spent) {
                let pos = center.clamp(Vec2::splat(CLEARANCE), extent - Vec2::splat(CLEARANCE));
                commands.write_message(nest::Hatch::Interceptor(hull.prop.0, pos, self.spent));
                self.spent += 1;
            }
        }
        Formation {
            center,
            extent,
            target,
            armed: hull.brain.tracking && self.intro == 0,
            reload_divisor: self.reload_divisor,
        }
    }
}

#[derive(Component, Clone)]
pub(crate) struct Gun {
    socket: &'static Socket,
    wait: u8,
    pub(super) barrel: Barrel,
}

impl Gun {
    pub(super) fn new(obj: &Object) -> Self {
        Self {
            socket: socket(obj).expect("airship turret requires a validated socket"),
            wait: (fastrand::f32() * 100.).round() as u8,
            barrel: Barrel::new(),
        }
    }

    fn trigger(&mut self, foot: Vec2, extent: Vec2) -> bool {
        if foot.min_element() <= CLEARANCE || (extent - foot).min_element() <= CLEARANCE {
            return false;
        }
        if self.wait == 0 {
            return true;
        }
        self.wait -= 1;
        false
    }
}

impl Formation {
    pub(super) fn place_and_fire(
        &self,
        unit: &mut CreatureItem,
        species: &Species,
        commands: &mut Commands,
        room: RoomKey,
        pulse: bool,
    ) {
        let Some(gun) = &mut unit.deck_gun else {
            return;
        };
        let socket = gun.socket;
        let origin = self.center + socket.local + Vec2::Y * (45. / TILE);
        let brain = &mut unit.brain;
        brain.previous = unit.pos.0;
        unit.pos.0 = origin;
        brain.frame = socket.pose();
        brain.projectile = Some(socket.weapon);
        if !unit.health.alive() || !pulse || !self.armed {
            return;
        }
        let foot = origin - Vec2::Y * (45. / TILE);
        // UnitThunderTurret only samples a fresh target after the initial
        // delay, inside the firing area. Its weapon runs on every frame.
        let trigger = gun.trigger(foot, self.extent);
        if trigger {
            brain.quarry = self.target.0;
            brain.target = self.target.1;
            brain.tracking = true;
        }
        let shot = &species.projectiles[socket.weapon];
        let delta = if brain.tracking {
            brain.target - origin
        } else {
            Vec2::ZERO
        };
        let release = gun.barrel.cycle(
            shot,
            &mut brain.combat.recovery,
            trigger,
            delta,
            false,
            self.reload_divisor,
        );
        brain.facing = gun.barrel.aim.x.signum();
        if !release {
            return;
        }
        flight::cast(
            commands,
            room,
            origin,
            gun.barrel.aim,
            (socket.weapon, species),
            (brain.shooter(), &mut brain.demask),
            true,
        );
    }
}

impl Brain {
    /// UnitThunderHead.dopTest lets stray shots pass through the broad
    /// silhouette toward the gun decks. Explicitly targeted hits bypass it.
    pub(crate) fn hull_hit(&mut self, incoming: Incoming) -> bool {
        if matches!(incoming, Incoming::Locked) {
            return true;
        }
        self.decision = self.decision.saturating_sub(1);
        if self.decision > 0 {
            return false;
        }
        self.decision = fastrand::u8(10..40);
        true
    }
}

pub(super) fn reactor(unit: &mut CreatureItem, _commands: &mut Commands, pulse: bool) {
    unit.brain.previous = unit.pos.0;
    unit.brain.facing = 1.;
    unit.brain.frame = usize::from(!unit.health.alive());
    if !pulse {
        return;
    }
    // Preserve both the 75-frame column loop and the 10-frame spark cycle.
    unit.brain.emission = (unit.brain.emission + 1) % 150;
    #[cfg(feature = "client")]
    if unit.health.alive() || unit.brain.emission % 10 == 7 {
        let point = vec2(fastrand::f32() - 0.5, fastrand::f32() - 0.5);
        _commands.write_message(view::StatusParticle {
            source: unit.entity,
            position: unit.pos.0 + point * vec2(160., 800.) / TILE,
            name: if unit.health.alive() { "lift" } else { "explw" },
        });
    }
}

#[test]
#[ignore = "requires compiled creature data"]
fn deck_guns_track_at_weapon_speed_and_reload_beyond_the_edge() {
    let data = &crate::content::CREATURES;
    let guns = &data.entries["ttur"].projectiles;
    let mut gun = Gun {
        socket: &SOCKETS[0],
        wait: 1,
        barrel: Barrel::new(),
    };
    let center = Vec2::splat(2. * CLEARANCE);
    let extent = 2. * center;
    assert!(!gun.trigger(center * 0.5, extent));
    assert!(!gun.trigger(center, extent));
    assert!(gun.trigger(center, extent));
    let mut recovery = 0;
    let volley: Vec<_> = (0..10)
        .filter(|_| {
            gun.barrel
                .cycle(&guns[0], &mut recovery, true, Vec2::Y, false, 1.)
        })
        .collect();
    assert_eq!(volley, [0, 3, 6, 9]);
    assert!((gun.barrel.aim.to_angle().to_degrees() - 50.).abs() < 0.001);

    let mut laser = Barrel::new();
    let mut recovery = 0;
    let volley: Vec<_> = (0..=49)
        .filter(|&frame| {
            let in_bounds = !(2..49).contains(&frame);
            laser.cycle(&guns[2], &mut recovery, in_bounds, Vec2::Y, false, 2.)
        })
        .collect();
    assert_eq!(volley, [0, 49]);
    assert!((laser.aim.to_angle().to_degrees() - 65.).abs() < 0.001);
}
