//! Contact is sampled on the simulation clock. Discovering a hidden unit
//! changes which actions are available, never whether it can hurt the player.
use super::*;
use crate::{
    creature::{Brain, CreatureData, EnemyLift, REACH, Senses, Species},
    pip_data::TossSpec,
    room::Object,
};

pub(super) mod proximity;

#[derive(Component, Default, Clone)]
pub(crate) struct Clock {
    closing: Option<f32>,
    animation: f32,
    mine: proximity::Sensor,
}

// Periodic decisions use authored frames, independent of the physics rate.
#[derive(Default, Clone)]
pub(super) struct ContactClock(f32);

impl ContactClock {
    pub(super) fn due(&mut self, frames: f32) -> bool {
        self.sample(frames, 5.)
    }

    pub(super) fn sample(&mut self, frames: f32, period: f32) -> bool {
        self.0 += frames;
        if self.0 < period {
            return false;
        }
        self.0 %= period;
        true
    }
}

type HiddenProps = Or<(With<Clock>, With<devices::Clock>)>;

// Evaluate the current line of sight after motion and room replacement.
// Discovery and interaction use the same flag, even while the camera is
// stationary and a previously opaque door has just opened.
pub(super) fn reveal(
    mut room: ResMut<Room>,
    props: Query<(&Prop, &Position), HiddenProps>,
    players: Query<(&Player, &Vitals)>,
) {
    for (actor, stats) in &players {
        if !stats.active() {
            continue;
        }
        let mut perception = None;
        for (prop, pos) in &props {
            let obj = &room.objects[prop.0];
            if obj.revealed || obj.broken || !obj.enabled || obj.kind == Kind::Spikes {
                continue;
            }
            let skill = *perception.get_or_insert_with(|| stats.bonuses.value("visiTrap", 1.));
            if discover(
                &room,
                actor,
                pos.0 + Vec2::Y * obj.size[1] * 0.1,
                sats::trap_visibility(obj) * skill,
            ) {
                room.objects[prop.0].revealed = true;
            }
        }
    }
}

pub(super) fn operate(entity: Entity, obj: &mut Object, feet: Vec2, commands: &mut Commands) {
    obj.opened = !obj.opened;
    if !obj.opened {
        obj.rearmed = true;
    }
    update_jaws(entity, obj, feet, commands);
}

fn update_jaws(entity: Entity, obj: &Object, feet: Vec2, commands: &mut Commands) {
    if obj.has_body() {
        commands.entity(entity).insert((
            obj.furniture_collider(),
            ColliderDensity(obj.body_density(obj.mass)),
        ));
    }
    let cue = if obj.opened { "trap_a" } else { "trap_reload" };
    commands.write_message(SpatialCue(Cue(cue.into(), 1.), feet));
}

pub(super) fn destroy(commands: &mut Commands, entity: Entity, obj: &mut Object, center: Vec2) {
    retire(obj, center);
    shatter(commands, entity, center);
}

// A despawned trap has no active components for the save system to read.
pub(super) fn retire(obj: &mut Object, center: Vec2) {
    obj.hp = 0.;
    obj.broken = true;
    obj.interactive = false;
    obj.center = center.into();
}

fn shatter(commands: &mut Commands, entity: Entity, _center: Vec2) {
    #[cfg(feature = "client")]
    commands.write_message(crate::creature::view::Metal(_center));
    commands.entity(entity).despawn();
}

pub(super) fn spike_unsupported(room: &Room, center: Vec2, side: u8) -> bool {
    let support = (center + Vec2::Y * if side == 1 { -1. } else { 1. })
        .floor()
        .as_ivec2();
    room.tile(support.x, support.y).broken
}

/// Trap.attKorp uses the unit's own fall speed, but a rising support can
/// also push a stationary rider's head into ceiling spikes (dy + osndy).
pub(crate) fn spike_damage(
    obj: &Object,
    feet: Vec2,
    height: f32,
    speed_y: f32,
    carried_up: bool,
    mass: f32,
    level: f32,
) -> Option<f32> {
    if obj.kind != Kind::Spikes || !obj.enabled || obj.broken {
        return None;
    }
    let hazard = obj.hazard.as_ref()?;
    let velocity = speed_y / SPEED_UNIT;
    let (y, scale) = match hazard.side {
        1 if velocity < -8. => (feet.y, -velocity / 20.),
        2 if velocity > 0. || carried_up => (feet.y + height, 1.),
        _ => return None,
    };
    let d = (vec2(feet.x, y) - Vec2::from(obj.center)).abs();
    d.cmple(Vec2::from(obj.size) * 0.5)
        .all()
        .then_some(mass * scale * hazard.damage * (1. + level * 0.1))
}

