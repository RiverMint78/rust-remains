//! Unit.makeNoise, creature alarms and Location.budilo.
use super::*;

/// Environmental sounds and ordinary calls identify an approximate point.
/// A robot transmission and UnitAlicorn.budilo convey a position directly.
/// UnitAlicorn.telepat shares a lock instead of raising the alarm.
#[derive(Message, Clone, Copy)]
pub(crate) enum Alarm {
    Siren(Vec2),
    Sound {
        center: Vec2,
        radius: f32,
    },
    Call {
        center: Vec2,
        radius: f32,
        group: Group,
    },
    Robot {
        group: Group,
        center: Vec2,
        radius: f32,
        target: Vec2,
    },
    AlicornCall {
        source: usize,
        group: Group,
        target: Vec2,
    },
    Telepathy {
        source: usize,
        group: Group,
        player: PlayerId,
        target: Vec2,
    },
}

impl Alarm {
    pub(crate) fn approximate(center: Vec2) -> Vec2 {
        center + vec2(fastrand::f32() - 0.5, fastrand::f32() - 0.5) * (250. / TILE)
    }

    pub(crate) fn at(center: Vec2, pixels: f32) -> Self {
        Self::Sound {
            center,
            radius: pixels / TILE,
        }
    }

    // Box.noiseDie scales the noise before mixer settings and panning.
    pub(crate) fn impact_radius(level: f32) -> f32 {
        800. * level
    }

    pub(crate) fn impact(center: Vec2, level: f32) -> Self {
        Self::at(center, Self::impact_radius(level))
    }

    pub(crate) fn broken(center: Vec2) -> Self {
        Self::impact(center, 1.)
    }

    pub(crate) fn robot(center: Vec2, pixels: f32, target: Vec2) -> Self {
        // Room security beams use the local robot network.
        Self::robot_from(center, pixels, target, Group::Robots)
    }

    pub(super) fn robot_from(center: Vec2, pixels: f32, target: Vec2, group: Group) -> Self {
        Self::Robot {
            group,
            center,
            radius: pixels / TILE,
            target,
        }
    }

    pub(super) fn call(center: Vec2, pixels: f32, group: Group) -> Self {
        Self::Call {
            center,
            radius: pixels / TILE,
            group,
        }
    }

    /// Return a point for alarma. A shared target goes straight to setCel
    /// without resetting the recipient's current order, memory or shock.
    fn receive(
        self,
        listener: &mut Brain,
        busy: bool,
        (index, group): (usize, Group),
        feet: Vec2,
        hearing: f32,
        difficulty: f32,
    ) -> Option<Vec2> {
        // Only an ally may pass along a report. A noise carries neither
        // a lock nor the identity of its source. A duel never grants a
        // player lock through an unrelated listener's telepathy.
        if listener.rival.is_some() || !group.rival(Group::Player) {
            return None;
        }
        let (center, reach, spread) = match self {
            Self::Telepathy {
                source,
                group: sender,
                player,
                target,
            } => {
                if source != index && sender.shares_sight_with(group) && !listener.tracking {
                    listener.reported_target(target);
                    listener.quarry = player;
                    listener.tracking = true;
                }
                return None;
            }
            _ if busy => return None,
            Self::AlicornCall {
                source,
                group: sender,
                target,
            } => {
                return (source != index && sender.allied(group)).then_some(target);
            }
            _ if listener.tracking => return None,
            Self::Siren(at) => return Some(Self::approximate(at)),
            Self::Robot {
                group: sender,
                center,
                radius,
                target,
            } => {
                // Robot links bypass the ear check, but still need an allied sender.
                return (sender.shares_sight_with(group)
                    && feet.distance_squared(center) < radius * radius)
                    .then_some(target);
            }
            Self::Call {
                center,
                radius,
                group: sender,
            } if sender.allied(group) => (center, radius * hearing, 250. / TILE),
            Self::Call { .. } => return None,
            Self::Sound { center, radius } => (
                center,
                radius * hearing * difficulty,
                (radius * 0.5).min(400. / TILE),
            ),
        };
        (feet.distance_squared(center) < reach * reach)
            .then(|| center + vec2(fastrand::f32() - 0.5, fastrand::f32() - 0.5) * spread)
    }
}

