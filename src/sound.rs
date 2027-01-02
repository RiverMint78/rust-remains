//! One-shot effects follow simulation events, independent of render cadence.
use crate::{
    client::title::Title,
    motor::{MotionEvent, Player},
    play::{Cue, Focus, Journey, Kick, PlayerId, save::Loaded},
    room::{Clip, REFERENCE_HZ, TILE},
    story::StoryCommand,
};
use bevy::{audio::Volume, prelude::*, transform::TransformSystems};
use std::{
    collections::{HashMap, hash_map::RandomState},
    hash::BuildHasher,
    num::NonZeroU16,
};

#[cfg(feature = "coop")]
mod client;
#[cfg(feature = "coop")]
pub(crate) use client::{collect, enqueue, install_client, install_room, listen, sample};
mod mixer;
#[cfg(not(target_arch = "wasm32"))]
mod music_stream;
#[cfg_attr(target_arch = "wasm32", path = "sound/web.rs")]
mod output;
mod pan;

pub struct SoundPlugin;

impl Plugin for SoundPlugin {
    fn build(&self, app: &mut App) {
        speakers(app);
        pan::install(app);
        app.add_systems(
            Update,
            (
                music,
                stop_effects.run_if(resource_added::<Title>),
                work_sound.run_if(not(resource_exists::<Title>)),
            ),
        );
    }
}

fn speakers(app: &mut App) {
    app.init_resource::<Mix>();
    output::install(app);
    mixer::install(app);
    app.add_systems(Startup, preload)
        .add_systems(
            PostUpdate,
            (
                play.before(pan::resolve),
                pan::resolve.before(levels),
                levels.before(TransformSystems::Propagate),
            ),
        )
        .add_systems(Last, (discard_unplayable, pan::discard_unplayable));
}

#[derive(Resource)]
pub(crate) struct Music(pub String);

impl Music {
    pub(crate) fn for_room<'a>(&'a self, journey: &'a Journey) -> &'a str {
        journey
            .land
            .region
            .music
            .get(&journey.scene.at)
            .unwrap_or(&self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Effects,
    Music,
    Steps,
}

#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Mix {
    effects: u8,
    music: u8,
    steps: u8,
}

impl Default for Mix {
    fn default() -> Self {
        Self {
            effects: 40,
            music: 20,
            steps: 50,
        }
    }
}

impl Mix {
    pub(crate) fn valid(&self) -> bool {
        self.effects.max(self.music).max(self.steps) <= 100
    }

    pub fn percent(&self, channel: Channel) -> u8 {
        match channel {
            Channel::Effects => self.effects,
            Channel::Music => self.music,
            Channel::Steps => self.steps,
        }
    }

    pub fn set(&mut self, channel: Channel, percent: u8) {
        let field = match channel {
            Channel::Effects => &mut self.effects,
            Channel::Music => &mut self.music,
            Channel::Steps => &mut self.steps,
        };
        *field = percent.min(100);
    }

    fn gain(&self, channel: Channel) -> f32 {
        let gain = f32::from(self.percent(channel)) / 100.;
        // Footsteps and ladder contacts pass through both controls.
        if channel == Channel::Steps {
            gain * (f32::from(self.effects) / 100.)
        } else {
            gain
        }
    }
}

// Keep the original per-voice gain, including the one-time random variation.
// This allows an already-playing effect to recover from a zero volume.
#[derive(Component, Clone, Copy)]
struct Voice(Channel, f32);

#[derive(Component)]
struct Track {
    id: String,
    plays: Option<NonZeroU16>,
}

#[derive(Component)]
struct Fading(f64, bool);

impl Fading {
    // Snd.step runs before the pause check. On the 100-frame countdown
    // it changes volume at 91, 81, ... 11 and stops at 5.
    fn gain(&self, now: f64) -> Option<f32> {
        const LENGTH: u32 = 100;
        // Snd.step counts down the outgoing channel five times as fast
        // while a combat score is taking over.
        let rate = if self.1 { 5. } else { 1. };
        let elapsed = ((now - self.0) * f64::from(REFERENCE_HZ) * rate) as u32;
        if elapsed > LENGTH - 5 {
            return None;
        }
        let remaining = (LENGTH + 1 - elapsed / 10 * 10).min(LENGTH);
        Some(remaining as f32 / LENGTH as f32)
    }
}

#[derive(Default)]
struct Visit {
    at: Option<crate::room::RoomKey>,
    ambient: String,
    plays: Option<NonZeroU16>,
    fixed: bool,
}

type MusicScene<'w> = (
    Res<'w, Music>,
    Res<'w, Journey>,
    Res<'w, crate::room::Room>,
    Res<'w, crate::creature::CreatureData>,
    Res<'w, crate::story::StoryState>,
);

