//! A timer may release another group before the previous group dies.
//! The live inhabitants of all released waves share one victory condition.
use super::*;
use crate::room::{
    Object,
    expedition::{Trial, Wave, WaveClock},
};

impl WaveClock {
    fn start() -> Self {
        Self {
            next: 0,
            remaining: 90.,
        }
    }

    // Probation.step decrements first, then creates the wave on frame 1.
    // Keep the fractional overrun when crossing a boundary at 128 Hz.
    fn advance(&mut self, waves: &[Wave], dt: f32) -> (Option<usize>, Option<u16>) {
        let before = ((self.remaining - 1.) / REFERENCE_HZ).ceil();
        self.remaining -= dt;
        if self.remaining > 1. {
            let now = ((self.remaining - 1.) / REFERENCE_HZ).ceil();
            return (None, (now < before).then_some(now as u16));
        }
        let index = self.next;
        self.next += 1;
        let delay = waves[index].seconds;
        self.remaining = delay.map_or(0., |s| f32::from(s) * REFERENCE_HZ + self.remaining - 1.);
        (Some(index), delay.is_none().then_some(0))
    }
}

pub fn begin(room: &mut Room) {
    let Some(trial) = &mut room.trial else { return };
    if trial.waves.is_empty() || trial.wave_clock.is_some() || trial.closed {
        return;
    }
    trial.wave_clock = Some(WaveClock::start());
    activate(room);
}

/// Resident indices also belong to dormant bodies, script triggers and
/// inter-room transfers. Only a trailing run of wave slots can be removed.
pub fn reset(room: &mut Room) {
    let interrupted = room
        .trial
        .as_mut()
        .is_some_and(|trial| trial.wave_clock.take().is_some());
    while room.objects.last().is_some_and(Object::in_wave) {
        room.objects.pop();
    }
    for obj in &mut room.objects {
        if obj.in_wave() {
            obj.enabled = false;
            obj.hp = 0.;
        } else if interrupted && obj.kind == Kind::Backtrack && obj.uid == "begin" {
            obj.enabled = true;
            obj.interactive = true;
        }
    }
}

impl Room {
    /// A summoner can replace its own dead child. Otherwise prefer a
    /// vacant slot from a previous visit over extending the room.
    pub(crate) fn insert_wave_member(&mut self, obj: Object, replace: Option<usize>) -> usize {
        debug_assert!(obj.in_wave());
        let vacant = || {
            self.objects
                .iter()
                .position(|o| !o.enabled && o.hp == 0. && o.in_wave())
        };
        let index = replace.or_else(vacant);
        debug_assert!(index.is_none_or(|i| self.objects[i].in_wave()));
        self.install_spawn(obj, index)
    }
}

pub fn counting(room: Res<Room>) -> bool {
    room.trial.as_ref().is_some_and(|trial| {
        trial
            .wave_clock
            .as_ref()
            .is_some_and(|clock| clock.next < trial.waves.len() && clock.remaining > 0.)
    })
}

pub fn tick(
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    mut room: ResMut<Room>,
    journey: Res<Journey>,
    data: Res<PipData>,
    mut rolls: ResMut<LootRolls>,
    mut story: ResMut<StoryState>,
) {
    let trial = room.trial.as_mut().unwrap();
    let clock = trial.wave_clock.as_mut().unwrap();
    let (wave, message) = clock.advance(&trial.waves, time.delta_secs() * REFERENCE_HZ);
    if let Some(seconds) = message {
        story.countdown(seconds);
    }
    if let Some(index) = wave {
        let difficulty = journey.room_difficulty(&room, &data);
        release(
            &mut commands,
            &mut room,
            &journey,
            index,
            difficulty,
            &mut rolls.rng(),
        );
    }
}

