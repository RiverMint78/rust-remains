//! Record once per simulation step. Only the observer owns playback channels.
//! Project nearby sounds into the listener's room before anyone crosses.
use super::*;
use crate::{
    pip_data::PipData,
    play::{
        MotorCue, RoomTransition, RoomVisit, SpatialCue, coop, platforms::Travel, ranged::Aim,
        swing::Swing,
    },
};
use avian2d::prelude::Position;
use smallvec::SmallVec;

pub(crate) fn install_room(app: &mut App) {
    app.init_resource::<Recorder>().add_systems(
        FixedLast,
        (
            crate::magazine::feedback,
            record,
            neighbours.run_if(resource_exists::<coop::Rooms>),
        )
            .chain()
            .after(crate::play::RoomEffects)
            .before(RoomTransition),
    );
}

pub(crate) fn install_client(app: &mut App) {
    speakers(app);
    app.init_resource::<Listener>()
        .add_message::<MotionEvent>()
        .add_message::<Kick>()
        .add_message::<Cue>()
        .add_message::<SpatialCue>()
        .add_message::<MotorCue>()
        .add_message::<Loaded>()
        .add_systems(
            PostUpdate,
            (score, work, platforms, streams)
                .before(pan::resolve)
                .run_if(resource_exists::<WeaponSounds>),
        );
}

#[derive(Default)]
struct Events {
    motions: Vec<MotionEvent>,
    cues: Vec<Cue>,
    spatial: Vec<SpatialCue>,
    motors: Vec<MotorCue>,
}

impl Events {
    fn clear(&mut self) {
        self.motions.clear();
        self.cues.clear();
        self.spatial.clear();
        self.motors.clear();
    }

    fn append(&mut self, step: &mut Self) {
        self.motions.append(&mut step.motions);
        self.cues.append(&mut step.cues);
        self.spatial.append(&mut step.spatial);
        self.motors.append(&mut step.motors);
    }
}

#[derive(Resource, Default)]
struct Recorder {
    visit: RoomVisit,
    listener: Option<(PlayerId, Vec2)>,
    events: Events,
    script: Option<Track>,
}

// Resolve entity-based sounds before anyone leaves. Motion and strike
// messages have other readers. Only the three audio-only queues can drain.
fn record(
    mut tape: ResMut<Recorder>,
    visit: Res<RoomVisit>,
    listener: Res<coop::Listening>,
    players: Query<(&PlayerId, &Player)>,
    mut motions: MessageReader<MotionEvent>,
    mut kicks: MessageReader<Kick>,
    mut cues: ResMut<Messages<Cue>>,
    mut spatial: ResMut<Messages<SpatialCue>>,
    mut motors: ResMut<Messages<MotorCue>>,
    mut music: MessageReader<StoryCommand>,
    mut loaded: MessageReader<Loaded>,
    mut noise: Local<Variation>,
) {
    if loaded.read().count() != 0 || tape.visit != *visit {
        tape.visit = *visit;
        tape.script = None;
    }
    for event in music.read() {
        if let StoryCommand::Music(id, plays) = event {
            tape.script = Some(Track {
                id: id.clone(),
                plays: *plays,
            });
        }
    }
    tape.listener = players
        .iter()
        .find(|(id, _)| **id == listener.0)
        .map(|(&id, player)| (id, player.feet));
    let step = &mut tape.events;
    step.clear();
    step.motions.extend(motions.read().copied());
    step.cues.extend(cues.drain());
    step.spatial.extend(spatial.drain());
    step.motors.extend(motors.drain());
    for &Kick(owner, strike) in kicks.read() {
        if let Ok((_, player)) = players.get(owner) {
            let (key, volume) = kick(strike.rear(), &mut noise);
            step.spatial
                .push(SpatialCue(Cue(key.to_owned(), volume), player.feet));
        }
    }
}