#[derive(bevy::ecs::system::SystemParam)]
struct MusicPlayer<'w, 's> {
    commands: Commands<'w, 's>,
    server: Res<'w, AssetServer>,
    time: Res<'w, Time<Real>>,
    current: Query<'w, 's, (Entity, &'static Track, Has<Fading>)>,
    playing: Query<'w, 's, (), output::Playing>,
}

fn music(
    player: MusicPlayer,
    (music, journey, room, creatures, story): MusicScene,
    (title, mix): (Option<Res<Title>>, Res<Mix>),
    mut visit: Local<Visit>,
    (mut loaded, mut events): (MessageReader<Loaded>, MessageReader<StoryCommand>),
) {
    let memorial = title.is_none() && story.memorial;
    let (id, plays, combat) = if let Some(title) = title {
        // Snd.mmLoaded owns the score until World.ativateLoc. The initial
        // room already exists behind the title, but hasn't been visited yet.
        loaded.clear();
        events.clear();
        visit.at = None;
        if !(title.is_added() || mix.is_changed() && mix.music > 0) {
            return;
        }
        (if mix.music > 0 { "mainmenu" } else { "" }, None, false)
    } else if memorial {
        loaded.clear();
        events.clear();
        visit.at = None;
        ("harddie", Some(NonZeroU16::MIN), false)
    } else {
        // Loading into the same room restores its score. A script overrides
        // only the current visit, including the first tick after the title.
        if loaded.read().count() > 0 || visit.at != Some(journey.scene.at) {
            visit.at = Some(journey.scene.at);
            visit.ambient = music.for_room(&journey).to_owned();
            visit.plays = None;
            visit.fixed = creatures.fixed_music.contains(&room.region);
        }
        for event in events.read() {
            if let StoryCommand::Music(id, plays) = event {
                visit.ambient.clone_from(id);
                visit.plays = *plays;
            }
        }
        // Snd.combatMusic temporarily covers the room or scripted track.
        // Hearing, combat lockout and exploration never choose a battle song.
        if let Some(track) = journey.scene.score.track(visit.fixed) {
            (track, None, true)
        } else {
            (visit.ambient.as_str(), visit.plays, false)
        }
    };
    select_track(player, id, plays, combat, memorial);
}

fn select_track(
    MusicPlayer {
        mut commands,
        server,
        time,
        current,
        playing,
    }: MusicPlayer,
    id: &str,
    plays: Option<NonZeroU16>,
    combat: bool,
    memorial: bool,
) {
    if current
        .iter()
        .any(|(_, track, fading)| !fading && track.id == id)
    {
        return;
    }
    // Snd.playMusic retains at most one previous channel.
    for (entity, _, fading) in &current {
        // A quick Continue can beat the title track's asynchronous load.
        // Only an audible stream needs a tail.
        if fading || !playing.contains(entity) {
            commands.entity(entity).despawn();
        } else {
            commands
                .entity(entity)
                .insert(Fading(time.elapsed_secs_f64(), combat));
        }
    }
    if !id.is_empty() {
        // ONCE retains the exhausted sink and identity through pauses. The
        // music backend handles any finite number of passes before it ends.
        let settings = if plays.is_some() {
            PlaybackSettings::ONCE
        } else {
            PlaybackSettings::LOOP
        };
        let mut track = commands.spawn((
            Track {
                id: id.to_owned(),
                plays,
            },
            Voice(Channel::Music, 1.),
            settings,
        ));
        if memorial {
            track.insert(AudioPlayer::new(server.load(format!("sounds/{id}.wav"))));
        } else {
            track.insert(output::song(&server, id));
        }
    }
}

type Channels<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        Ref<'static, Voice>,
        Option<&'static Fading>,
        &'static mut PlaybackSettings,
        Option<&'static mut AudioSink>,
    ),
>;