#[test]
fn telepathy_crosses_the_room_but_never_crosses_factions() {
    let target = vec2(2., 3.);
    let far = vec2(80., 2.);
    let mut listener = Brain::default();
    let signal = Alarm::Telepathy {
        source: 3,
        group: Group::Alicorns,
        player: PlayerId(1),
        target,
    };
    let wake = Alarm::AlicornCall {
        source: 3,
        group: Group::Alicorns,
        target,
    };
    for other in [
        (3, Group::Alicorns),
        (4, Group::Rodents),
        (4, Group::Robots),
    ] {
        assert_eq!(
            signal.receive(&mut listener, false, other, far, 1., 1.),
            None
        );
        assert!(!listener.tracking);
        assert_eq!(wake.receive(&mut listener, false, other, far, 1., 1.), None);
    }
    assert_eq!(
        Alarm::call(target, 500., Group::Alicorns).receive(
            &mut listener,
            false,
            (4, Group::Alicorns),
            far,
            1.,
            1.
        ),
        None
    );
    assert_eq!(
        Alarm::robot(target, 500., far).receive(
            &mut listener,
            false,
            (4, Group::Turrets),
            target,
            0.,
            0.
        ),
        Some(far)
    );
    assert_eq!(
        signal.receive(&mut listener, false, (4, Group::Alicorns), far, 0., 0.),
        None
    );
    assert_eq!(listener.tracked_player(), Some(PlayerId(1)));
    assert!(listener.mode == Mode::Idle);
    assert_eq!(
        (listener.target, listener.memory, listener.shock),
        (target, 0, 0)
    );
    assert_eq!(
        wake.receive(&mut listener, false, (4, Group::Alicorns), far, 0., 0.),
        Some(target)
    );
    assert_eq!(
        wake.receive(&mut listener, true, (4, Group::Alicorns), far, 0., 0.),
        None
    );
    listener.tracking = false;
    listener.target = far;
    assert_eq!(
        signal.receive(&mut listener, true, (4, Group::Alicorns), far, 0., 0.),
        None
    );
    assert_eq!(listener.target, target);
    listener.rival = Some(Entity::PLACEHOLDER);
    listener.tracking = false;
    listener.target = far;
    signal.receive(&mut listener, false, (4, Group::Alicorns), far, 0., 0.);
    assert!(!listener.tracking);
    assert_eq!(listener.target, far);
}

#[test]
fn calls_only_wake_allies_while_a_loud_sound_remains_a_clue() {
    let mut listener = Brain::default();
    let rat = Group::Rodents;
    let roach = Group::Roaches;
    let slime = Group::Slimes;
    let report = Alarm::call(Vec2::ZERO, 250., rat);
    for other in [roach, slime] {
        assert!(
            report
                .receive(&mut listener, false, (0, other), Vec2::X, 1., 1.)
                .is_none()
        );
        assert!(
            Alarm::at(Vec2::ZERO, 250.)
                .receive(&mut listener, false, (0, other), Vec2::X, 1., 1.)
                .is_some()
        );
        assert!(!listener.tracking);
    }
    assert!(
        report
            .receive(&mut listener, false, (0, rat), Vec2::X, 1., 1.)
            .is_some()
    );
    assert!(
        Alarm::robot(Vec2::ZERO, 500., Vec2::X)
            .receive(&mut listener, false, (0, Group::Player), Vec2::X, 1., 1.)
            .is_none()
    );
}

#[test]
fn a_machine_alarm_starts_a_scan_without_a_hit_or_a_weapon_lock() {
    for rig in [Rig::Spritebot, Rig::Vortex, Rig::Dron] {
        let mut brain = Brain {
            notice_delay: 30,
            ..default()
        };
        brain.alert_flyer(rig, Vec2::X);
        assert_eq!((brain.notice_delay, brain.decision, brain.shock), (0, 3, 0));
        assert_eq!(brain.target, Vec2::X);
        assert!(!brain.tracking && brain.memory == 0);
        assert_eq!(brain.awake, rig == Rig::Spritebot);
        assert_eq!(brain.mode == Mode::Patrol, rig != Rig::Spritebot);
    }
}

