//! UnitBloat and UnitBat. Acceleration, steering and target scans run on
//! the reference clock, and every fixed step checks the swept tile edges.
use super::*;
mod projectile;
pub(crate) use projectile::CrossingProjectile;
pub(super) use projectile::droplets;
mod swarm;

/// Obj.norma limits a displacement to a single control pulse's thrust.
/// Both the result and the cap use the motor's tiles per second.
pub(super) fn steer(delta: Vec2, cap: f32) -> Vec2 {
    (delta * REFERENCE_HZ).clamp_length_max(cap)
}

pub(super) fn ceiling(room: &Room, feet: Vec2) -> bool {
    room.solid_support(feet + Vec2::Y * (50. / TILE))
}

#[test]
fn bloodwing_needs_actual_ceiling_material() {
    let mut room = crate::creature::tests::arena();
    assert!(!ceiling(&room, vec2(3.5, 4.)));
    room.tiles[4 * 8 + 3].solid = true;
    assert!(ceiling(&room, vec2(3.5, 3.)));
    room.tiles[4 * 8 + 3].solid = false;
    assert!(!ceiling(&room, vec2(3.5, 3.)));
}

#[derive(Clone, Copy)]
pub(super) struct Residue {
    left: f32,
    impact: bool,
}

impl Residue {
    const AFTERGLOW: Self = Self {
        left: 4.,
        impact: false,
    };

    #[cfg(feature = "client")]
    pub(super) fn follows_muzzle(self) -> bool {
        !self.impact && self.left <= Self::AFTERGLOW.left - 1.
    }
}

#[derive(Component, Clone)]
#[cfg_attr(feature = "client", require(crate::play::Transient))]
pub(crate) struct Droplet {
    pub(super) source: Option<Offender>,
    pub(super) damage: f32,
    pub(super) splash: f32,
    pub(super) precision: f32,
    pub(super) critical: Critical,
    pub(super) group: Group,
    pub(super) variant: usize,
    pub(super) age: f32,
    // The launch point determines hit chance. The visible segment can be
    // shorter after the projectile has travelled outside the current visit.
    pub(super) start: Vec2,
    pub(super) visible_from: Vec2,
    pub(super) stream: Option<crate::pulse::Stream>,
    pub(super) travel: ballistics::Travel,
    // End of an integrated sweep and whether the airburst fuse fired.
    pub(super) tail: Option<(Vec2, bool)>,
    pub(super) linger: Option<Residue>,
    pub(super) kind: String,
    pub(super) previous: Vec2,
    pub(super) position: Vec2,
    pub(super) velocity: Vec2,
    pub(super) room: crate::room::RoomKey,
}

impl Droplet {
    pub(super) fn spec<'a>(&self, data: &'a CreatureData) -> &'a Secretion {
        if self.kind == "turret" {
            &data.turret_shots[&self.variant]
        } else {
            &data.entries[&self.kind].projectiles[self.variant]
        }
    }
}

impl Secretion {
    fn impact_frames(&self) -> f32 {
        self.frames.saturating_sub(1).min(4) as f32
    }