fn levels(
    mut commands: Commands,
    time: Res<Time<Real>>,
    global: Res<GlobalVolume>,
    mix: Res<Mix>,
    mut channels: Channels,
) {
    for (entity, voice, fade, mut settings, sink) in &mut channels {
        if fade.is_none() && !voice.is_changed() && !mix.is_changed() && !global.is_changed() {
            continue;
        }
        let mut gain = voice.1 * mix.gain(voice.0);
        if let Some(fade) = fade {
            let Some(factor) = fade.gain(time.elapsed_secs_f64()) else {
                commands.entity(entity).despawn();
                continue;
            };
            gain *= factor;
        }
        let volume = Volume::Linear(gain);
        if settings.volume != volume || global.is_changed() {
            // New sinks pick up GlobalVolume on creation. Update live sinks too.
            settings.volume = volume;
            if let Some(mut sink) = sink {
                sink.set_volume(volume * global.volume);
            }
        }
    }
}

#[derive(Component, PartialEq, Eq)]
struct ActionSound {
    owner: PlayerId,
    target: Entity,
    name: &'static str,
    started: std::time::Duration,
}

#[derive(bevy::ecs::system::SystemParam)]
struct Work<'w, 's> {
    players: Query<'w, 's, (&'static PlayerId, &'static Focus)>,
    positions: Query<'w, 's, &'static avian2d::prelude::Position>,
}

type Actions = smallvec::SmallVec<[(ActionSound, f32); 2]>;