// Secondary rooms have already recorded this step. Background sounds are
// already in the listener's room, which never feeds back into this pass.
fn neighbours(
    journey: Res<Journey>,
    room: Res<crate::room::Room>,
    current: ResMut<Recorder>,
    mut rooms: ResMut<coop::Rooms>,
    mut projected: Local<Vec<SpatialCue>>,
) {
    if rooms.live.is_empty() {
        return;
    }
    let here = journey.scene.at;
    let tapes = std::iter::once((here, &*current)).chain(
        rooms
            .live
            .iter()
            .map(|(&key, world)| (key, world.resource::<Recorder>())),
    );
    let Some((at, feet)) = tapes
        .clone()
        .find_map(|(key, tape)| tape.listener.map(|(_, feet)| (key, feet)))
    else {
        return;
    };
    for (key, tape) in tapes {
        let events = &tape.events;
        if key != at
            && !(events.spatial.is_empty() && events.motors.is_empty())
            && let Some(ear) = coop::Earshot::between(&journey, Some(&room), key, (at, feet))
        {
            for SpatialCue(Cue(sample, gain), point) in &events.spatial {
                ear.play(&mut projected, *point, sample, *gain);
            }
            // Across a seam the ordinary ambient weapon loop owns the tail.
            for motor in &events.motors {
                ear.play(&mut projected, motor.position, &motor.sample, 1.);
            }
        }
    }
    if !projected.is_empty() {
        let target = if at == here {
            current.into_inner()
        } else {
            rooms
                .live
                .get_mut(&at)
                .unwrap()
                .resource_mut::<Recorder>()
                .into_inner()
        };
        target.events.spatial.append(&mut projected);
    }
}

#[derive(Default)]
struct Activity {
    players: SmallVec<[(PlayerId, bool); 2]>,
    work: Actions,
    platforms: SmallVec<[(Entity, bool, f32); 4]>,
}

fn activity(
    work: Work,
    players: Query<(&PlayerId, &Aim, &Swing)>,
    platforms: Query<(Entity, &Travel, &Position)>,
) -> Activity {
    Activity {
        players: players
            .iter()
            .map(|(&id, aim, swing)| (id, aim.preparing() || swing.spinning))
            .collect(),
        work: work.collect(),
        platforms: platforms
            .iter()
            .map(|(id, travel, pos)| (id, travel.moving(), pos.x))
            .collect(),
    }
}

#[derive(Resource)]
struct WeaponSounds(PipData);

#[derive(Resource, Default)]
pub(super) struct Listener {
    source: Option<coop::RoomId>,
    changed: bool,
    pending: Events,
    activity: Activity,
    music: String,
    plays: Option<NonZeroU16>,
    combat: bool,
    memorial: bool,
}

impl Listener {
    pub(super) fn preparing(&self, player: PlayerId) -> bool {
        self.activity.players.contains(&(player, true))
    }
}

/// A step carries one-shot sounds. Continuous channels only need the final
/// sample at presentation time, even if several simulation steps elapsed.
pub(crate) struct RoomSounds {
    source: coop::RoomId,
    events: Events,
}

pub(crate) struct AudioFrame {
    sounds: RoomSounds,
    activity: Activity,
    weapons: PipData,
    music: Option<Track>,
    combat: bool,
    memorial: bool,
}

pub(crate) fn collect(room: &mut World, listener: PlayerId) -> RoomSounds {
    let visit = *room.resource::<RoomVisit>();
    let mut tape = room.resource_mut::<Recorder>();
    let mut events = if tape.visit == visit && tape.listener.is_some_and(|(id, _)| id == listener) {
        std::mem::take(&mut tape.events)
    } else {
        Events::default()
    };
    // Includes UI and entry sounds issued after FixedLast.
    events
        .cues
        .extend(room.resource_mut::<Messages<Cue>>().drain());
    events
        .spatial
        .extend(room.resource_mut::<Messages<SpatialCue>>().drain());
    events
        .motors
        .extend(room.resource_mut::<Messages<MotorCue>>().drain());
    RoomSounds {
        source: coop::room_id(room),
        events,
    }
}