#[test]
fn alarms_consider_each_living_players_truce() {
    let socks = Senses::with_socks();
    let host = Vitals::new(default());
    let mut guest = Vitals::new(default());
    let mut hostility = Hostility::default();
    let peaceful = |stats: &Vitals, senses: &Senses, hostility: &Hostility| {
        Senses::party_pacifies(
            [
                (&PlayerId::HOST, &host, &socks),
                (&PlayerId(1), stats, senses),
            ]
            .into_iter(),
            Some(hostility),
        )
    };
    assert!(!peaceful(&guest, &Senses::default(), &hostility));
    assert!(peaceful(&guest, &socks, &hostility));
    hostility.remember(Offender::Player(PlayerId(1)), true);
    assert!(!peaceful(&guest, &socks, &hostility));
    guest.health = 0.;
    assert!(peaceful(&guest, &socks, &hostility));
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled creature and encounter tables"]
fn absorbed_impact_alerts_allies_without_identifying_a_shooter_or_restarting_pursuit() {
    let game = crate::content::test_game();
    let prototype = &crate::content::LIBRARIES["random_plant"].encounters["molerat"];
    let mut room = super::tests::arena();
    let mut world = World::new();
    world.insert_resource(game.decode::<CreatureData>("creatures").unwrap());
    world.init_resource::<crate::play::Journey>();
    world.init_resource::<Messages<Alarm>>();
    world.init_resource::<Messages<Ripple>>();
    world.spawn((
        Player::new(vec2(7., 1.)),
        Vitals::new(default()),
        Senses::with_socks(),
    ));
    let rats = [2., 3.].map(|x| {
        let mut obj = prototype.clone();
        obj.initialize_unit(Some(1.));
        let index = room.objects.len();
        let id = world
            .spawn((Prop(index), Position(vec2(x, 1.5)), Health(obj.hp)))
            .id();
        room.objects.push(obj);
        id
    });
    world.insert_resource(room);
    let mut schedule = Schedule::default();
    schedule.add_systems((attach, alarms).chain());
    schedule.run(&mut world);
    let armor_hit = |world: &mut World| {
        world.resource_scope(|world, data: Mut<CreatureData>| {
            let mut victim = world.get_mut::<Brain>(rats[0]).unwrap();
            victim.notice_blocked_hit(&data.entries[&prototype.id].stats);
        });
    };
    let waypoint = world.get::<Brain>(rats[0]).unwrap().target;
    armor_hit(&mut world);
    schedule.run(&mut world);
    let victim = world.get::<Brain>(rats[0]).unwrap();
    assert_eq!(victim.notice_delay, 0);
    assert_eq!(victim.target, waypoint);
    for rat in rats {
        let brain = world.get::<Brain>(rat).unwrap();
        assert!(brain.mode.chasing() && !brain.tracking);
        assert!(!brain.hostility.player(crate::play::PlayerId::HOST) && brain.rival.is_none());
    }
    world.get_mut::<Brain>(rats[0]).unwrap().shock = 0;
    armor_hit(&mut world);
    schedule.run(&mut world);
    assert_eq!(world.get::<Brain>(rats[0]).unwrap().shock, 0);
}

#[test]
#[ignore = "requires the compiled guard and encounter prototypes"]
fn arrivals_receive_their_orders_once_before_the_fade() {
    let game = crate::content::test_game();
    let prototype = &crate::content::LIBRARIES["random_plant"].encounters["alicorn1"];
    let mut room = super::tests::arena();
    let mut world = World::new();
    world.insert_resource(game.decode::<CreatureData>("creatures").unwrap());
    world.init_resource::<crate::play::Journey>();
    world.init_resource::<Messages<Alarm>>();
    world.init_resource::<Messages<Ripple>>();
    world.spawn((Player::new(vec2(7., 1.)), Vitals::new(default())));
    let origin = vec2(2., 2.);
    let report = vec2(5., 1.);
    let [quiet, alarm, sent] = [
        Emergence::unalerted(),
        Emergence::default(),
        Emergence::reported(report),
    ]
    .map(|order| {
        let index = room.objects.len();
        let mut unit = prototype.clone();
        unit.initialize_unit(Some(1.));
        let entity = world
            .spawn((Prop(index), Position(origin), Health(unit.hp), order))
            .id();
        room.objects.push(unit);
        entity
    });
    world.insert_resource(room);
    let mut schedule = Schedule::default();
    schedule.add_systems((attach, alarms).chain());
    schedule.run(&mut world);
    assert_eq!(world.get::<Brain>(quiet).unwrap().memory, 0);
    for (id, expected) in [(alarm, origin), (sent, report)] {
        let brain = world.get::<Brain>(id).unwrap();
        assert_eq!(brain.target, expected);
        assert!(brain.mode.chasing() && !brain.tracking);
    }
    let newer = vec2(3., 3.);
    world.get_mut::<Brain>(sent).unwrap().target = newer;
    schedule.run(&mut world);
    assert_eq!(world.get::<Brain>(sent).unwrap().target, newer);
}

#[derive(Message, Clone)]
#[cfg_attr(not(feature = "client"), allow(dead_code))]
pub(crate) struct Ripple {
    pub(crate) name: &'static str,
    pub(crate) source: Option<Entity>,
    pub(crate) unseen: Option<Vec2>,
    pub(crate) feet: Vec2,
    pub(crate) alpha: f32,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Noises<'w> {
    ripples: MessageWriter<'w, Ripple>,
}

impl Noises<'_> {
    pub(super) fn transmitter(&mut self, source: Entity, feet: Vec2, alpha: f32) {
        self.ripples.write(Ripple {
            name: "necronoise",
            source: Some(source),
            unseen: None,
            feet,
            alpha,
        });
    }

    fn emit(&mut self, source: Entity, center: Vec2, feet: Vec2, alpha: Option<f32>) {
        if let Some(alpha) = alpha {
            self.ripples.write(Ripple {
                name: "noise",
                source: Some(source),
                unseen: Some(center),
                feet,
                alpha,
            });
        }
    }
}