impl Work<'_, '_> {
    fn collect(&self) -> Actions {
        self.players
            .iter()
            .filter_map(|(&owner, focus)| {
                let work = focus.working?;
                let sound = ActionSound {
                    owner,
                    target: work.entity,
                    name: work.sound?,
                    started: work.started,
                };
                Some((sound, self.positions.get(work.entity).ok()?.x))
            })
            .collect()
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct Stage<'w, 's> {
    commands: Commands<'w, 's>,
    server: Res<'w, AssetServer>,
    sounds: ResMut<'w, Sounds>,
    camera: Single<'w, 's, &'static Transform, crate::client::MainCamera>,
    variation: Local<'s, Variation>,
}

fn work_sound(stage: Stage, work: Work, playing: Query<(Entity, &ActionSound)>) {
    play_work(stage, work.collect(), playing);
}

fn play_work(
    Stage {
        mut commands,
        server,
        mut sounds,
        camera,
        mut variation,
    }: Stage,
    mut requested: Actions,
    playing: Query<(Entity, &ActionSound)>,
) {
    // Pausing freezes work without starting a new attempt on resume.
    for (id, track) in &playing {
        if let Some(index) = requested.iter().position(|(r, _)| r == track) {
            requested.swap_remove(index);
        } else {
            commands.entity(id).despawn();
        }
    }
    for (track, x) in requested {
        commands.spawn((
            pan::Pending::new(
                sounds.effect(&server, track.name),
                x,
                &camera,
                Voice(Channel::Effects, effect_gain(1., &mut variation)),
            ),
            track,
        ));
    }
}

type Sample = Handle<AudioSource>;

#[derive(Resource, Default)]
struct Sounds {
    floor: [[Sample; 2]; 4],
    metal: [[Sample; 2]; 4],
    ladder: [Sample; 4],
    splash: [Sample; 2],
    effects: HashMap<String, Sample>,
}

fn preload(mut commands: Commands, server: Res<AssetServer>) {
    let steps = |prefix: &str| {
        std::array::from_fn(|i| {
            ["", "a"].map(|suffix| server.load(format!("sounds/{prefix}{}{suffix}.wav", i + 1)))
        })
    };
    commands.insert_resource(Sounds {
        floor: steps("footstep"),
        metal: steps("metalstep"),
        ladder: [1, 2, 3, 4].map(|i| server.load(format!("sounds/lazstep{i}.wav"))),
        splash: [1, 2].map(|i| server.load(format!("sounds/fall_water{i}.wav"))),
        effects: HashMap::from([("pip3".into(), server.load("sounds/pip3.wav"))]),
    });
}

impl Sounds {
    fn effect(&mut self, server: &AssetServer, key: &str) -> Sample {
        if let Some(sample) = self.effects.get(key) {
            return sample.clone();
        }
        let sample = server.load::<AudioSource>(format!("sounds/{key}.wav"));
        self.effects.insert(key.to_owned(), sample.clone());
        sample
    }

    fn hoof(&self, metal: bool, hoof: usize, alternate: usize) -> Sample {
        let steps = if metal { &self.metal } else { &self.floor };
        steps[hoof][alternate].clone()
    }
}

// UnitPon.sndStep uses a distinct beat pattern per gait. The motor passes a
// zero-based phase for ground movement and the current 1-based ladder frame.
pub(crate) fn contact(clip: Clip, phase: u32) -> Option<usize> {
    let (period, beats) = match clip {
        Clip::Walk => (24, [9, 16, 21, 4]),
        Clip::Trot | Clip::TrotUp | Clip::TrotDown => (16, [5, 13, 15, 7]),
        Clip::Run => (8, [2, 5, 6, 1]),
        Clip::Climb => (14, [6, 10, 12, 4]),
        _ => return None,
    };
    beats.iter().position(|&beat| beat == phase % period)
}

// Presentation-only variation never advances the game's random sequence.
#[derive(Default)]
struct Variation {
    seed: RandomState,
    index: u64,
}

impl Variation {
    fn next(&mut self) -> u64 {
        self.index = self.index.wrapping_add(1);
        self.seed.hash_one(self.index)
    }

    fn unit(&mut self) -> f32 {
        (self.next() as u32) as f32 / u32::MAX as f32
    }
}

#[derive(Component)]
#[require(crate::play::Transient)]
struct Effect;

// The room remains installed behind the title. Drop even pending samples
// and paused barrels before PostUpdate plays any new menu clicks.
fn stop_effects(mut commands: Commands) {
    commands.despawn_all::<Or<(With<Effect>, With<ActionSound>)>>();
}

fn effect_gain(level: f32, noise: &mut Variation) -> f32 {
    level * (0.9 + 0.1 * noise.unit())
}

fn kick(rear: bool, variation: &mut Variation) -> (&'static str, f32) {
    (
        if rear { "m_big" } else { "m_med" },
        0.1 + variation.unit() * 0.2,
    )
}

fn play(
    Stage {
        mut commands,
        server,
        mut sounds,
        camera,
        mut variation,
    }: Stage,
    (mut motions, mut kicks, mut cues): (
        MessageReader<MotionEvent>,
        MessageReader<Kick>,
        MessageReader<Cue>,
    ),
    mix: Res<Mix>,
    players: Query<&Player>,
) {
    const HOOF: f32 = 0.2;
    if mix.effects == 0 {
        motions.clear();
        kicks.clear();
        cues.clear();
        return;
    }
    let mut emit = |x: f32, channel: Channel, sample: Sample, level: f32, noise: &mut Variation| {
        let voice = Voice(channel, effect_gain(level, noise));
        commands.spawn((Effect, pan::Pending::new(sample, x, &camera, voice)));
    };
    // UnitPon uses the material at the instant of contact, including on a box.
    const METAL: u8 = 1;
    for &event in motions.read() {
        match event {
            MotionEvent::Step {
                x,
                clip,
                phase,
                mat,
                attenuation,
            } => {
                let volume = if clip == Clip::Climb { HOOF * 2. } else { HOOF } - attenuation;
                if mix.steps == 0 || volume <= 0. {
                    continue;
                }
                let Some(hoof) = contact(clip, phase) else {
                    continue;
                };
                if clip == Clip::Climb {
                    emit(
                        x,
                        Channel::Steps,
                        sounds.ladder[hoof].clone(),
                        volume,
                        &mut variation,
                    );
                } else {
                    let alternate = (variation.next() & 1) as usize;
                    emit(
                        x,
                        Channel::Steps,
                        sounds.hoof(mat == METAL, hoof, alternate),
                        volume,
                        &mut variation,
                    );
                }
            }
            MotionEvent::Land { x, mat, .. } | MotionEvent::UnitLand { x, mat, .. } => {
                let volume = match event {
                    MotionEvent::UnitLand { attenuation, .. } => HOOF - attenuation,
                    _ => HOOF,
                };
                if volume <= 0. {
                    continue;
                }
                // UnitPon.sndFall layers two contacts with the same variant.
                // The motor already checked the impact speed threshold.
                let alternate = (variation.next() & 1) as usize;
                for _ in 0..2 {
                    let hoof = (variation.next() & 3) as usize;
                    emit(
                        x,
                        Channel::Effects,
                        sounds.hoof(mat == METAL, hoof, alternate),
                        volume,
                        &mut variation,
                    );
                }
            }
            MotionEvent::Water { x, vy } => {
                // Unit.checkWater: default player mass 50 / 50. Positive Y
                // points up in this simulation, and down in the source.
                let splash = sounds.splash[usize::from(vy > 0.)].clone();
                let speed = vy.abs() * TILE / REFERENCE_HZ;
                emit(x, Channel::Effects, splash, speed / 10.0, &mut variation);
            }
            MotionEvent::Strike(_) => {} // Routed through Kick with its owner.
            MotionEvent::AirJump(_) => {} // The original emits only a visual ripple.
            MotionEvent::Splash { .. } => {} // Sound is driven by the velocity event.
        }
    }
    for &Kick(owner, strike) in kicks.read() {
        let Ok(player) = players.get(owner) else {
            continue;
        };
        let (key, volume) = kick(strike.rear(), &mut variation);
        emit(
            player.feet.x,
            Channel::Effects,
            sounds.effect(&server, key),
            volume,
            &mut variation,
        );
    }
    for Cue(key, volume) in cues.read() {
        if !key.is_empty() && volume.is_finite() && *volume > 0. {
            commands.spawn((
                Effect,
                AudioPlayer::new(sounds.effect(&server, key)),
                Voice(Channel::Effects, effect_gain(*volume, &mut variation)),
                PlaybackSettings::DESPAWN,
            ));
        }
    }
}

// Don't replay old one-shots when a device becomes available later.
fn discard_unplayable(
    mut commands: Commands,
    server: Res<AssetServer>,
    pending: Query<(Entity, &AudioPlayer, &Effect), Without<AudioSink>>,
) {
    for (entity, player, _) in &pending {
        let state = server.load_state(player.0.id());
        if state.is_failed() || state.is_loaded() {
            commands.entity(entity).despawn();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_music_fade_preserves_the_last_audible_step() {
        let fade = Fading(11., false);
        let at = |frame: f64| fade.gain(11. + frame / f64::from(REFERENCE_HZ));
        assert_eq!(at(9.9), Some(1.));
        assert_eq!(at(10.1), Some(0.91));
        assert_eq!(at(95.9), Some(0.11));
        assert_eq!(at(96.1), None);
    }

    #[test]
    fn live_mix_keeps_impacts_and_music_separate_from_steps() {
        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .init_resource::<Mix>()
            .init_resource::<GlobalVolume>()
            .add_systems(Update, levels);
        let [step, landing, music] = [
            Voice(Channel::Steps, 0.2),
            Voice(Channel::Effects, 0.2),
            Voice(Channel::Music, 1.),
        ]
        .map(|voice| app.world_mut().spawn((voice, PlaybackSettings::ONCE)).id());
        let read = |app: &App| {
            [step, landing, music].map(|id| {
                let volume = app.world().get::<PlaybackSettings>(id).unwrap().volume;
                (volume.to_linear() * 100.).round() as u8
            })
        };
        app.update();
        assert_eq!(read(&app), [4, 8, 20]);
        app.world_mut().resource_mut::<Mix>().set(Channel::Steps, 0);
        app.update();
        assert_eq!(read(&app), [0, 8, 20]);
        app.world_mut()
            .resource_mut::<Mix>()
            .set(Channel::Effects, 0);
        app.update();
        assert_eq!(read(&app), [0, 0, 20]);
        app.world_mut().insert_resource(Mix::default());
        app.update();
        assert_eq!(read(&app), [4, 8, 20]);
    }

    #[test]
    fn contact_order_follows_each_animation_including_descent() {
        let contacts = |clip, phases: Vec<u32>| {
            phases
                .into_iter()
                .filter_map(|p| contact(clip, p).map(|hoof| (p, hoof + 1)))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            contacts(Clip::Walk, (0..24).collect()),
            [(4, 4), (9, 1), (16, 2), (21, 3)]
        );
        assert_eq!(
            contacts(Clip::Trot, (0..16).collect()),
            [(5, 1), (7, 4), (13, 2), (15, 3)]
        );
        assert_eq!(
            contacts(Clip::Run, (0..8).collect()),
            [(1, 4), (2, 1), (5, 2), (6, 3)]
        );
        assert_eq!(
            contacts(Clip::Climb, (1..=13).rev().collect()),
            [(12, 3), (10, 2), (6, 1), (4, 4)]
        );
        assert_eq!(contact(Clip::Climb, 1), None);
        assert_eq!(contact(Clip::Trot, 21), Some(0));
        assert_eq!(contact(Clip::Crawl, 4), None);
    }
}