pub(crate) fn enqueue(shell: &mut World, mut sounds: RoomSounds) {
    let mut output = shell.resource_mut::<Listener>();
    if output.source != Some(sounds.source) {
        output.source = Some(sounds.source);
        output.changed = true;
        output.pending.clear();
    }
    output.pending.append(&mut sounds.events);
}

pub(crate) fn sample(room: &mut World, listener: PlayerId) -> AudioFrame {
    let sounds = collect(room, listener);
    let activity = room.run_system_cached(activity).unwrap();
    let tape = room.resource::<Recorder>();
    let journey = room.resource::<Journey>();
    let region = &room.resource::<crate::room::Room>().region;
    let fixed = room
        .resource::<crate::creature::CreatureData>()
        .fixed_music
        .contains(region);
    let combat = journey.scene.score.track(fixed);
    let memorial = room.resource::<crate::story::StoryState>().memorial;
    let music = if memorial {
        Some(Track {
            id: "harddie".into(),
            plays: Some(NonZeroU16::MIN),
        })
    } else if let Some(id) = combat {
        Some(Track {
            id: id.to_owned(),
            plays: None,
        })
    } else if tape.visit == *room.resource::<RoomVisit>()
        && let Some(track) = &tape.script
    {
        Some(Track {
            id: track.id.clone(),
            plays: track.plays,
        })
    } else {
        journey
            .land
            .region
            .music
            .get(&journey.scene.at)
            .map(|id| Track {
                id: id.clone(),
                plays: None,
            })
    };
    AudioFrame {
        sounds,
        activity,
        weapons: room.resource::<PipData>().clone(),
        music,
        combat: !memorial && combat.is_some(),
        memorial,
    }
}

pub(crate) fn listen(shell: &mut World, frame: AudioFrame) {
    enqueue(shell, frame.sounds);
    if !shell.contains_resource::<WeaponSounds>() {
        shell.insert_resource(WeaponSounds(frame.weapons));
    }
    let changed = shell.resource_scope(|shell, mut output: Mut<Listener>| {
        output.activity = frame.activity;
        output.memorial = frame.memorial;
        output.combat = frame.combat;
        output.plays = frame.music.as_ref().and_then(|track| track.plays);
        if let Some(music) = frame.music {
            output.music = music.id;
        } else {
            output.music.clone_from(&shell.resource::<Music>().0);
        }
        let events = &mut output.pending;
        shell.write_message_batch(events.motions.drain(..));
        shell.write_message_batch(events.cues.drain(..));
        shell.write_message_batch(events.spatial.drain(..));
        shell.write_message_batch(events.motors.drain(..));
        std::mem::take(&mut output.changed)
    });
    if changed {
        shell.run_system_cached(pan::disconnect).unwrap();
    }
}

fn score(output: Res<Listener>, player: MusicPlayer) {
    select_track(
        player,
        &output.music,
        output.plays,
        output.combat,
        output.memorial,
    );
}

fn work(mut output: ResMut<Listener>, stage: Stage, playing: Query<(Entity, &ActionSound)>) {
    play_work(stage, std::mem::take(&mut output.activity.work), playing);
}

fn platforms(output: Res<Listener>, stage: Stage, motors: Query<(Entity, &pan::PlatformMotor)>) {
    pan::play_platforms(stage, output.activity.platforms.iter().copied(), motors);
}