impl Brain {
    // UnitPon.sndStep reads the forward clock even for a reversed pose.
    // Falling uses the solver step, so a landing between pulses is audible.
    #[cfg(feature = "client")]
    pub(super) fn footstep(
        &self,
        stats: &Stats,
        feet: Vec2,
        listener: Vec2,
        falling: f32,
        pulse: bool,
    ) -> Option<MotionEvent> {
        use crate::room::Clip as Gait;
        let landed = self.ground.is_some() && falling > 5.;
        if !pulse && !landed {
            return None;
        }
        let attenuation = if stats.rig == Rig::Alicorn {
            0.
        } else {
            feet.distance(listener) * TILE / 8000.
        };
        if landed
            && (stats.pony
                || stats.ghoul
                || stats.rig.robot_guard()
                || matches!(
                    stats.rig,
                    Rig::Merc | Rig::Hellhound | Rig::Alicorn | Rig::Bossalicorn | Rig::Bossnecr
                ))
        {
            return Some(MotionEvent::UnitLand {
                x: feet.x,
                mat: self.ground_mat,
                attenuation,
            });
        }
        let clip = match (stats.rig, self.clip) {
            (Rig::Alicorn, Clip::Walk | Clip::Polz) | (Rig::Eqd | Rig::Protect, Clip::Walk) => {
                Gait::Walk
            }
            (Rig::Eqd | Rig::Protect, Clip::Trot) => Gait::Trot,
            (Rig::Eqd, Clip::Run) => Gait::Run,
            (Rig::Hellhound, Clip::Laz) => Gait::Climb,
            (Rig::Bossraider, _) => return None,
            _ if !(stats.pony || stats.ghoul) => return None,
            (_, Clip::Walk | Clip::Trot) => Gait::Trot,
            (_, Clip::Run) => Gait::Run,
            (_, Clip::Laz) => Gait::Climb,
            _ => return None,
        };
        let phase = self.frame as u32;
        crate::sound::contact(clip, phase)?;
        Some(MotionEvent::Step {
            x: feet.x,
            clip,
            phase,
            mat: if stats.rig.robot_guard() {
                1
            } else {
                self.ground_mat
            },
            attenuation,
        })
    }

    /// Unit.makeNoise runs the cooldown even in a fully explored room.
    fn noise(&mut self, value: f32, forced: bool) -> Option<f32> {
        if value <= 0. || self.noise_timer != 0 && !(forced && self.noise_timer <= 20) {
            return None;
        }
        self.noise_timer = 30;
        Some((value.trunc() / 500.).min(1.))
    }

    // A call can replace the waypoint between the listener's own scans.
    pub(super) fn reported_target(&mut self, target: Vec2) {
        self.target = target;
        if let Mobility::Standard { sighting } = &mut self.mobility {
            *sighting = None;
        }
    }

    pub(super) fn wake_roost(&mut self, target: Vec2) -> bool {
        if !self.flight.as_mut().is_some_and(flight::Flight::wake) {
            return false;
        }
        self.notice_delay = 0;
        self.memory = MEMORY - 1;
        self.reported_target(target);
        true
    }

    // UnitDron and UnitVortex investigate on the next short scan. A
    // Spritebot opens its eye immediately. Only sight grants a weapon lock.
    fn alert_flyer(&mut self, rig: Rig, source: Vec2) {
        self.notice_delay = 0;
        if self.mega_drone() {
            return;
        }
        if !self.tracking {
            self.target = source;
        }
        self.decision = 3;
        if rig == Rig::Spritebot {
            self.awake = true;
        } else {
            self.mode = Mode::Patrol;
        }
    }