    #[cfg(feature = "client")]
    pub(super) fn playback(
        &self,
        age: f32,
        speed: f32,
        distance: f32,
        linger: Option<Residue>,
    ) -> (u32, f32, f32) {
        // Bullet starts stopped. Only a hit against a hard surface runs
        // gotoAndPlay(2). The tail of visualBullet includes an empty frame.
        if let Some(Residue { left, impact: true }) = linger {
            let frame = 1 + (self.impact_frames() - left) as u32;
            return (frame.min(self.frames - 1), 1., 1.);
        }
        let frame = if self.animated {
            age as u32 % self.frames
        } else {
            0
        };
        let (scale, alpha) = match self.stretch {
            ProjectileStretch::Beam => (
                distance / 100.,
                linger.map_or(1., |r| r.left / Residue::AFTERGLOW.left),
            ),
            ProjectileStretch::Speed if speed > 100. => {
                // A tracer cannot extend behind its muzzle or across a room seam.
                let span = distance.min(speed);
                (span / 100., 1.)
            }
            _ => (1., 1.),
        };
        (frame, scale, alpha)
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled projectile profiles"]
fn turret_flight_and_impact_use_separate_frames_and_lengths() {
    let data = &crate::content::CREATURES;
    for profile in [1, 6] {
        let bullet = &data.turret_shots[&profile];
        assert_eq!(bullet.playback(0., 200., 25., None), (0, 0.25, 1.));
        for age in 0..8 {
            assert_eq!(bullet.playback(age as f32, 200., 300., None), (0, 2., 1.));
        }
        for frame in [1, 2] {
            let hit = Residue {
                left: (4 - frame) as f32,
                impact: true,
            };
            assert_eq!(bullet.playback(8., 200., 300., Some(hit)), (frame, 1., 1.));
        }
    }
    let fade = Residue {
        left: 2.,
        impact: false,
    };
    for profile in [2, 5, 7] {
        let pulse = &data.turret_shots[&profile];
        assert_eq!(pulse.playback(0., 2000., 450., None), (0, 4.5, 1.));
        assert_eq!(pulse.playback(2., 2000., 450., Some(fade)), (0, 4.5, 0.5));
    }
    let heat = &data.turret_shots[&4];
    assert_eq!(heat.playback(3., 2000., 450., Some(fade)), (0, 4.5, 0.5));
    let spark = data
        .entries
        .values()
        .flat_map(|s| &s.projectiles)
        .find(|p| p.model == "robospark")
        .unwrap();
    assert_eq!(spark.playback(5., 30., 150., None), (1, 1., 1.));
}

impl Rig {
    pub(super) fn mount_origin(self, feet: Vec2, height: f32) -> Vec2 {
        feet + Vec2::Y
            * match self {
                Self::Spritebot => 1. / TILE,
                Self::Eqd | Self::Protect | Self::Robot => 40. / TILE,
                Self::Sentinel => 90. / TILE,
                Self::Bossultra => 110. / TILE,
                Self::Dront => height * 0.5 - 40. / TILE,
                _ => height * 0.5,
            }
    }
}

// Weapon.shoot reads the owner's current modifiers when the round leaves
// the weapon. An effect ending in flight must not alter that round.
#[derive(Clone, Copy)]
pub(super) struct Shooter {
    source: Option<Offender>,
    aim: Vec2,
    rival: Option<Entity>,
    local_target: Option<Offender>,
    allegiance: Option<Group>,
    level: level::Level,
    precision: f32,
}

impl Brain {
    pub(super) fn shooter(&self) -> Shooter {
        Shooter {
            source: self.shooter_id,
            aim: self.target,
            rival: self.rival,
            local_target: self
                .inactive
                .local_target
                .or_else(|| self.tracked_player().map(Offender::Player)),
            allegiance: self.allegiance,
            level: self.level,
            precision: self.ailments.modifiers.precision,
        }
    }

    pub(super) fn secrete(
        &mut self,
        species: &Species,
        body: &Body,
        room: crate::room::RoomKey,
        commands: &mut Commands,
        level: u32,
    ) {
        let rig = species.stats.rig;
        if species.punch().is_some() {
            if self.emission == STRIKE_RELEASE {
                // Unit.setPunchWeaponPos samples the current pose at release.
                let origin = body.feet + body.size * vec2(self.facing / 3., 0.75);
                cast(
                    commands,
                    room,
                    origin,
                    Vec2::X * self.facing,
                    (0, species),
                    (self.shooter(), &mut self.demask),
                    true,
                );
            }
            return;
        }
        let position = rig.mount_origin(body.feet, body.size.y);
        if species.stats.slime {
            // UnitSlime.pluh runs independently of sight, recoil and stun.
            // Cryoslime carries the ordinary acid weapon; only its body freezes.
            if self.anchor.is_none() {
                return;
            }
            self.emission = self.emission.saturating_sub(1);
            if self.emission != 0 {
                return;
            }
            self.emission = fastrand::u8(40..115);
            return cast(
                commands,
                room,
                position,
                Vec2::NEG_Y,
                (0, species),
                (self.shooter(), &mut self.demask),
                true,
            );
        }
        // Weapon.actions keeps the cooldown running even when control
        // cannot pull the trigger. Guards also have a secondary barrel.
        self.combat.recovery = self.combat.recovery.saturating_sub(1);
        if rig == Rig::Ant {
            if self.mode != Mode::Spray || self.stun > 0 || body.wet || body.lifted {
                return;
            }
            let spec = &species.projectiles[0];
            // The sound belongs to the held trigger, not to each flame.
            commands.write_message(SpatialCue(Cue(spec.sound.clone(), 1.), position));
            if self.combat.recovery == 0 {
                let dir = self.weapon_target(&species.stats, position) - position;
                Volley::primary(species, self.shooter()).launch(
                    &mut self.demask,
                    commands,
                    room,
                    position,
                    dir,
                    false,
                );
                self.combat.recovery = spec.delay;
            }
            return;
        }
        // UnitAIRobot's timed bursts and the Gutsy/Sentinel overrides
        // ignore shok. A short circuit still cancels the attack order.
        if !rig.robot_guard() && (self.stun != 0 || self.shock != 0 || body.lifted) {
            return;
        }
        let machine = rig.machine();
        let variant = *self.projectile.get_or_insert_with(|| {
            species
                .projectiles
                .iter()
                .position(|p| p.secondary == 0 && p.level <= level && fastrand::f32() < p.chance)
                .unwrap_or(0)
        });
        if rig.robot_guard() {
            return self.guard_emit(species, body, room, commands, variant);
        }
        let spec = &species.projectiles[variant];
        // UnitBloat shoots while circling (state 1), never during a dive.
        let chance = if !machine && self.level.hero == 1 {
            0.3
        } else {
            0.1
        };
        if !machine && (self.flight.is_none() || self.mode != Mode::Patrol)
            || !self.tracking
            || self.combat.recovery > 0
            || spec.delay > 7 && fastrand::f32() >= chance
        {
            return;
        }
        self.combat.recovery = spec.delay;
        let dir = (self.target - position).normalize_or_zero();
        let audible = spec.secondary == 0 || self.emission.is_multiple_of(30);
        cast(
            commands,
            room,
            position,
            dir,
            (variant, species),
            (self.shooter(), &mut self.demask),
            audible,
        );
    }
}

#[derive(Component)]
pub(crate) struct Sticky(crate::play::toss::Path);

#[test]
fn sticky_crosses_on_the_first_physics_step_and_adheres_in_the_next_room() {
    let room = crate::creature::tests::arena();
    let mut east = room.clone();
    east.tiles[2 * 8 + 1].solid = true;
    let mut journey = crate::play::Journey::default();
    let mut key = journey.scene.at;
    journey.land.region.rooms.insert([1, 0, 0], east);
    let start = vec2(7.95, 2.5);
    let mut path = crate::play::toss::Path::sticky(start, start + Vec2::X * 8., 32., 1., 6, 0.);
    let dt = 1. / crate::SIMULATION_HZ as f32;
    let fuse = (3. / (dt * REFERENCE_HZ)).ceil() as u32;
    let mut stuck = None;
    for step in 1..=fuse {
        let (at, impact, expired) = path.unassisted(&mut journey, &room, &mut key, dt).unwrap();
        assert_eq!(key, [1, 0, 0]);
        assert_eq!(expired, step == fuse);
        if impact > 0. {
            stuck = Some(at);
        }
        if expired {
            assert_eq!(stuck, Some(at));
        }
    }
}

/// WThrow.throwTip 2. Use the same arc, fuse, water and adhesion as a
/// player throw. Enemy shots keep the normal hostile explosion resolver.
pub(super) fn throw_sticky(
    commands: &mut Commands,
    room: crate::room::RoomKey,
    [origin, target]: [Vec2; 2],
    (variant, spec): (usize, &Secretion),
    (skill, level): (f32, f32),
    aim_error: f32,
    power: f32,
) {
    let deviation = spec.spread / (skill + 0.01) + aim_error;
    let error = (fastrand::f32() - 0.5) * deviation.to_radians();
    let path =
        crate::play::toss::Path::sticky(origin, target, spec.speed, skill, spec.lifetime, error);
    commands.spawn((
        Droplet {
            source: None,
            damage: 0.,
            splash: spec.splash * power * (1. + (skill - 1.) * 0.5),
            precision: 0.,
            critical: Critical::thrown(spec.crit, level),
            group: Group::of_id(&spec.id).expect("validated creature group"),
            variant,
            age: 0.,
            start: origin,
            visible_from: origin,
            stream: None,
            travel: default(),
            tail: None,
            linger: None,
            kind: spec.id.clone(),
            previous: origin,
            position: origin,
            velocity: Vec2::ZERO,
            room,
        },
        Sticky(path),
    ));
}

pub(super) fn cast(
    commands: &mut Commands,
    room: crate::room::RoomKey,
    position: Vec2,
    dir: Vec2,
    (variant, species): (usize, &Species),
    (shooter, demask): (Shooter, &mut Demask),
    audible: bool,
) {
    let volley = Volley::mounted(species, shooter, variant);
    // A held trigger can mute the individual shot. Its case still ejects
    // once per visible volley. Cached shooters launch directly without art.
    if volley.spec.shell {
        commands.write_message(crate::pulse::PulseFx::shell(position, dir.x));
    }
    volley.launch(demask, commands, room, position, dir, audible);
}

pub(super) struct Volley<'a> {
    source: Option<Offender>,
    aim: Vec2,
    rival: Option<Entity>,
    local_target: Option<Offender>,
    group: Group,
    spec: &'a Secretion,
    variant: usize,
    deviation: f32,
    precision: f32,
    critical: Critical,
    shine: f32,
    from_wall: bool,
    guidance: bool,
    damage: f32,
    splash: f32,
}

impl<'a> Volley<'a> {
    pub(super) fn primary(species: &'a Species, shooter: Shooter) -> Self {
        Self::mounted(species, shooter, 0)
    }