#[test]
#[ignore = "requires compiled spike placements"]
fn spikes_scale_with_location_and_only_the_ceiling_counts_a_rising_support() {
    let region = crate::content::test_land("surf");
    let spike = |side| {
        region
            .rooms
            .values()
            .flat_map(|room| &room.objects)
            .find(|obj| {
                obj.enabled
                    && obj.kind == Kind::Spikes
                    && obj.hazard.as_ref().is_some_and(|h| h.side == side)
            })
            .unwrap()
    };
    let floor = spike(1);
    let land = |v: f32| {
        spike_damage(
            floor,
            floor.center.into(),
            2.,
            -v * SPEED_UNIT,
            false,
            1.,
            10.,
        )
    };
    assert_eq!(land(8.), None);
    assert_eq!(land(10.), Some(50.));
    let ceiling = spike(2);
    let feet = Vec2::from(ceiling.center) - Vec2::Y * 2.;
    let ride = |height, up| spike_damage(ceiling, feet, height, 0., up, 1., 10.);
    assert_eq!(ride(2., false), None);
    assert_eq!(ride(2., true), Some(30.));
    assert_eq!(ride(1., true), None);
}

// UnitPlayer.lookInvis supplies its own perception instead of weapon vision.
pub(crate) fn discover(room: &Room, actor: &Player, target: Vec2, visibility: f32) -> bool {
    sats::look(
        room,
        actor,
        target,
        visibility * room.sight.range / TILE,
        Some(REACH),
    )
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Feedback<'w, 's> {
    pub(super) commands: Commands<'w, 's>,
    numbers: MessageWriter<'w, CombatNumber>,
    pub(super) catalog: Res<'w, Catalog>,
    pub(super) data: Res<'w, crate::pip_data::PipData>,
    pub(super) story: Res<'w, StoryState>,
}

// Mine.control beeps as the countdown passes 13, 8, 3... Once per
// crossing, including a partial step just after the charge is armed.
pub(super) fn advance_fuse(left: &mut f32, frames: f32) -> bool {
    let before = left.ceil() as i32;
    *left = (*left - frames).max(0.);
    let after = left.ceil() as i32;
    (after + 1..=before).any(|frame| frame % 5 == 3)
}

impl Clock {
    // Location.reactivate calls Mine.setNull on entry. The previous room
    // keeps scanning until then, with the same fuse and Light Step count.
    pub(super) fn for_return(mut self) -> Self {
        self.mine.reenter(0.);
        self
    }

    #[cfg(feature = "client")]
    pub(crate) fn animation_frame(&self) -> u32 {
        self.animation as u32
    }

    fn advance(&mut self, frames: f32, duration: f32) -> (bool, bool) {
        let mut left = duration - self.animation;
        let cue = advance_fuse(&mut left, frames);
        self.animation = duration - left;
        (cue, left == 0.)
    }

    /// An inactive room keeps the last physical pose and HP on its object.
    /// An unarmed mine can still be destroyed by another charge.
    pub(in crate::play) fn step_offscreen(
        &mut self,
        room: &mut Room,
        index: usize,
        spec: &TossSpec,
        frames: f32,
        near: impl FnOnce(&Room, &mut proximity::Scan) -> bool,
        sound: &mut impl FnMut(&str, f32),
    ) -> Option<burst::Burst> {
        let obj = &room.objects[index];
        if obj.kind != Kind::Mine || obj.broken || !obj.enabled || !obj.spawns_entity() {
            return None;
        }
        let body = (Vec2::from(obj.center), Health(obj.hp));
        let sense = |room: &Room, sensor: &mut proximity::Sensor, feet, faction| {
            sensor
                .check_with(frames, spec, feet, faction, false, |scan| {
                    near(room, scan).then_some(proximity::Trip::Other)
                })
                .is_some()
        };
        self.step_mine(room, index, spec, body, frames, sense, sound)
    }

    // Keep Bevy's change detection lazy: a scan alone does not modify the room.
    fn step_mine(
        &mut self,
        mut room: impl std::ops::DerefMut<Target = Room>,
        index: usize,
        spec: &TossSpec,
        (center, health): (Vec2, Health),
        frames: f32,
        sense: impl FnOnce(&Room, &mut proximity::Sensor, Vec2, i32) -> bool,
        sound: &mut impl FnMut(&str, f32),
    ) -> Option<burst::Burst> {
        let obj = &room.objects[index];
        let feet = center - Vec2::Y * obj.size[1] * 0.5;
        if health.alive() && !obj.opened {
            if sense(&room, &mut self.mine, feet, obj.mine_faction()) {
                room.objects[index].arm_countdown();
            }
            // Mine.activate changes state. The fuse starts on the next tick.
            return None;
        }
        let hazard = obj.hazard.as_ref().expect("compiled mine hazard");
        if health.alive() {
            let (cue, finished) = self.advance(frames, hazard.delay);
            if cue && !spec.warning.is_empty() {
                sound(&spec.warning, 1.);
            }
            if !finished {
                return None;
            }
        }
        let mut effects = strike::HitEffects::plain();
        effects.periodic = Some(Periodic::Discharge);
        // Keep the per-mine roll across visits and checkpoint restores.
        let seed = u64::from(crc32fast::hash(obj.code.as_bytes()));
        let roll = fastrand::Rng::with_seed(seed).f32();
        let blast = burst::Burst {
            area: spec.area,
            repeat: false,
            visual: burst::BlastFx::thrown(spec),
            attached: None,
            center: proximity::blast_center(feet),
            radius: hazard.radius,
            damage: proximity::mine_damage(hazard.damage, obj.encounter_level(), roll),
            knock: spec.knock,
            force: spec.force,
            kind: hazard.damage_type,
            effects,
        };
        // Retire the source before propagating the blast to adjacent mines.
        room.objects[index].retire_mine(center);
        Some(blast)
    }
}

impl Object {
    /// A spent mine has no more contact or blast events. A live mine at
    /// zero HP, in contrast, is waiting for its first detonation.
    pub(super) fn retire_mine(&mut self, center: Vec2) {
        debug_assert_eq!(self.kind, Kind::Mine);
        retire(self, center);
        self.arm_countdown();
        self.enabled = false;
        self.sign = false;
    }

    pub(super) fn arm_countdown(&mut self) {
        self.opened = true;
        self.revealed = true;
        self.interactive = false;
        if let Some(trap) = &mut self.trap {
            trap.level = 0;
        }
    }
}

type MineBody<'a> = (Entity, &'a Prop, &'a Position, &'a mut Clock, &'a Health);

/// Disarming retires the object without damage. A lethal hit bypasses the
/// proximity countdown. Both deployed and authored mines use the same blast.
pub(super) fn animate(
    time: Res<Time<Fixed>>,
    mut room: ResMut<Room>,
    mut players: Query<(&PlayerId, &mut Player, &mut Vitals, &mut Focus)>,
    residents: devices::Residents,
    (story, data): (Res<StoryState>, Res<crate::pip_data::PipData>),
    mut mines: Query<MineBody>,
    (mut commands, mut cues, mut effects): (
        Commands,
        MessageWriter<SpatialCue>,
        MessageWriter<burst::Burst>,
    ),
) {
    if mines.is_empty() {
        return;
    }
    let mut players = players.iter_mut().collect::<smallvec::SmallVec<[_; 2]>>();
    let frames = time.delta_secs() * REFERENCE_HZ;
    for (entity, prop, pos, mut clock, health) in &mut mines {
        let obj = &room.objects[prop.0];
        if obj.kind != Kind::Mine {
            continue;
        }
        if obj.broken || !obj.enabled {
            if obj.broken {
                commands
                    .entity(entity)
                    .remove::<(Falling, RigidBody, Collider, Health)>();
            }
            continue;
        }
        let spec = &data.toss[&obj.id];
        let Some(blast) = clock.step_mine(
            room.reborrow(),
            prop.0,
            spec,
            (pos.0, *health),
            frames,
            |room, sensor, feet, faction| {
                let Some(trip) = sensor.check(
                    frames,
                    (room, &residents),
                    spec,
                    feet,
                    faction,
                    players.iter().any(|(.., f)| f.carried == Some(entity)),
                    players
                        .iter()
                        .filter(|(id, ..)| !story.controls(**id))
                        .map(|(id, actor, stats, _)| (**id, &**actor, &**stats)),
                ) else {
                    return false;
                };
                // Only a proximity trip binds the player to the mine's pin.
                for (id, actor, stats, focus) in &mut players {
                    if trip == proximity::Trip::Player(**id) && room.objects[prop.0].id == "zebmine"
                    {
                        stats.bind_chain(&data, actor, feet);
                    }
                    focus.end_interaction(entity);
                }
                true
            },
            &mut |key, volume| sound_at(&mut cues, pos.0, key, volume),
        ) else {
            continue;
        };
        blast.emit(spec.pulses, &mut commands, &mut effects);
        for (.., focus) in &mut players {
            focus.forget(entity);
        }
        commands
            .entity(entity)
            .remove::<(Falling, RigidBody, Collider, Health)>();
    }
}

#[test]
fn hazard_animation_reaches_the_authored_burst_once() {
    let mut clock = Clock::default();
    let mut cues = 0;
    let frames = REFERENCE_HZ / crate::SIMULATION_HZ as f32;
    for i in 1..=crate::SIMULATION_HZ / 2 {
        let (cue, done) = clock.advance(frames, 15.);
        cues += usize::from(cue);
        assert_eq!(done, i == crate::SIMULATION_HZ / 2);
    }
    assert_eq!(cues, 3);
}

#[test]
fn rearmed_jaws_spare_allies_and_exchange_momentum_on_both_axes() {
    let mut target = vec2(4., -2.);
    let mut jaws = Jaws {
        center: Vec2::ZERO,
        kind: 14,
        velocity: Vec2::ZERO,
        size: Vec2::ONE,
        rearmed: false,
        mass: 0.3,
        damage: 24.,
    };
    assert!(jaws.overlaps((Vec2::X, Vec2::ONE)));
    assert!(jaws.catches(proximity::PLAYER, 2));
    jaws.rearmed = true;
    assert!(!jaws.catches(proximity::PLAYER, 2));
    assert!(!jaws.catches(0, 2));
    assert!(!jaws.catches(2, 1));
    assert!(jaws.catches(2, 2));
    assert!(!jaws.overlaps((Vec2::X * 1.01, Vec2::ONE)));
    let raw = jaws.snap(&mut target, 0.3, 1.);
    assert!((24. * 0.8..=24. * 1.2).contains(&raw));
    assert!(target.abs_diff_eq(Vec2::ZERO, 1e-5));
    assert!(jaws.velocity.abs_diff_eq(vec2(2.2, -1.1), 1e-5));
}

#[test]
fn mine_ignition_keeps_the_grip_and_return_preserves_the_fuse() {
    let mine = Entity::PLACEHOLDER;
    let mut focus = Focus {
        selected: Some(mine),
        can_use: true,
        can_lift: true,
        carried: Some(mine),
        ..default()
    };
    focus.end_interaction(mine);
    assert!(!focus.can_use && focus.can_lift);
    assert_eq!(focus.carried, Some(mine));
    let mut clock = Clock::default();
    assert!(!clock.advance(10., 15.).1);
    let mut clock = clock.for_return();
    assert!(!clock.advance(4., 15.).1);
    assert!(clock.advance(1., 15.).1);
    focus.forget(mine);
    assert!(focus.carried.is_none() && focus.selected.is_none());
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled mines and throw definitions"]
fn a_departed_mine_finishes_its_fuse_or_chains_once_from_a_lethal_hit() {
    let game = crate::content::test_game();
    let region: crate::room::Region = game.decode("region").unwrap();
    let data = &crate::content::PIP;
    let mut mine = region
        .encounters
        .into_values()
        .find(|o| o.kind == Kind::Mine && data.toss[&o.id].sensor > 0.)
        .unwrap();
    mine.hazard.as_mut().unwrap().delay = 15.;
    mine.center = [6., 3.];
    mine.opened = false;
    let spec = &data.toss[&mine.id];
    let mut clock = Clock::default();
    let mut zebra = mine.clone();
    zebra.hazard.as_mut().unwrap().damage_type = 4;
    zebra.hp = 0.;
    let mut room = Room::test_grid(8, 6);
    room.objects = vec![mine.clone(), mine, zebra];
    let step = |clock: &mut Clock, room: &mut Room, index, frames| {
        clock.step_offscreen(room, index, spec, frames, |_, _| true, &mut |_, _| {})
    };
    // The scan can arm a mine but cannot also spend its fuse on this tick.
    assert!(step(&mut clock, &mut room, 0, 60.).is_none());
    assert!(room.objects[0].opened);
    let blast = Clock::default()
        .step_offscreen(
            &mut room,
            2,
            &data.toss["zebmine"],
            1.,
            |_, _| false,
            &mut |_, _| {},
        )
        .unwrap();
    let (fx, reach) = blast.feedback(&crate::creature::tests::arena(), &mut |cue, _| {
        assert_eq!(cue, "expl_e")
    });
    let fx = fx.unwrap();
    assert!(fx.visual == TrapVisual::Flash);
    assert_eq!((fx.shake, reach), (25., 1500.));
    assert!(step(&mut clock, &mut room, 0, 14.).is_none());
    let blast = step(&mut clock, &mut room, 0, 1.).unwrap();
    assert_eq!(
        blast.center,
        proximity::blast_center(vec2(6., 3. - room.objects[0].size[1] * 0.5))
    );
    let mut next = Clock::default();
    let chained = &mut room.objects[1];
    // Poison cannot chain a charge. A fatal explosion can, even before
    // the second mine's own sensor has woken up.
    let stats = Vitals::new(data.physiology);
    let creatures = CreatureData::default();
    let hit = |kind| {
        let blast = burst::Burst {
            damage: (chained.hp + chained.passive_skin()) * 2.,
            kind,
            ..blast
        };
        let effects = blast.hit_effects();
        let attack =
            strike::Attack::against((chained, chained.hp), kind, effects, data, &creatures)
                .unwrap();
        attack
            .roll(
                (blast.damage * effects.blast_scale(1.), Vec2::ZERO),
                None,
                None,
                Some(&stats),
            )
            .map_or(0., |hit| hit.amount)
    };
    assert_eq!(hit(7), 0.);
    assert!(!blast.hit_effects().credits_player());
    chained.hp = (chained.hp - hit(4)).max(0.);
    let instant = step(&mut next, &mut room, 1, 1.).unwrap();
    assert_eq!(blast.damage, instant.damage);
    for index in 0..2 {
        let obj = &room.objects[index];
        assert!(obj.broken && !obj.enabled && !obj.interactive && obj.hp == 0.);
        assert!(step(&mut clock, &mut room, index, 1.).is_none());
    }
}

pub(crate) struct Jaws {
    pub(crate) center: Vec2,
    pub(crate) kind: u8,
    velocity: Vec2,
    size: Vec2,
    rearmed: bool,
    mass: f32,
    damage: f32,
}

impl Jaws {
    pub(super) fn new(obj: &Object, center: Vec2, velocity: Vec2) -> Self {
        let hazard = obj.hazard.as_ref().unwrap();
        Self {
            center,
            kind: hazard.damage_type,
            velocity,
            size: obj.size.into(),
            rearmed: obj.rearmed,
            mass: obj.mass,
            damage: obj.contact_damage(hazard.damage),
        }
    }

    fn overlaps(&self, (at, size): (Vec2, Vec2)) -> bool {
        (self.center - at)
            .abs()
            .cmple((self.size + size) * 0.5)
            .all()
    }

    // Rearming makes the trap friendly to the player and their allies.
    fn catches(&self, faction: i32, tier: u8) -> bool {
        tier > 1 && faction != 0 && !(self.rearmed && faction == proximity::PLAYER)
    }

    // Check the standing box before looking up the species. Crouching only
    // lowers the top, so only a crouched candidate needs a second probe.
    pub(super) fn resident_at<'a>(
        &self,
        body: &Object,
        center: Vec2,
        health: Health,
        brain: &Brain,
        data: &'a CreatureData,
    ) -> Option<&'a Species> {
        if !body.enabled
            || body.broken
            || !health.alive()
            || !self.overlaps((center, body.size.into()))
            || !brain.accepts_box()
        {
            return None;
        }
        let species = data.entries.get(&body.id)?;
        let stats = &species.stats;
        (self.catches(stats.faction_for(body), stats.acttrap)
            && brain
                .low_profile(stats)
                .is_none_or(|low| self.overlaps(body.stance_bounds(center, Some(&low)))))
        .then_some(species)
    }

    // Unit.udarUnit exchanges both axes before armor is applied. The
    // 0.1 rebound belongs to mtrap.move, independently of the victim.
    pub(crate) fn snap(&mut self, speed: &mut Vec2, mass: f32, knocked: f32) -> f32 {
        let mean = (self.velocity * self.mass + *speed * mass) / (self.mass + mass);
        *speed = mean + (mean - *speed) * knocked;
        self.velocity = mean + (mean - self.velocity) * 0.1;
        self.damage * (0.8 + fastrand::f32() * 0.4)
    }

    // UnitTrap.control spends durability only on a bite, never on disarming.
    // Return the recoil for the active or parked rigid body.
    pub(super) fn close(self, obj: &mut Object, health: &mut Health) -> Vec2 {
        obj.opened = true;
        obj.revealed = true;
        health.hurt(35.);
        if !health.alive() {
            retire(obj, self.center);
        }
        self.velocity
    }
}