fn release(
    commands: &mut Commands,
    room: &mut Room,
    journey: &Journey,
    index: usize,
    difficulty: f32,
    rng: &mut fastrand::Rng,
) {
    // Location.waveSpawn restarts at the first authored marker each round.
    // Only the overflow chooses random gates, independently of signal quotas.
    let gates: Vec<_> = room
        .objects
        .iter()
        .filter(|o| o.kind == Kind::EnemySpawn)
        .map(|o| Vec2::from(o.center))
        .collect();
    let wave = &room.trial.as_ref().unwrap().waves[index];
    let mut arrivals = Vec::with_capacity(wave.members.len());
    for (slot, member) in wave.members.iter().enumerate() {
        let gate = gates
            .get(slot)
            .copied()
            .unwrap_or_else(|| gates[rng.usize(..gates.len())]);
        let id = member.roll(difficulty, rng);
        let mut obj = journey.land.region.encounters[id.as_ref()].clone();
        obj.code = format!("wave/{index}/{slot}");
        obj.summoned = true;
        let actor = obj.actor.as_mut().unwrap();
        actor.wave = Some(crate::room::WaveOrigin::Trial);
        actor.hero = member.hero;
        room.prepare_arrival(&mut obj, difficulty);
        obj.actor.as_mut().unwrap().choose_gear(rng);
        let center = room.resident_center(gate + Vec2::Y * obj.size[1] * 0.5, obj.size.into());
        obj.center = center.into();
        arrivals.push(obj);
    }
    let seed = (u64::from(crc32fast::hash(room.name.as_bytes())) << 32) | index as u64;
    crate::room::population::name_elites(&mut arrivals, seed);
    for obj in arrivals {
        let pos = Position(obj.center.into());
        let health = Health(obj.hp);
        commands.spawn((
            Prop(room.insert_wave_member(obj, None)),
            pos,
            health,
            crate::creature::Emergence::default(),
        ));
    }
}

pub(super) fn cleared(
    trial: &mut Trial,
    objects: &[Object],
    index: usize,
    props: &interaction::Props,
) -> bool {
    let Some(clock) = &mut trial.wave_clock else {
        return false;
    };
    if !objects[index].in_wave()
        || props.iter().any(|(_, body, _)| {
            body.health.is_some_and(Health::alive) && objects[body.prop.0].in_wave()
        })
    {
        return false;
    }
    if clock.next < trial.waves.len() {
        // checkWave replaces even a shorter pending timeout with the rest.
        clock.remaining = 300.;
        return false;
    }
    trial.wave_clock = None;
    true
}

#[test]
fn wave_countdown_crosses_reference_boundaries_at_128_hz() {
    let waves = [
        Wave {
            seconds: Some(15),
            members: vec![],
        },
        Wave {
            seconds: None,
            members: vec![],
        },
    ];
    let mut clock = WaveClock::start();
    let mut prompts = Vec::new();
    let mut released = Vec::new();
    for tick in 1u32..=18 * 128 {
        let (next, seconds) = clock.advance(&waves, REFERENCE_HZ / 128.);
        prompts.extend(seconds);
        if let Some(index) = next {
            released.push((index, tick));
            if clock.next == waves.len() {
                break;
            }
        }
    }
    let tick = |frames: u32| (frames * 128).div_ceil(30);
    assert_eq!(released, [(0, tick(89)), (1, tick(89 + 449))]);
    assert_eq!(
        prompts,
        [2, 1].into_iter().chain((0..15).rev()).collect::<Vec<_>>()
    );
}