    pub(super) fn alert(&mut self, source: Vec2) {
        self.notice_delay = 0;
        if let Mobility::Swim(swim) = &mut self.mobility {
            if !swim.active() {
                swim.alert();
                self.memory = MEMORY - 1;
                self.target = source;
            }
            return;
        }
        self.combat.interrupt_search();
        self.combat.alerted = true;
        self.combat.siren_ready = true;
        self.mode = Mode::Pursue;
        self.memory = self.memory_limit();
        // Contact damage is already resolved by the time alarms propagate.
        // The initial reaction must not shorten a stronger hit this step.
        self.shock = self.shock.max(fastrand::u8(3..8));
        if !self.tracking {
            self.reported_target(source);
        }
    }
}

pub(super) fn running(speed: f32, base: f32) -> f32 {
    if speed > 12. {
        base
    } else if speed > 7. {
        base / 2.
    } else if speed > 3. {
        base / 4.
    } else {
        0.
    }
}

pub(super) fn landing(speed: f32, base: f32) -> f32 {
    if speed > 16. {
        base
    } else if speed > 9. {
        base / 2.
    } else {
        0.
    }
}

impl Noises<'_> {
    pub(super) fn movement(
        &mut self,
        creature: &mut CreatureItem<'_, '_>,
        body: &Body,
        stats: &Stats,
        falling: f32,
        pulse: bool,
    ) {
        let brain = &mut creature.brain;
        let center = creature.pos.0;
        let feet = center - Vec2::Y * body.size.y * 0.5;
        if brain.ground.is_some() && falling > 9. {
            let amount = landing(falling, stats.noise);
            self.emit(creature.entity, center, feet, brain.noise(amount, true));
        }
        if pulse {
            brain.noise_timer = brain.noise_timer.saturating_sub(1);
            if brain.ground.is_some() {
                let amount = running(brain.velocity.x.abs() / SPEED, stats.noise);
                self.emit(creature.entity, center, feet, brain.noise(amount, false));
            } else if stats.flying && brain.velocity.abs().max_element() > 3. * SPEED {
                self.emit(
                    creature.entity,
                    center,
                    feet,
                    brain.noise(stats.noise * 0.5, false),
                );
            }
        }
    }
}

/// Witnesses remember the attacker even on a fatal hit. This neither
/// confirms a player sighting nor relays the hit over the radio.
#[derive(Event, Clone, Copy)]
pub(crate) struct Provocation {
    victim: usize,
    center: Vec2,
    group: Group,
    pub(crate) who: Offender,
    side: Group,
}

impl Provocation {
    pub(crate) fn new(
        victim: usize,
        obj: &crate::room::Object,
        center: Vec2,
        source: Option<(Offender, Group)>,
    ) -> Option<Self> {
        let (who, side) = source?;
        let group = Group::of(obj)?;
        (!group.allied(side)).then_some(Self {
            victim,
            center,
            group,
            who,
            side,
        })
    }

    pub(crate) fn notify<'a>(
        self,
        room: &Room,
        data: &CreatureData,
        creatures: impl Iterator<Item = (usize, Vec2, Health, &'a mut Brain)>,
        turrets: impl Iterator<Item = (usize, Vec2, Health, &'a mut Turret)>,
    ) {
        let eligible = |index: usize, hp: Health| {
            let obj = &room.objects[index];
            index != self.victim
                && hp.alive()
                && obj.enabled
                && Group::of(obj).is_some_and(|g| g.allied(self.group) && !g.allied(self.side))
        };
        for (index, pos, hp, brain) in creatures {
            if !eligible(index, hp) || brain.intangible() || brain.stun > 0 {
                continue;
            }
            let obj = &room.objects[index];
            let stats = &data.entries[&obj.id].stats;
            let facing = (!stats.overlook).then_some(brain.facing);
            let eye = pos + Vec2::from(obj.size) * vec2(0.25 * brain.facing, 0.25);
            if opponents::visible(room, eye, self.center, facing, stats.vision) {
                brain.hostility.remember(self.who, false);
                brain.notice_delay = 0;
            }
        }
        for (index, pos, hp, gun) in turrets {
            let obj = &room.objects[index];
            if eligible(index, hp)
                && gun.witnesses(room, obj, &data.turrets[&obj.id], pos, self.center)
            {
                gun.hostility.remember(self.who, false);
            }
        }
    }
}

#[derive(bevy::ecs::query::QueryData)]
#[query_data(mutable)]
pub(super) struct Listener {
    entity: Entity,
    prop: &'static Prop,
    pos: &'static Position,
    health: &'static Health,
    brain: &'static mut Brain,
    emergence: Option<&'static Emergence>,
}

impl Stats {
    fn relays_call(&self) -> bool {
        self.roost
            || (!self.slime
                && !self.fixed
                && matches!(self.rig, Rig::Normal | Rig::Ant | Rig::Fish))
    }
}

impl Brain {
    fn busy_for_alarm(&self, stats: &Stats) -> bool {
        self.mode.chasing()
            || self.inactive.local_target.is_some()
            || matches!(self.mode, Mode::Strike | Mode::Spray)
            || matches!(&self.mobility, Mobility::Swim(swim) if swim.active())
            || self.guard.attacking()
            || stats.raider() && !self.combat.patrolling()
    }