    pub(super) fn mounted(species: &'a Species, shooter: Shooter, variant: usize) -> Self {
        let stats = &species.stats;
        let level = shooter.level;
        let skill = if stats.rig == Rig::Bossencl {
            stats.skill * level.skill()
        } else {
            stats.skill
        };
        let mut volley = Self::weapon(species, variant, skill, shooter, 0., Demask::DEFAULT_SHINE);
        let (direct, splash) = level.projectile_power(stats.rig, volley.spec);
        volley.damage *= direct;
        volley.splash *= splash;
        volley
    }

    /// Weapon.shoot uses the owner's effective skill for every barrel.
    /// Only the player runs checkAvail, so NPC skillConf stays at one.
    pub(super) fn weapon(
        species: &'a Species,
        variant: usize,
        skill: f32,
        shooter: Shooter,
        aim_error: f32,
        shine: f32,
    ) -> Self {
        let spec = &species.projectiles[variant];
        // UnitDron clears its owner bonus. Both Thunderhead controllers
        // override setLevel without calling Unit.setLevel.
        let owner = match species.stats.rig {
            Rig::Dron | Rig::Dront | Rig::Thunderhead | Rig::Ttur => 0.,
            _ => shooter.level.value,
        };
        let precision = 1. + (skill - 1.) * 0.5;
        // WThrow.shoot uses half the skill bonus and skips Weapon's flash.
        let (damage, critical, shine) = if spec.model == "roboplagr" {
            (precision, Critical::thrown(spec.crit, owner), 0.)
        } else {
            (
                skill,
                Critical::weapon(spec.crit, spec.crit_damage, owner),
                shine,
            )
        };
        Self {
            source: shooter.source,
            aim: shooter.aim,
            rival: shooter.rival,
            local_target: shooter.local_target,
            group: species.stats.current_group(shooter.allegiance),
            spec,
            variant,
            guidance: spec.guidance > 0.,
            from_wall: species.stats.rig == Rig::Alicorn && spec.secondary == 0,
            deviation: spec.spread / (skill + 0.01) + aim_error,
            precision: spec.precision * precision * shooter.precision,
            critical,
            shine,
            damage: spec.damage * damage,
            splash: spec.splash * damage,
        }
    }