#[test]
#[ignore = "requires compiled expedition libraries"]
fn wave_trials_wait_for_earlier_survivors_and_unlock_once() {
    use bevy::ecs::system::RunSystemOnce;

    let game = crate::content::test_game();
    let id = "w_robots";
    let book = &crate::content::LIBRARIES["random_stable"];
    let mut room = book
        .templates
        .iter()
        .find(|t| t.name == id)
        .unwrap()
        .room
        .clone();
    let mut journey = Journey::default();
    journey.land.region.encounters = book.encounters.clone();
    prepare(&mut room, &journey.campaign.read().triggers);
    let door = room.objects.iter().position(|o| o.uid == "begin").unwrap();
    let first = room.objects.len();
    let mut world = trial_world(game, room, journey);
    world.run_system_once(shutter_sounds).unwrap();
    assert!(world.resource::<Messages<SpatialCue>>().is_empty());
    let mut room = world.remove_resource::<Room>().unwrap();
    let journey = world.remove_resource::<Journey>().unwrap();
    begin(&mut room);
    assert!(!room.objects[door].enabled);
    let mut rng = fastrand::Rng::with_seed(17);
    let next = |room: &mut Room, world: &mut World, journey: &Journey, rng: &mut fastrand::Rng| {
        let trial = room.trial.as_mut().unwrap();
        let clock = trial.wave_clock.as_mut().unwrap();
        let (index, _) = clock.advance(&trial.waves, clock.remaining - 1.);
        release(
            &mut world.commands(),
            room,
            journey,
            index.unwrap(),
            12.,
            rng,
        );
        world.flush();
    };
    next(&mut room, &mut world, &journey, &mut rng);
    world.insert_resource(room);
    world.insert_resource(journey);
    world.run_system_once(shutter_sounds).unwrap();
    world.run_system_once(shutter_sounds).unwrap();
    let sounds = world.resource::<Messages<SpatialCue>>();
    assert_eq!(sounds.len(), 1);
    assert_eq!(
        sounds.iter_current_update_messages().next().unwrap().0.0,
        "metal_door_close"
    );
    world.resource_mut::<Messages<SpatialCue>>().clear();
    defeat(&mut world, first, |i| i >= first);
    let mut room = world.remove_resource::<Room>().unwrap();
    let journey = world.remove_resource::<Journey>().unwrap();
    // Repeated presses do not replace the ten-second rest.
    begin(&mut room);
    let clock = room.trial.as_ref().unwrap().wave_clock.as_ref().unwrap();
    assert_eq!((clock.next, clock.remaining), (1, 300.));
    let second = room.objects.len();
    for _ in 1..4 {
        next(&mut room, &mut world, &journey, &mut rng);
    }
    // Prefer a surviving turret to exercise non-Creature combatants too.
    let survivor = (second..room.objects.len())
        .find(|&i| room.objects[i].is_turret())
        .unwrap_or(second);
    let last = room.objects.len() - 1;
    world.insert_resource(room);
    world.insert_resource(journey);
    defeat(&mut world, last, |i| i >= second && i != survivor);
    assert!(!world.resource::<Room>().objects[door].enabled);
    defeat(&mut world, survivor, |i| i == survivor);
    assert!(
        world
            .resource::<Journey>()
            .campaign
            .read()
            .triggers
            .contains(&format!("prob_{id}"))
    );
    assert!(world.resource::<Room>().objects[door].enabled);
    world.run_system_once(shutter_sounds).unwrap();
    world.run_system_once(shutter_sounds).unwrap();
    let sounds = world
        .resource::<Messages<SpatialCue>>()
        .iter_current_update_messages()
        .map(|SpatialCue(Cue(id, _), _)| id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(sounds, ["quest_ok", "metal_door_open"]);
}

#[test]
#[ignore = "requires compiled expedition libraries"]
fn wave_retry_reuses_slots_without_replacing_a_visitor() {
    let book = &crate::content::LIBRARIES["random_stable"];
    let mut room = book
        .templates
        .iter()
        .find(|t| t.name == "w_robots")
        .unwrap()
        .room
        .clone();
    let mut journey = Journey::default();
    journey.land.region.encounters = book.encounters.clone();
    prepare(&mut room, &journey.campaign.read().triggers);
    let mut world = World::new();
    let mut rng = fastrand::Rng::with_seed(17);
    let authored = room.objects.len();
    let mut start = |room: &mut Room| {
        begin(room);
        release(&mut world.commands(), room, &journey, 0, 12., &mut rng);
    };
    start(&mut room);
    assert!(room.objects[authored..].iter().any(Object::is_turret));
    // A later arrival can sit between two temporary waves. Its Prop and
    // all dormant references to it must survive reset and another release.
    let persistent = room.objects.len();
    let mut visitor = journey.land.region.encounters["bloodwing"].clone();
    visitor.code = "visitor".into();
    room.objects.push(visitor);
    room.objects.push(room.objects[authored].clone());
    reset(&mut room);
    assert!(
        room.objects[authored..persistent]
            .iter()
            .all(|o| !o.spawns_entity())
    );
    assert!(
        room.objects
            .iter()
            .any(|o| o.uid == "begin" && o.enabled && o.interactive)
    );
    start(&mut room);
    assert_eq!(room.objects.len(), persistent + 1);
    assert_eq!(room.objects[persistent].code, "visitor");
    assert!(
        room.objects[authored..persistent]
            .iter()
            .all(|o| o.in_wave() && o.hp > 0.)
    );
}