type HazardBody<'a> = (
    Entity,
    &'a Prop,
    &'a Position,
    &'a mut Clock,
    Option<&'a mut Health>,
    Option<&'a mut LinearVelocity>,
    Has<EnemyLift>,
);

#[derive(QueryData)]
#[query_data(mutable)]
pub(super) struct HitPlayer {
    pub id: &'static PlayerId,
    pub actor: &'static mut Player,
    pub stats: &'static mut Vitals,
    pub bag: &'static mut Inventory,
    pub focus: &'static mut Focus,
}

pub(super) fn step(
    time: Res<Time<Fixed>>,
    mut room: ResMut<Room>,
    journey: Res<Journey>,
    mut hazards: Query<HazardBody>,
    (mut residents, data): (strike::ImpactBodies<Without<Clock>>, Res<CreatureData>),
    mut players: Query<(HitPlayer, &mut Senses)>,
    mut out: Feedback,
) {
    if hazards.is_empty() {
        return;
    }
    let frames = time.delta_secs() * REFERENCE_HZ;
    let mut players = players.iter_mut().collect::<smallvec::SmallVec<[_; 2]>>();
    let mut spike_level = None;
    for (entity, prop, pos, mut clock, health, velocity, lifted) in &mut hazards {
        let index = prop.0;
        let obj = &room.objects[index];
        if let Some(delay) = clock.closing.as_mut() {
            *delay -= frames;
            if *delay <= 0. {
                shatter(&mut out.commands, entity, pos.0);
            }
            continue;
        }
        if !obj.enabled || obj.broken {
            continue;
        }
        if obj.kind == Kind::Mine {
            continue;
        }
        if obj.kind == Kind::Spikes {
            let hazard = obj.hazard.as_ref().unwrap();
            if spike_unsupported(&room, pos.0, hazard.side) {
                room.objects[index].enabled = false;
                continue;
            }
            // Self-levitation (levit) still makes contact. Only true flight
            // (isFly) bypasses spikes.
            for (player, senses) in &mut players {
                if out.story.controls(*player.id) {
                    continue;
                }
                let actor = &player.actor;
                let stats = &player.stats;
                if actor.flying() || !stats.active() || stats.trap_tier() == 0 {
                    continue;
                }
                let Some(amount) = spike_damage(
                    obj,
                    actor.feet,
                    actor.height(&room),
                    actor.velocity.y,
                    actor.riding.is_some() && actor.feet.y > actor.previous.y,
                    1.,
                    *spike_level.get_or_insert_with(|| journey.room_difficulty(&room, &out.data)),
                ) else {
                    continue;
                };
                if senses.take_contact() {
                    out.hurt(
                        &time,
                        &room,
                        player,
                        health::DirectHit::new(amount, hazard.damage_type),
                        None,
                    );
                }
            }
            continue;
        }
        if obj.opened || lifted || players.iter().any(|(p, _)| p.focus.carried == Some(entity)) {
            continue;
        }
        let (Some(mut health), Some(mut velocity)) = (health, velocity) else {
            continue;
        };
        let mut jaws = Jaws::new(obj, pos.0, velocity.0);
        // Location.addPlayer appends the player after the room's residents.
        // Use placement order for ties so an overlap only bites one body.
        let resident = residents
            .iter()
            .filter_map(|unit| {
                let body = &room.objects[unit.prop.0];
                let species =
                    jaws.resident_at(body, unit.position.0, *unit.health, unit.brain, &data)?;
                Some((unit.prop.0, unit.entity, species))
            })
            .min_by_key(|(index, ..)| *index);
        if let Some((_, entity, species)) = resident {
            let mut unit = residents.get_mut(entity).unwrap();
            unit.at(unit.position.0, &room, species, (&out.data, &out.catalog))
                .caught(&mut out.commands, time.elapsed_secs_f64(), &mut jaws);
        } else {
            let Some((player, senses)) = players
                .iter_mut()
                .filter(|(p, senses)| {
                    !out.story.controls(*p.id)
                        && p.stats.active()
                        && senses.accepts_box()
                        && jaws.overlaps(p.actor.bounds(&room))
                        && jaws.catches(proximity::PLAYER, p.stats.trap_tier())
                })
                .min_by_key(|(p, _)| proximity::priority(*p.id, &p.actor, pos.0))
            else {
                continue;
            };
            senses.take_contact();
            let middle = player.actor.center(&room);
            let knocked = player.actor.exertion.knocked;
            let raw = jaws.snap(&mut player.actor.velocity, Player::MASS, knocked);
            out.hurt(
                &time,
                &room,
                player,
                health::DirectHit::new(raw, jaws.kind),
                Some((middle + pos.0) * 0.5),
            );
            let cue = Cue(format!("fang_hit{}", fastrand::u8(1..=3)), 1.);
            out.commands
                .write_message(SpatialCue(cue, player.actor.feet));
        }
        let obj = &mut room.objects[index];
        velocity.0 = jaws.close(obj, &mut health);
        let feet = pos.0 - Vec2::Y * obj.size[1] * 0.5;
        update_jaws(entity, obj, feet, &mut out.commands);
        // Save the result immediately. Only the metal burst waits for frame 4.
        if obj.broken {
            for (player, _) in &mut players {
                player.focus.forget(entity);
            }
            clock.closing = Some(3.);
            out.commands
                .entity(entity)
                .remove::<(Falling, RigidBody, Collider)>();
        }
    }
}