fn streams(
    output: Res<Listener>,
    stage: Stage,
    incoming: pan::Incoming,
    sounds: Res<WeaponSounds>,
) {
    pan::play_streams(
        stage,
        incoming,
        output.activity.players.iter().copied(),
        &sounds.0.weapon_loops,
        sounds.is_changed(),
        false,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::{Catalog, Role},
        pip_data::WeaponLoop,
        room::Room,
    };

    const SEAT: PlayerId = PlayerId(3);

    fn room() -> App {
        let mut app = App::new();
        app.insert_resource(Room::test_grid(10, 8))
            .insert_resource(coop::Listening(SEAT))
            .insert_resource(Catalog::fixture(&[("pin", Role::Stack)]))
            .init_resource::<RoomVisit>()
            .init_resource::<PipData>()
            .init_resource::<Journey>()
            .init_resource::<crate::creature::CreatureData>()
            .init_resource::<crate::story::StoryState>()
            .add_message::<StoryCommand>()
            .add_message::<Loaded>()
            .add_message::<MotionEvent>()
            .add_message::<Kick>()
            .add_message::<Cue>()
            .add_message::<SpatialCue>()
            .add_message::<MotorCue>();
        install_room(&mut app);
        app.world_mut().spawn((SEAT, Player::new(Vec2::ONE)));
        app
    }

    fn shell() -> App {
        let mut app = App::new();
        app.insert_resource(Music(String::new()))
            .init_resource::<Listener>()
            .init_resource::<Time<Real>>()
            .add_message::<MotionEvent>()
            .add_message::<Cue>()
            .add_message::<SpatialCue>()
            .add_message::<MotorCue>()
            .add_message::<Loaded>();
        app
    }

    #[test]
    fn occupied_neighbours_share_spatial_sounds_in_both_directions_but_keep_ui_local() {
        let mut primary = room();
        let mut guest = room();
        let main = primary.world_mut();
        let other = guest.world_mut();
        let next = [1, 0, 0];
        *main.query::<&mut PlayerId>().single_mut(main).unwrap() = PlayerId::HOST;
        other.resource_mut::<Journey>().scene.at = next;
        let mut map = main.resource_mut::<Journey>();
        map.land
            .region
            .rooms
            .insert(next, other.resource::<Room>().clone());
        map.set_occupied(next, true);
        main.get_resource_or_init::<coop::Rooms>()
            .live
            .insert(next, std::mem::take(other));
        for (seat, x) in [(PlayerId::HOST, 11.), (SEAT, -9.)] {
            let fire = |world: &mut World, owner| {
                world.insert_resource(coop::Listening(seat));
                world.write_message(SpatialCue(Cue("shot".into(), 1.), Vec2::ONE));
                world.write_message(MotorCue {
                    owner,
                    sample: "gatl_s".into(),
                    position: Vec2::ONE,
                    start_charge: Some(0.),
                });
                world.write_message(Cue("ui".into(), 1.));
            };
            fire(main, PlayerId::HOST);
            let mut rooms = main.resource_mut::<coop::Rooms>();
            let other = rooms.live.get_mut(&next).unwrap();
            fire(other, SEAT);
            other.run_schedule(FixedLast);
            main.run_schedule(FixedLast);
            let listener = if seat == PlayerId::HOST {
                &*main
            } else {
                &main.resource::<coop::Rooms>().live[&next]
            };
            let events = &listener.resource::<Recorder>().events;
            assert_eq!(events.cues.len(), 1);
            assert_eq!(events.motors.len(), 1);
            let echoes: Vec<_> = events.spatial[1..]
                .iter()
                .map(|SpatialCue(Cue(name, gain), at)| (name.as_str(), *gain, at.x))
                .collect();
            assert_eq!(echoes, [("shot", 0.5, x), ("gatl_s", 0.5, x)]);
        }
    }

    #[test]
    fn one_listener_collects_each_step_once_including_projected_neighbour_sounds() {
        let mut sim = room();
        let mut client = shell();
        let shell = client.world_mut();
        let room = sim.world_mut();
        for count in [0, 1, 4, 8, 0] {
            for _ in 0..count {
                room.run_schedule(First);
                room.write_message(MotionEvent::Water { x: 3., vy: 1. });
                room.write_message(SpatialCue(Cue("impact".into(), 0.35), vec2(-4., 2.)));
                room.run_schedule(FixedLast);
                enqueue(shell, collect(room, SEAT));
            }
            room.write_message(Cue("ui".into(), 1.));
            listen(shell, sample(room, SEAT));
            let mut spatial = shell.resource_mut::<Messages<SpatialCue>>();
            let sounds: Vec<_> = spatial
                .drain()
                .map(|SpatialCue(Cue(_, volume), pos)| (pos.x, volume))
                .collect();
            assert_eq!(sounds, vec![(-4., 0.35); count]);
            assert_eq!(
                shell
                    .resource_mut::<Messages<MotionEvent>>()
                    .drain()
                    .count(),
                count
            );
            assert_eq!(shell.resource_mut::<Messages<Cue>>().drain().count(), 1);
        }
    }

    #[test]
    fn a_world_change_or_a_new_visit_drops_pending_shots_but_keeps_the_door() {
        let mut first = room();
        let mut next = room();
        let mut client = shell();
        let shell = client.world_mut();
        let first = first.world_mut();
        let next = next.world_mut();
        // Another player is already in the destination. The arriving seat
        // cannot hear a shot made there just before the handover.
        *next.query::<&mut PlayerId>().single_mut(next).unwrap() = PlayerId::HOST;
        next.write_message(Cue("before_arrival".into(), 1.));
        next.run_schedule(FixedLast);
        next.spawn((SEAT, Player::new(Vec2::X)));
        for reuse in [false, true] {
            let room = if reuse { &mut *next } else { &mut *first };
            room.write_message(Cue("old_gun".into(), 1.));
            room.run_schedule(FixedLast);
            enqueue(shell, collect(room, SEAT));
            if reuse {
                next.resource_mut::<RoomVisit>().0 += 1;
            }
            next.write_message(Cue("door".into(), 1.));
            listen(shell, sample(next, SEAT));
            let cues: Vec<_> = shell
                .resource_mut::<Messages<Cue>>()
                .drain()
                .map(|c| c.0)
                .collect();
            assert_eq!(cues, ["door"]);
        }
    }

    #[test]
    fn only_a_still_held_weapon_survives_a_listener_crossing() {
        let mut first = room();
        let mut second = room();
        let mut client = shell();
        client
            .add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_resource::<Mix>()
            .init_resource::<Sounds>()
            .add_systems(Update, streams);
        let shell = client.world_mut();
        shell.spawn(Camera2d);
        shell
            .resource_mut::<Sounds>()
            .effects
            .insert("spin".into(), default());
        let prepare = |room: &mut World, spinning| {
            room.query::<&mut Swing>()
                .single_mut(room)
                .unwrap()
                .spinning = spinning;
        };
        let first = first.world_mut();
        first
            .resource_mut::<PipData>()
            .weapon_loops
            .insert("spin".into(), WeaponLoop { t1: 1030, t2: 3060 });
        prepare(first, true);
        first.write_message(MotorCue {
            owner: SEAT,
            sample: "spin".into(),
            position: Vec2::ZERO,
            start_charge: Some(0.),
        });
        listen(shell, sample(first, SEAT));
        shell.run_schedule(Update);
        let mut channels = shell.query_filtered::<Entity, With<pan::Stream>>();
        let motor = channels.single(shell).unwrap();
        let old_shot = shell.spawn(Effect).id();
        let second = second.world_mut();
        prepare(second, true);
        listen(shell, sample(second, SEAT));
        shell.run_schedule(Update);
        assert_eq!(channels.single(shell).unwrap(), motor);
        assert!(shell.get_entity(old_shot).is_err());
        prepare(second, false);
        listen(shell, sample(second, SEAT));
        shell.run_schedule(Update);
        assert_eq!(channels.iter(shell).count(), 0);
    }
}