    // Armor can absorb a shot without muffling the impact. Unit.alarma()
    // clears the grace period but does not redirect an ongoing pursuit.
    pub(crate) fn notice_blocked_hit(&mut self, stats: &Stats) {
        self.notice_delay = 0;
        self.hit_alarm |= !self.busy_for_alarm(stats) && self.rival.is_none();
    }

    // Location.budilo samples the listener's feet with its current hearing,
    // including the reduced range while hanging or below ground.
    pub(crate) fn hear(
        &mut self,
        (call, report): (Alarm, Option<Offender>),
        (index, obj): (usize, &crate::room::Object),
        stats: &Stats,
        feet: Vec2,
        difficulty: f32,
    ) -> Option<Vec2> {
        if self.field.is_some()
            || self.collapsing()
            || obj.actor.as_ref().is_some_and(|actor| actor.unres)
            || matches!(call, Alarm::Robot { .. }) && !stats.rig.machine()
        {
            return None;
        }
        let hearing = if self.veil.underground() {
            self.veil.buried_ear()
        } else if stats.roost {
            stats.hearing * self.flight.as_ref()?.hearing()
        } else {
            stats.hearing
        };
        let point = call.receive(
            self,
            self.busy_for_alarm(stats),
            (index, Group::of(obj)?),
            feet,
            hearing,
            difficulty,
        )?;
        if let Some(who) = report {
            if who == obj.offender(index) {
                return None;
            }
            self.hostility.remember(who, false);
            self.notice_delay = 0;
            if !matches!(who, Offender::Player(_)) {
                self.decision = 0;
                return None;
            }
        }
        Some(point)
    }
}

// Direct reports are delivered newest first, before ordinary calls.
// Relayed noise never acquires an offender from an earlier report.
#[derive(Default)]
pub(crate) struct Radio(std::collections::VecDeque<(Alarm, Option<Offender>)>);

impl Radio {
    fn broadcast(&mut self, call: Alarm) {
        self.0.push_back((call, None));
    }

    pub(crate) fn next_call(&mut self) -> Option<(Alarm, Option<Offender>)> {
        self.0.pop_front()
    }