impl Feedback<'_, '_> {
    pub(super) fn protection(&self, id: PlayerId, bag: &Inventory) -> health::Protection<'_> {
        health::Protection::equipped(bag, &self.catalog, &self.data).during(&self.story, id)
    }

    pub(super) fn hurt(
        &mut self,
        time: &Time<Fixed>,
        room: &Room,
        target: &mut HitPlayerItem<'_, '_>,
        hit: health::DirectHit,
        _contact: Option<Vec2>,
    ) -> health::Wound {
        if room.protects_player() {
            return health::Wound::Blocked;
        }
        let HitPlayerItem {
            id,
            actor,
            stats,
            bag,
            focus,
        } = target;
        let middle = actor.center(room);
        let wound = self
            .protection(**id, bag)
            .hit(actor, stats, hit, bag, focus);
        let amount = wound.amount();
        self.numbers.write(CombatNumber {
            kind: hit.number(**id),
            center: middle,
            amount,
            time: time.elapsed_secs_f64(),
        });
        #[cfg(feature = "client")]
        {
            self.commands
                .write_message(crate::creature::HitFx::Contact {
                    body: crate::creature::HitFx::body(actor, stats, room),
                    contact: _contact,
                    scale: crate::creature::HitFx::contact_scale(hit.raw),
                    wound: crate::creature::WoundFx::direct(hit, amount),
                });
        }
        wound
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled snare and resident profiles"]
fn snare_bites_the_first_placed_resident_and_delays_only_the_fragments() {
    let (mut world, _, later, at) = strike::mortal_target();
    let region: crate::room::Region = crate::content::test_game().decode("region").unwrap();
    let mut enemy = region.encounters["raider9"].clone();
    enemy.enabled = true;
    let mut trap = region.encounters["mtrap"].clone();
    trap.enabled = true;
    world.resource_mut::<Room>().objects = vec![enemy.clone(), enemy, trap];
    // The last resident in placement order has the first ECS slot.
    world.entity_mut(later).insert((Prop(1), Health(200.)));
    let first = world
        .spawn((Prop(0), Position(at), Health(200.), Brain::default()))
        .id();
    let player = world
        .query_filtered::<Entity, With<Player>>()
        .single(&world)
        .unwrap();
    world.entity_mut(player).insert(Player::new(at));
    let snare = world
        .spawn((
            Prop(2),
            Position(at),
            Clock::default(),
            Health(35.),
            LinearVelocity::default(),
        ))
        .id();
    world.init_resource::<StoryState>();
    world.init_resource::<Messages<crate::creature::HitFx>>();
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs(1) / crate::SIMULATION_HZ);
    let mut schedule = Schedule::default();
    schedule.add_systems(step);
    schedule.run(&mut world);
    assert!(!world.get::<Brain>(first).unwrap().accepts_box());
    assert!(world.get::<Brain>(later).unwrap().accepts_box());
    assert!(world.get::<Senses>(player).unwrap().accepts_box());
    let trap = &world.resource::<Room>().objects[2];
    assert!(trap.broken && trap.revealed && trap.opened && !trap.interactive);
    assert_eq!(trap.center, at.to_array());
    let delay = (3. * crate::SIMULATION_HZ as f32 / REFERENCE_HZ).ceil() as u32;
    for _ in 1..delay {
        schedule.run(&mut world);
    }
    assert!(world.get_entity(snare).is_ok());
    schedule.run(&mut world);
    assert!(world.get_entity(snare).is_err());
    assert_eq!(
        world
            .resource::<Messages<crate::creature::view::Metal>>()
            .len(),
        1
    );
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled trap defenses and a combat target"]
fn a_late_snare_can_survive_closing_and_resists_heat_before_armor() {
    let region: crate::room::Region = crate::content::test_game().decode("region").unwrap();
    let mut late = region.encounters["mtrap"].clone();
    let base = late.hp;
    late.initialize_unit(Some(40.));
    let level = late.encounter_level();
    assert_eq!(late.hp, base * (1. + level * 0.11));
    assert!(late.hp > 35., "a high-level snare survives its first bite");
    assert_eq!(late.contact_damage(24.), 24. * (1. + level * 0.07));
    let skin = late.threshold * (1. + level * 0.05);
    let hp = late.hp;
    let (mut world, mut hits, target, at) = strike::mortal_target();
    late.center = at.to_array();
    world.resource_mut::<Room>().objects[0] = late;
    world
        .entity_mut(target)
        .remove::<crate::creature::Brain>()
        .insert((Health(hp), Clock::default()));
    for (kind, raw, expected) in [(8, 500., hp), (3, 100., hp), (9, (skin + 4.) * 4., hp - 4.)] {
        Periodic::Discharge.damage(&mut world.commands(), target, at, raw, kind);
        world.flush();
        hits.run(&mut world);
        assert!((world.get::<Health>(target).unwrap().0 - expected).abs() < 1e-4);
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled surface room"]
fn hazard_entry_reveals_an_unobstructed_snare_before_first_contact() {
    use bevy::ecs::system::RunSystemOnce;
    let pip = &crate::content::PIP;
    let region = crate::content::test_land("surf");
    let (room, index) = region
        .rooms
        .into_values()
        .find_map(|room| {
            let index = room
                .objects
                .iter()
                .position(|o| o.kind == Kind::Snare && o.enabled && !o.revealed)?;
            Some((room, index))
        })
        .unwrap();
    let trap = &room.objects[index];
    let center = Vec2::from(trap.center);
    let feet = center - vec2(1., trap.size[1] * 0.5);
    let mut actor = Player::new(feet);
    actor.facing = 1;
    let mut world = World::new();
    world.spawn((actor, Vitals::new(pip.physiology)));
    world.spawn((Prop(index), Position(center), Clock::default()));
    world.insert_resource(room);
    world.run_system_once(reveal).unwrap();
    assert!(world.resource::<Room>().objects[index].revealed);
}