    // A cached shooter only knows a local point. A missing entity lock
    // must not be interpreted as guidance toward the player on re-entry.
    pub(super) fn fixed_aim(mut self) -> Self {
        self.guidance = false;
        self
    }
    pub(super) fn launch(
        self,
        demask: &mut Demask,
        commands: &mut Commands,
        room: crate::room::RoomKey,
        position: Vec2,
        dir: Vec2,
        audible: bool,
    ) {
        let spec = self.spec;
        demask.expose(self.shine);
        let spread = (fastrand::f32() - 0.5) * self.deviation.to_radians();
        if !spec.sound.is_empty() && audible {
            commands.write_message(SpatialCue(Cue(spec.sound.clone(), 1.), position));
        }
        // Weapon.attack gives a group one initial deviation. The individual
        // paths then spread symmetrically about that shared angle.
        for index in 0..spec.count {
            let offset = (f32::from(index) - f32::from(spec.count - 1) * 0.5)
                * spec.spread.to_radians()
                * 0.5;
            let speed = crate::pulse::launch_speed(spec.speed, spec.gravity, spec.wave);
            let velocity = Vec2::from_angle(dir.to_angle() + spread + offset) * speed * SPEED;
            let mut round = commands.spawn(Droplet {
                source: self.source,
                damage: self.damage,
                splash: self.splash,
                precision: self.precision,
                critical: self.critical,
                group: self.group,
                variant: self.variant,
                age: 0.,
                start: position,
                visible_from: position,
                stream: crate::pulse::Stream::from_kind(spec.stream),
                travel: ballistics::Travel::launched(self.from_wall, self.local_target)
                    .with_live_target(self.rival),
                tail: None,
                linger: None,
                kind: spec.id.clone(),
                previous: position,
                position,
                velocity,
                room,
            });
            if self.guidance {
                round.insert(projectile::Homing::new(
                    velocity,
                    spec.acceleration,
                    self.rival.map(|id| (id, self.aim)),
                ));
            }
            if spec.airburst && spec.radius > 0. {
                round.insert(projectile::Airburst::new(self.aim - position, velocity));
            }
        }
    }
}

#[test]
#[ignore = "requires compiled creature data"]
fn fire_ant_renews_the_sound_between_flames_and_stops_in_water() {
    let data = &crate::content::CREATURES;
    let ant = &data.entries["ant3"];
    let mut brain = Brain {
        facing: 1.,
        mode: Mode::Spray,
        target: vec2(1., 2.5),
        ..default()
    };
    brain.ailments.modifiers.precision = 0.4;
    let room = super::tests::arena();
    let mut body = Body::dry(&room, vec2(4., 2.), Vec2::ONE);
    let mut world = World::new();
    world.init_resource::<Messages<SpatialCue>>();
    for i in 0..7 {
        body.wet = i >= 5;
        brain.secrete(ant, &body, [0; 3], &mut world.commands(), 1);
    }
    world.flush();
    let sounds = world.resource_mut::<Messages<SpatialCue>>().drain().count();
    assert_eq!(sounds, 5);
    let mut drops = world.query::<&Droplet>();
    assert_eq!(drops.iter(&world).count(), 3);
    for drop in drops.iter(&world) {
        assert_eq!(
            drop.precision,
            ant.projectiles[0].precision * (1. + (ant.stats.skill - 1.) * 0.5) * 0.4
        );
        assert!(drop.velocity.x > 0.);
        assert_eq!(drop.position, vec2(4., 2.5));
        let stream = drop.stream.as_ref().unwrap();
        assert!(!stream.expired(14.) && stream.expired(20.));
    }
    brain.target = body.feet + Vec2::Y * body.size.y;
    brain.tracking = true;
    brain.wall = Some(WallSide::from_motion(brain.facing));
    assert!(!brain.ant_step(ant, &body, false, true));
    assert!(brain.mode == Mode::Patrol && brain.tracking);
    assert!(brain.velocity.y > 0. && brain.facing < 0.);
}

#[test]
#[ignore = "requires the compiled creature weapons"]
fn weapon_skill_scales_direct_and_blast_damage_once() {
    let data = &crate::content::CREATURES;
    let mut level = level::Level::default();
    level.value = 10.;
    level.boss_campaign = 1;
    let close = |x: f32, expected: f32| assert!((x - expected).abs() < 0.001, "{x} != {expected}");
    // A tip 3 launcher gains skill (2 * 1.35), but only its direct
    // hit gains the campaign bonus. The rocket retains its own pier.
    let shooter = Brain { level, ..default() }.shooter();
    let launcher = Volley::primary(&data.entries["bossencl3"], shooter);
    close(launcher.damage, 162.);
    close(launcher.splash, 405.);
    close(launcher.precision, 16.65);
    assert_eq!(launcher.spec.penetration, 20.);
    // A weapon with zero base chance still receives the shooter's
    // bonus, except where the controller clears it before firing.
    close(launcher.critical.chance, 0.1);
    close(
        Volley::primary(&data.entries["dron1"], shooter)
            .critical
            .chance,
        0.,
    );
    let turret = &data.turret_shots[&7];
    close(
        Critical::weapon(turret.crit, turret.crit_damage, level.value).chance,
        0.3,
    );

    let ultra = &data.entries["bossultra"];
    for (id, direct, splash) in [
        ("robogatp", 48.96, 0.),
        ("robogatp2", 34.56, 0.),
        ("roboplagr", 0., 371.28),
    ] {
        let slot = ultra
            .projectiles
            .iter()
            .position(|p| p.model == id)
            .unwrap();
        let volley = Volley::mounted(ultra, shooter, slot);
        close(volley.damage, direct);
        close(volley.splash, splash);
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled Canterlot creatures"]
fn canterlot_variants_keep_their_distinct_flight_and_cloud_behaviors() {
    let data = &crate::content::CREATURES;
    let mut world = World::new();
    let necro = &data.entries["zombie7"];
    cast(
        &mut world.commands(),
        [0; 3],
        Vec2::ZERO,
        Vec2::X,
        (0, necro),
        (Brain::default().shooter(), &mut Demask::default()),
        false,
    );
    world.flush();
    let mut angles: Vec<_> = world
        .query::<&Droplet>()
        .iter(&world)
        .map(|d| d.velocity.to_angle().to_degrees())
        .collect();
    angles.sort_by(f32::total_cmp);
    assert_eq!(angles.len(), 5);
    assert!(
        angles
            .windows(2)
            .all(|pair| (pair[1] - pair[0] - 3.).abs() < 0.001)
    );
    let mut room = super::tests::arena();
    room.tiles[2 * room.columns as usize + 3].water = true;
    let mut body = Body::dry(&room, vec2(3., 2.), Vec2::splat(0.5));
    let mut brain = Brain {
        flight: Some(Flight::new(1., false)),
        tracking: true,
        decision: 8,
        ..default()
    };
    brain.flight.as_mut().unwrap().phase = Phase::Clinging;
    let player = Player::new(vec2(3.5, 2.));
    let step = |brain: &mut Brain, body: &Body| {
        brain.decide(
            &data.entries["bloat6"],
            body,
            &mut Perception {
                population: &mut default(),
                player: &player,
                bonuses: &Bonuses::default(),
                senses: &mut Senses::default(),
                journey: &mut crate::play::Journey::default(),
            },
        );
    };
    step(&mut brain, &body);
    assert_eq!(brain.velocity.x, 0.5 * REFERENCE_HZ);
    body.lifted = true;
    step(&mut brain, &body);
    assert!(brain.flight.as_ref().unwrap().phase == Phase::Free);
    // Crossing the player between sight and the next order must not
    // reverse the attack. The scan, not the contact point, sets its aim.
    body.lifted = false;
    brain.decision = 0;
    brain.target = player.feet;
    brain.mobility = Mobility::Standard {
        sighting: Some(Vec2::X),
    };
    body.feet.x = player.feet.x + 0.5;
    step(&mut brain, &body);
    assert_eq!(brain.facing, 1.);
}

// A fast pulse can cross the entire contact face between fixed updates.
// Clip against both slabs and keep the earliest entry before any actor hit.
pub(crate) fn entry_fraction(from: Vec2, delta: Vec2, half: Vec2) -> Option<f32> {
    let (mut enter, mut exit) = (0_f32, 1_f32);
    for axis in 0..2 {
        if delta[axis] == 0. {
            if from[axis].abs() > half[axis] {
                return None;
            }
            continue;
        }
        let a = (-half[axis] - from[axis]) / delta[axis];
        let b = (half[axis] - from[axis]) / delta[axis];
        enter = enter.max(a.min(b));
        exit = exit.min(a.max(b));
    }
    (enter <= exit).then_some(enter)
}

/// Unit.forces checks total speed but applies the brake to each axis.
pub(super) fn air_drag(velocity: &mut Vec2, limit: f32, brake: f32) {
    if velocity.length_squared() > (limit * SPEED).powi(2) {
        *velocity *= 0.7;
    }
    for axis in 0..2 {
        if velocity[axis].abs() < brake * SPEED {
            velocity[axis] = 0.;
        }
    }
}

#[derive(Clone)]
pub(super) struct Flight {
    pub(super) direction: Vec2,
    pub(super) rebound: f32,
    limit: f32,
    pub(super) phase: Phase,
    pub(super) wounded: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Free,
    Clinging,
    SeekCeiling,
    Hanging,
    Search,
    Approach,
    Chase,
    Windup,
    Dive,
}

impl Flight {
    pub(super) fn spawn(facing: f32, stats: &Stats, room: &Room, feet: Vec2) -> Self {
        let mut flight = Self::new(facing, stats.roost);
        if stats.rig == Rig::Spritebot {
            flight.rebound = 0.8;
        }
        if stats.roost && ceiling(room, feet) {
            flight.phase = Phase::Hanging;
            flight.direction = Vec2::ZERO;
        }
        flight
    }

    pub(super) fn new(facing: f32, roost: bool) -> Self {
        Self {
            direction: vec2(
                facing * 0.7,
                if roost || fastrand::bool() { 0.7 } else { -0.7 },
            ),
            rebound: if roost { 0.5 } else { 0. },
            limit: 1.,
            phase: if roost {
                Phase::SeekCeiling
            } else {
                Phase::Free
            },
            wounded: false,
        }
    }

    // UnitBloat and UnitBat consume turnX/Y after choosing a course.
    // A scan on the impact frame must not drive them back into the wall.
    pub(super) fn deflect(
        &mut self,
        facing: &mut f32,
        wall: Option<WallSide>,
        vertical: Option<VerticalSide>,
    ) {
        if let Some(side) = wall {
            *facing = side.away();
            self.direction.x = self.direction.x.abs() * *facing;
        }
        if let Some(side) = vertical {
            let up = self.direction.y.abs();
            self.direction.y = match side {
                VerticalSide::Floor => up,
                VerticalSide::Ceiling => -up,
            };
        }
    }

    // UnitBat.control uses its own range and isrnd() coin toss, independent
    // of the attr/attch settings used by UnitBloat.
    fn plan(&mut self, timer: &mut u8, memory: u8, delta: Vec2, wet: bool) {
        use Phase::*;
        if wet {
            self.phase = SeekCeiling;
            self.direction.y = self.direction.y.abs();
            if self.direction.y == 0. {
                self.direction.y = 0.7;
            }
            *timer = if *timer == 0 { 10 } else { *timer - 1 };
        } else if *timer > 0 {
            *timer -= 1;
        } else {
            self.phase = match self.phase {
                Windup => Dive,
                Dive => Chase,
                Hanging | SeekCeiling if memory == 0 => self.phase,
                _ if memory == 0 => {
                    self.direction = vec2(if fastrand::bool() { 0.7 } else { -0.7 }, 0.7);
                    SeekCeiling
                }
                _ if memory < MEMORY => Search,
                _ if delta.length_squared() < (380. / TILE).powi(2) => {
                    if fastrand::bool() {
                        Windup
                    } else {
                        Chase
                    }
                }
                _ if self.wounded => Chase,
                _ => Approach,
            };
            *timer = match self.phase {
                Windup | Dive => 20,
                SeekCeiling | Hanging => 10,
                _ => fastrand::u8(100..200),
            };
        }
    }

    pub(super) fn hearing(&self) -> f32 {
        if self.phase == Phase::Hanging {
            0.6
        } else {
            1.
        }
    }

    // A report wakes a resting bat once. Unlike direct sight, this only
    // sets a search point. Relayed calls cannot restart an ongoing hunt.
    pub(super) fn wake(&mut self) -> bool {
        if !matches!(self.phase, Phase::Hanging | Phase::SeekCeiling) {
            return false;
        }
        self.phase = Phase::Search;
        true
    }

    fn scan(&mut self, memory: &mut u8, alert: bool, delta: Vec2) {
        use Phase::*;
        if alert {
            *memory = MEMORY + 10;
            if self.phase != Windup {
                self.phase = if self.wounded { Chase } else { Approach };
            }
        } else {
            *memory = memory.saturating_sub(1);
        }
        // UnitBat.control steers to the last known point between sightings.
        // The 20-frame dive does not perform another scan.
        if matches!(self.phase, Search | Approach | Chase | Windup)
            && let Some(direction) = delta.try_normalize()
        {
            self.direction = direction;
        }
    }
}

#[test]
fn bloodwing_relays_once_then_searches_until_it_loses_the_trail() {
    use Phase::*;
    let mut flight = Flight::new(1., true);
    flight.phase = Hanging;
    assert_eq!(flight.hearing(), 0.6);
    assert!(flight.wake());
    assert!(!flight.wake());
    assert!(flight.phase == Search);
    assert_eq!(flight.hearing(), 1.);

    let mut memory = MEMORY - 1;
    flight.scan(&mut memory, false, Vec2::NEG_X);
    assert_eq!(flight.direction, Vec2::NEG_X);
    flight.scan(&mut memory, true, Vec2::X);
    assert!(flight.phase == Approach);
    assert!(!flight.wake());
    for _ in 0..11 {
        flight.scan(&mut memory, false, Vec2::Y);
    }
    let mut timer = 0;
    flight.plan(&mut timer, memory, Vec2::Y, false);
    assert_eq!(memory, MEMORY - 1);
    assert!(flight.phase == Search);
    let remaining = memory;
    for _ in 0..remaining {
        flight.scan(&mut memory, false, Vec2::Y);
    }
    timer = 0;
    flight.plan(&mut timer, memory, Vec2::Y, false);
    assert!(flight.phase == SeekCeiling);
    assert!(flight.direction.y > 0.);
}

#[test]
fn bloodwing_locks_its_heading_until_the_dive_ends_or_it_hits_water() {
    use Phase::*;
    let mut flight = Flight::new(1., true);
    flight.phase = Windup;
    let mut timer = 20;
    for _ in 0..20 {
        flight.plan(&mut timer, MEMORY, Vec2::X, false);
        assert!(flight.phase == Windup);
    }
    flight.plan(&mut timer, MEMORY, Vec2::X, false);
    let heading = flight.direction;
    for _ in 0..20 {
        flight.plan(&mut timer, MEMORY, -Vec2::X, false);
        assert!(flight.phase == Dive);
        assert_eq!(flight.direction, heading);
    }
    flight.plan(&mut timer, MEMORY, -Vec2::X, false);
    assert!(flight.phase == Chase);
    flight.phase = Dive;
    flight.plan(&mut timer, MEMORY, Vec2::X, true);
    assert!(flight.phase == SeekCeiling);
}

impl Brain {
    pub(super) fn diving(&self) -> bool {
        self.flight.as_ref().is_some_and(|f| f.phase == Phase::Dive)
            || matches!(&self.mobility, Mobility::Swim(swim) if swim.lunging())
    }

    pub(super) fn fly(
        &mut self,
        flight: &mut Flight,
        stats: &Stats,
        body: &Body,
        view: &mut Perception,
    ) -> bool {
        if stats.rig == Rig::Necros {
            return self.swarm(flight, stats, body, view);
        }
        let sighting = *self.mobility.sighting();
        let player = view.player;
        // Unit.forces applies drag before control. The speed threshold is
        // radial, with room for a brief overshoot during a dive.
        if body.lifted {
            // Guidance has already applied the lift and immersion drag.
            self.shock = 15;
        }
        if body.wet && !body.lifted {
            self.velocity.y -= SPEED;
            self.velocity *= 0.8;
        } else if !body.lifted && self.thrown == 0 {
            air_drag(&mut self.velocity, flight.limit * self.walk, stats.brake);
        }
        if self.stun > 0 {
            self.stun -= 1;
            return false;
        }
        use Phase::*;
        let center = body.feet + Vec2::Y * (body.size.y * 0.5);
        // UnitBat measures range from its centre. UnitBloat uses the
        // head-relative bearing from setCel, even after passing the target.
        let origin = if stats.roost {
            center
        } else {
            body.feet + Vec2::Y * body.size.y
        };
        if stats.roost {
            if flight.phase == Hanging && !ceiling(body.room, body.feet) {
                flight.phase = SeekCeiling;
                flight.direction = vec2(self.facing * 0.7, 0.7);
            }
            let previous = flight.phase;
            flight.plan(
                &mut self.decision,
                self.memory,
                sighting.unwrap_or(self.target - origin),
                body.wet,
            );
            if flight.phase == SeekCeiling && previous != SeekCeiling && flight.direction.x != 0. {
                self.facing = flight.direction.x.signum();
            }
        } else if self.decision > 0 {
            self.decision -= 1;
        } else {
            self.decision = fastrand::u8(20..70);
            if self.tracking {
                let delta = sighting.unwrap_or(self.target - origin);
                self.facing = if delta.x > 0. { 1. } else { -1. };
                if delta.length_squared() < (stats.rush_range / TILE).powi(2)
                    && fastrand::f32() < stats.rush_chance
                {
                    self.mode = Mode::Pursue;
                    flight.direction = delta.normalize_or_zero();
                    self.decision = 20;
                    flight.limit = if stats.run > 0. {
                        stats.run / self.walk
                    } else {
                        2.
                    };
                } else {
                    self.mode = Mode::Patrol;
                    flight.limit = 1.;
                }
            } else {
                self.mode = Mode::Idle;
                if fastrand::f32() < 0.1 {
                    let side = if fastrand::bool() { 1. } else { -1. };
                    flight.direction = Flight::new(side, false).direction;
                }
                if flight.direction.x != 0. {
                    self.facing = flight.direction.x.signum();
                }
                flight.limit = 0.5;
            }
        }
        if self.decision % 10 == 1 && flight.phase != Dive {
            let mut observer = body.observer(stats, self.facing, self.level, self.notice_delay);
            if flight.phase == Hanging {
                observer.vision = 0.4;
                observer.hearing *= flight.hearing();
            }
            let (contact, alert) = self.scan_target(stats, body, observer, view);
            if stats.roost && contact == Detection::Heard {
                self.target = heard_position(player);
            } else if stats.roost && !self.tracking && alert && self.memory == 0 {
                // Alerted before the noise identified even an approximate point.
                self.target = center;
            }
            let delta = self.target - origin;
            *self.mobility.sighting() = Some(delta);
            if stats.roost && !body.wet {
                flight.scan(&mut self.memory, alert, delta);
                if flight.direction.x != 0. {
                    self.facing = flight.direction.x.signum();
                }
            }
        }
        flight.deflect(
            &mut self.facing,
            self.wall.take(),
            self.vertical_wall.take(),
        );
        if body.wet {
            flight.direction.y = flight.direction.y.abs();
        }
        if stats.roost {
            if flight.phase == Hanging {
                self.velocity = Vec2::ZERO;
                return false;
            }
            let run = if self.level.hero == 1 {
                2.5
            } else {
                stats.run / stats.walk
            };
            flight.limit = match flight.phase {
                Windup => 0.,
                Dive => run * 2.5,
                Chase => run,
                _ => 1.,
            };
            // Aim twice during the windup. During the dive only collisions
            // can deflect the committed heading. No random steering noise.
            if flight.phase == Windup {
                return false;
            }
            if flight.phase == Dive {
                self.velocity += flight.direction * (stats.acceleration * 3. * SPEED);
                return self.tracking;
            }
            if body.wet {
                self.velocity += flight.direction * (stats.acceleration * 0.3 * SPEED);
                return false;
            }
        }
        let jitter = || fastrand::f32() * 2. - 1.;
        self.velocity += (flight.direction * stats.acceleration + vec2(jitter(), jitter())) * SPEED;
        if flight.phase == Clinging {
            if body.lifted
                || !self.tracking
                || player.feet.distance_squared(body.feet) > (100. / TILE).powi(2)
            {
                flight.phase = Free;
            } else {
                let target = player.center(body.room);
                self.velocity = (target - center) * REFERENCE_HZ;
            }
        }
        self.tracking
            && self.shock == 0
            && match flight.phase {
                Free | Clinging | Chase => true,
                Approach => fastrand::f32() < 0.1,
                _ => false,
            }
    }
}