    pub(crate) fn report(
        &mut self,
        hostility: &mut Hostility,
        room: &Room,
        data: &CreatureData,
        index: usize,
        center: Vec2,
    ) {
        if hostility.reports.is_empty() {
            return;
        }
        let obj = &room.objects[index];
        let call = Group::of(obj)
            .filter(|g| g.rival(Group::Player))
            .and_then(|group| {
                if obj.is_turret() {
                    return Some(Alarm::robot_from(center, 500., center, group));
                }
                let stats = &data.entries[&obj.id].stats;
                let feet = center - Vec2::Y * obj.size[1] * 0.5;
                if stats.rig == Rig::Alicorn {
                    Some(Alarm::AlicornCall {
                        source: index,
                        group,
                        target: feet,
                    })
                } else if stats.rig.machine() {
                    Some(Alarm::robot_from(feet, 500., feet, group))
                } else if stats.raider() {
                    Some(Alarm::call(feet, 500., group))
                } else if stats.relays_call() {
                    Some(Alarm::call(feet, 250., group))
                } else {
                    None
                }
            });
        for who in hostility.reports.drain(..) {
            if let Some(call) = call {
                self.0.push_front((call, Some(who)));
            }
        }
    }
}

impl Turret {
    pub(crate) fn hear(
        &mut self,
        (call, report): (Alarm, Option<Offender>),
        obj: &crate::room::Object,
        data: &CreatureData,
        position: Vec2,
    ) {
        let Alarm::Robot {
            group,
            center,
            radius,
            target,
        } = call
        else {
            return;
        };
        let feet = position - Vec2::Y * obj.size[1] * 0.5;
        if obj.enabled
            && !obj.broken
            && obj.actor.as_ref().is_some_and(|actor| !actor.unres)
            && Group::of(obj).is_some_and(|receiver| {
                group.shares_sight_with(receiver) && receiver.rival(Group::Player)
            })
            && data.turrets[&obj.id].body != 3
            && feet.distance_squared(center) < radius * radius
        {
            if let Some(who) = report {
                self.hostility.remember(who, false);
            }
            self.alarm(Some(target));
        }
    }
}

// A wall impact can happen after the last radio update in this room.
// Resolve direct witnesses when the hit commits, before parking the actors.
pub(super) fn witness(
    hit: On<Provocation>,
    room: Res<Room>,
    data: Res<CreatureData>,
    mut creatures: Query<Listener, With<Resistance>>,
    mut turrets: Query<(&Prop, &Position, &Health, &mut turret::Turret), Without<Brain>>,
) {
    hit.notify(
        &room,
        &data,
        creatures
            .iter_mut()
            .map(|c| (c.prop.0, c.pos.0, *c.health, c.brain.into_inner())),
        turrets
            .iter_mut()
            .map(|(prop, pos, hp, gun)| (prop.0, pos.0, *hp, gun.into_inner())),
    );
}

pub(super) fn alarms(
    (room, data, journey): (Res<Room>, Res<CreatureData>, Res<crate::play::Journey>),
    players: Query<(&PlayerId, &Player, &crate::play::Focus, &Senses, &Vitals)>,
    mut carried: Local<Vec<(PlayerId, Entity)>>,
    (mut events, mut calls): (MessageReader<Alarm>, Local<Radio>),
    mut commands: Commands,
    mut turrets: Query<(&Prop, &Position, &Health, &mut turret::Turret), Without<Brain>>,
    mut noises: Noises,
    mut creatures: Query<Listener, With<Resistance>>,
) {
    let players = players.iter().collect::<smallvec::SmallVec<[_; 2]>>();
    let peaceful = |hostility: &Hostility| {
        Senses::party_pacifies(
            players
                .iter()
                .map(|&(id, _, _, senses, stats)| (id, stats, senses)),
            Some(hostility),
        )
    };
    let difficulty = players.first().map_or(1., |(_, p, ..)| p.exertion.ear_mult);
    for &event in events.read() {
        calls.broadcast(event);
    }
    // UnitPlayer sends alarma once on pickup, not continuously while carrying.
    let lifted = |entity| {
        players.iter().find_map(|&(&id, player, focus, ..)| {
            (focus.carried == Some(entity) && !carried.contains(&(id, entity)))
                .then_some(player.feet)
        })
    };
    // Reuse each species' communication channel, without turning unrelated
    // sounds or later relays into evidence of a player attack.
    for mut victim in &mut creatures {
        calls.report(
            &mut victim.brain.hostility,
            &room,
            &data,
            victim.prop.0,
            victim.pos.0,
        );
    }
    for (prop, position, _, mut turret) in &mut turrets {
        calls.report(&mut turret.hostility, &room, &data, prop.0, position.0);
    }
    // Each new listener leaves its resting state before calling neighbours.
    let mut listen = |creature: &mut ListenerItem<'_, '_>,
                      call: Option<Alarm>,
                      report: Option<Offender>,
                      hurt: bool| {
        let obj = &room.objects[creature.prop.0];
        let brain = &mut *creature.brain;
        if !obj.enabled || !creature.health.alive() {
            return None;
        }
        let stats = &data.entries[&obj.id].stats;
        let group = Group::of(obj)?;
        let center = creature.pos.0;
        let feet = center - Vec2::Y * obj.size[1] * 0.5;
        let target = if let Some(call) = call {
            brain.hear(
                (call, report),
                (creature.prop.0, obj),
                stats,
                feet,
                difficulty,
            )?
        } else if brain.field.is_some()
            || brain.collapsing()
            || brain.busy_for_alarm(stats) && !hurt
            || brain.rival.is_some()
            || !group.rival(Group::Player)
            || hurt
                && (brain.tracking
                    || brain.guard.attacking()
                    || matches!(brain.mode, Mode::Strike | Mode::Spray))
        {
            return None;
        } else if let Some(source) = lifted(creature.entity) {
            source
        } else {
            // Unit.damage calls alarma() with no coordinates. Keep
            // setCel's previous waypoint unless given a new report.
            brain.target
        };
        if !obj.is_boss()
            && peaceful(&brain.hostility)
            && !hurt
            && !matches!(call, Some(Alarm::Call { .. }))
        {
            // An audible disturbance can interrupt rest without assigning
            // an attacker, relaying a lock, or spending a stealth bonus.
            if !brain.busy_for_alarm(stats)
                && matches!(call, Some(Alarm::Sound { .. } | Alarm::Siren(_)))
                && !stats.fixed
                && !brain.veil.underground()
                && !brain.quiet
                && (target.x - feet.x).abs() > obj.size[0] * 0.5
            {
                brain.facing = (target.x - feet.x).signum();
                brain.mode = Mode::Patrol;
                brain.decision = brain.decision.max(40);
            }
            return None;
        }
        if brain.veil.underground() {
            brain.dig(target);
            return None;
        }
        if brain.drone.is_some() || matches!(stats.rig, Rig::Spritebot | Rig::Vortex) {
            brain.alert_flyer(stats.rig, target);
            return None;
        }
        if stats.rig.robot_guard() || stats.ghoul || stats.raider() || stats.rig == Rig::Alicorn {
            brain.alarm_guard(target, journey.land.alicorn_alarm);
            return None;
        }
        // Only UnitBat, UnitFish, UnitMonstrik and UnitAnt repeat a
        // received alarm. Slimes and stationary nests have no such call.
        if stats.roost {
            if !brain.wake_roost(target) {
                return None;
            }
        } else if stats.relays_call() && !stats.flying {
            brain.alert(target);
        } else {
            // Base Unit.alarma clears the delay and accepts a search
            // point without switching the actor's own behaviour.
            brain.notice_delay = 0;
            if !brain.tracking {
                brain.reported_target(target);
            }
            return None;
        }
        noises.emit(
            creature.entity,
            center,
            feet,
            brain.noise(stats.noise * 1.2, false),
        );
        Some(Alarm::call(feet, 250., group))
    };
    for mut creature in &mut creatures {
        // Location calls alarma at creation. The fade blocks control, not
        // incoming signals, so finishing it must never replay this order.
        if creature.brain.is_added()
            && let Some(timer) = &creature.emergence
            && !matches!(timer.order, ArrivalOrder::Wait)
        {
            if let ArrivalOrder::Report(point) = timer.order {
                creature.brain.target = point;
            }
            if let Some(signal) = listen(&mut creature, None, None, false) {
                calls.broadcast(signal);
            }
        }
        let hurt = std::mem::take(&mut creature.brain.hit_alarm)
            || !creature.brain.killed_by_rival
                && creature.brain.last_hp > 0.
                && creature.health.0 < creature.brain.last_hp;
        let source = lifted(creature.entity);
        let picked_up = source.is_some() && creature.health.alive();
        if !hurt && !picked_up {
            continue;
        }
        // UnitRaider and UnitAIRobot call budilo before applying damage.
        // A fatal first hit still warns the squad. Later corpse hits do not.
        let obj = &room.objects[creature.prop.0];
        let Some(group) = Group::of(obj) else {
            continue;
        };
        if (!hurt && !obj.is_boss() && peaceful(&creature.brain.hostility))
            || !group.rival(Group::Player)
            || creature.brain.rival.is_some()
        {
            continue;
        }
        let stats = &data.entries[&obj.id].stats;
        if stats.rig == Rig::Alicorn
            && (hurt && !creature.health.alive()
                || picked_up && creature.brain.stun == 0 && !creature.brain.mode.chasing())
        {
            let target = if creature.brain.tracking {
                creature.brain.target
            } else {
                creature.pos.0 - Vec2::Y * obj.size[1] * 0.5
            };
            calls.broadcast(Alarm::AlicornCall {
                source: creature.prop.0,
                group,
                target,
            });
        }
        if creature.brain.memory == 0 && !creature.brain.guard.attacking() && obj.enabled {
            let feet = creature.pos.0 - Vec2::Y * obj.size[1] * 0.5;
            if stats.rig.robot_guard() {
                commands.write_message(crate::play::Trigger::Apply(
                    crate::room::Effect::ActivateCells,
                ));
                let target = source.unwrap_or(feet);
                calls.broadcast(Alarm::robot_from(feet, 500., target, group));
            } else if hurt && stats.raider() {
                calls.broadcast(Alarm::call(feet, 500., group));
            }
        }
        if let Some(signal) = listen(&mut creature, None, None, hurt) {
            calls.broadcast(signal);
        }
    }
    while let Some((call, report)) = calls.next_call() {
        if matches!(call, Alarm::Robot { .. }) {
            for (prop, position, health, mut turret) in &mut turrets {
                if health.alive() && (report.is_some() || !peaceful(&turret.hostility)) {
                    turret.hear((call, report), &room.objects[prop.0], &data, position.0);
                }
            }
        }
        for mut creature in &mut creatures {
            if let Some(signal) = listen(&mut creature, Some(call), report, false) {
                calls.broadcast(signal);
            }
        }
    }
    carried.clear();
    carried.extend(
        players
            .iter()
            .filter_map(|&(&id, _, focus, ..)| Some((id, focus.carried?))),
    );
}
