//! Timed scripts, area hints and conditional conversations.
//! The original script clock advances independently of the character motor.
mod actor;
mod cinema;
mod clinic;
#[cfg(feature = "client")]
pub(crate) use actor::Revealed;
#[cfg(all(feature = "client", feature = "coop"))]
pub(crate) use actor::{Ally, Flight, Greeting};
pub(crate) use actor::{Intangible, actor_present};
pub mod data;
pub use data::{ActorAction, GroupAction, StoryCommand};
#[cfg(feature = "client")]
mod view;
#[cfg(all(feature = "client", feature = "coop"))]
pub(crate) use view::lesson::collect as collect_lessons;
#[cfg(feature = "client")]
pub(crate) use view::{StoryView, lesson::Lessons, player_name};

use crate::{
    catalog::Catalog,
    content::Pack,
    inventory::Inventory,
    options::GameOptions,
    play::{Downed, Journey, PlayerId},
    progression::Progress,
    room::{Clip, Effect, REFERENCE_HZ},
};
use bevy::{prelude::*, window::WindowEvent};
use data::{Action, Motion, Programs, Step, Texts};
use std::{collections::VecDeque, io, sync::Arc};

#[derive(Message, Debug, Clone)]
pub enum StoryRequest {
    Script { id: String, owner: String },
    Message { id: String, down: bool },
    Dialog(String),
    TrialHelp,
    FromRoom(Arc<RoomScript>),
}

/// The host runs the timeline, even when an action originated elsewhere.
#[derive(Debug)]
pub struct RoomScript {
    #[cfg(feature = "coop")]
    pub(crate) region: String,
    #[cfg(feature = "coop")]
    pub(crate) at: crate::room::RoomKey,
    pub(crate) request: StoryRequest,
}

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StoryStep;

#[derive(Resource, Clone)]
pub(crate) struct Content {
    programs: crate::content::Table<Programs>,
    pub(crate) texts: crate::content::Table<Texts>,
}

impl StoryCommand {
    // Only the script owner is dynamic. Item names, groups, dialogue keys
    // and other literal strings must never be interpreted as object targets.
    fn for_owner(&self, owner: &str) -> Self {
        use StoryCommand::*;
        let mut command = self.clone();
        match &mut command {
            Pull(id)
            | SetActive(id, _)
            | Unlock(id)
            | SetOpen(id, _)
            | MoveToEnd(id)
            | Sign(id, _)
            | Actor(id, _)
            | Tame(id)
            | Apply(Effect::Damage(id, _) | Effect::Check(id) | Effect::Fraction(id, _))
                if id == "this" =>
            {
                owner.clone_into(id)
            }
            _ => {}
        }
        command
    }
}

impl Content {
    #[cfg(test)]
    pub(crate) fn test_programs() -> Self {
        Self {
            programs: crate::content::test_game().decode("story").unwrap(),
            texts: default(),
        }
    }

    pub(crate) fn destination(&self, script: &str) -> Option<&str> {
        self.programs
            .scripts
            .get(script)?
            .iter()
            .find_map(Step::destination)
    }

    /// Resolve at interaction time: a quest, skill or equipped outfit can
    /// change the next topic without the player leaving the current room.
    fn topic(
        &self,
        actor: &str,
        journey: &Journey,
        progress: &Progress,
        inventory: &Inventory,
        catalog: &Catalog,
    ) -> Option<&data::Conversation> {
        let speaker = self.programs.speakers.get(actor)?;
        let armor = inventory.worn().map(|id| catalog.get(id).name.as_ref());
        let barter = progress.rank("barter");
        let flags = &journey.campaign.read().triggers;
        speaker.conversations.iter().find(|c| {
            progress.level >= c.level
                && barter >= c.barter
                && (c.armor.is_empty() || Some(c.armor.as_str()) == armor)
                && c.requires.iter().all(|key| flags.contains(key))
                && !c.excludes.iter().any(|key| flags.contains(key))
        })
    }

    pub(crate) fn conversation(
        &self,
        actor: &str,
        journey: &Journey,
        progress: &Progress,
        inventory: &Inventory,
        catalog: &Catalog,
    ) -> Option<&str> {
        if actor == "patient"
            && let Some(line) = journey.patient_line(progress, inventory, catalog)
        {
            return self
                .programs
                .scripts
                .get_key_value(&format!("clinic/{actor}/{line}"))
                .map(|(key, _)| key.as_str());
        }
        self.topic(actor, journey, progress, inventory, catalog)
            .map(|c| c.script.as_str())
            .or_else(|| self.programs.speakers.get(actor)?.fallback.as_deref())
    }
}

#[cfg(feature = "client")]
impl Content {
    pub(crate) fn npc_action(
        &self,
        object: &crate::room::Object,
        journey: &Journey,
        progress: &Progress,
        inventory: &Inventory,
        catalog: &Catalog,
    ) -> &str {
        if let Some(speaker) = self.programs.speakers.get(&object.id) {
            if self
                .topic(&object.id, journey, progress, inventory, catalog)
                .is_some()
            {
                return &speaker.topic_action;
            }
            if let Some(action) = &speaker.idle_action {
                return action;
            }
        }
        if let Some((action, _)) = journey.clinic_work(&object.all_action) {
            return action;
        }
        object.shop().map_or("gui/dial", |shop| shop.prompt())
    }

    pub(crate) fn key_name(&self, id: &str, keys: &crate::input::Bindings) -> String {
        view::key_name(id, &self.texts, keys)
    }

    pub(crate) fn rect(&self, name: &str) -> [f32; 4] {
        self.programs.layout[name]
    }
}

#[derive(Clone)]
struct Running {
    origin: Option<Arc<RoomScript>>,
    script: String,
    owner: String,
    next: usize,
    delay: u16,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wait {
    Timed,
    Line,
    Dialog,
    LandLevel(u32),
    Trial { revealed: bool },
}

impl Wait {
    fn locks_control(self) -> bool {
        matches!(self, Self::Dialog | Self::LandLevel(_) | Self::Trial { .. })
    }
}

#[derive(Clone)]
struct Caption {
    id: String,
    index: usize,
    wait: Wait,
    age: u32,
}

#[derive(Default, Clone)]
struct Hint {
    id: String,
    down: bool,
    number: Option<u32>,
    remaining: u16,
    alpha: u8,
}

impl Hint {
    fn next_alpha(&self) -> u8 {
        if self.remaining > 0 {
            (self.alpha + 10).min(100)
        } else {
            self.alpha.saturating_sub(1)
        }
    }
}

#[derive(Clone)]
struct Animation {
    motion: Motion,
    frame: usize,
    hold: bool,
}

impl Motion {
    fn sample(self, phase: f32, t: f32) -> (Clip, f32) {
        let (clip, len) = self.clip();
        (
            clip,
            crate::motion::control_phase(phase, t).clamp(0., (len - 1) as f32),
        )
    }

    fn clip(self) -> (Clip, usize) {
        // Actual body lengths of the two supplied actor timelines.
        match self {
            Motion::Die => (Clip::Die, 40),
            Motion::Res => (Clip::Res, 98),
        }
    }
}

impl Downed {
    pub(crate) fn pose(self, t: f32) -> (Clip, f32) {
        if self.elapsed < Self::REVIVE {
            Motion::Die.sample(self.elapsed, t)
        } else {
            Motion::Res.sample(self.elapsed - Self::REVIVE, t)
        }
    }

    // UnitPlayer.animate fades the body at t_work 120..70, then
    // Land.gotoCheckPoint restores its opacity behind the curtain.
    #[cfg(feature = "client")]
    pub(crate) fn opacity(self) -> f32 {
        if self.elapsed >= Self::TRANSFER {
            1.
        } else {
            ((135. - self.elapsed) / 50.).clamp(0., 1.)
        }
    }

    #[cfg(feature = "client")]
    pub(crate) fn light(self) -> Vec2 {
        let strength = if self.elapsed >= 135. {
            0.
        } else {
            (self.elapsed - 35.).clamp(0., 49.)
        };
        vec2(strength, self.opacity())
    }

    #[cfg(feature = "client")]
    fn blackout(self) -> f32 {
        let alpha = if self.elapsed < Self::TRANSFER {
            (self.elapsed - 100.) * 0.022
        } else {
            1. - (self.elapsed - Self::TRANSFER) * 0.04
        };
        alpha.clamp(0., 1.)
    }
}

#[derive(Resource)]
pub struct StoryState {
    pub control: bool,
    pub hud: bool,
    pub(crate) defeat: f32,
    pub(crate) memorial: bool,
    phase: f32,
    black: f32,
    fade: f32,
    pub(crate) scene_color: Option<[[f32; 4]; 3]>,
    departure: Option<f32>,
    animation: Option<Animation>,
    hint: Hint,
    caption: Option<Caption>,
    running: Option<Running>,
    camera_target: Option<String>,
    cinema: Option<cinema::Playback>,
    good_ending: bool,
    queue: VecDeque<(StoryRequest, Option<Arc<RoomScript>>)>,
    pub(crate) room_commands: Vec<(Arc<RoomScript>, StoryCommand)>,
    click: Option<MouseButton>,
    revision: u64,
}

impl Default for StoryState {
    fn default() -> Self {
        Self {
            control: true,
            hud: true,
            defeat: 0.,
            memorial: false,
            phase: 0.,
            black: 0.,
            fade: 0.,
            scene_color: None,
            departure: None,
            animation: None,
            hint: default(),
            caption: None,
            running: None,
            camera_target: None,
            cinema: None,
            good_ending: false,
            queue: default(),
            room_commands: default(),
            click: None,
            revision: 0,
        }
    }
}

impl StoryState {
    const DEPARTURE_STEP: f32 = 0.015;

    // Copy visible playback only. Requests, delayed room commands and
    // pending clicks always stay on the campaign clock.
    #[cfg(all(feature = "client", feature = "coop"))]
    pub(crate) fn observe(&self, view: &mut Self) {
        view.control = self.control;
        view.hud = self.hud;
        view.defeat = self.defeat;
        view.memorial = self.memorial;
        view.phase = self.phase;
        view.black = self.black;
        view.fade = self.fade;
        view.scene_color = self.scene_color;
        view.departure = self.departure;
        view.animation.clone_from(&self.animation);
        view.hint.clone_from(&self.hint);
        view.caption.clone_from(&self.caption);
        view.running.clone_from(&self.running);
        view.camera_target.clone_from(&self.camera_target);
        view.cinema.clone_from(&self.cinema);
        view.revision = self.revision;
    }

    // The tutorial's first area script owns both the fade and the HUD unlock.
    // The title can disappear before the first fixed step runs that script.
    #[cfg(any(feature = "client", test))]
    pub(crate) fn tutorial() -> Self {
        Self {
            hud: false,
            black: 1.,
            ..default()
        }
    }

    #[cfg(feature = "client")]
    pub(crate) fn loaded(hud: bool) -> Self {
        Self {
            hud,
            black: 1.,
            fade: -0.1,
            ..default()
        }
    }

    /// Game.enterToCurLand uses the area-hint layer on both travel and load.
    #[cfg(feature = "client")]
    pub(crate) fn arrived(hud: bool, region: &str, down: bool, floor: Option<u32>) -> Self {
        let mut state = Self::loaded(hud);
        state.message(&format!("map/{region}"), down, floor);
        state
    }

    #[cfg(feature = "client")]
    pub(crate) fn show_memorial(&mut self, id: &str) {
        // Preserve the body's death animation, but discard any interrupted
        // dialogue, travel fade or pending script that could return control.
        *self = Self {
            control: false,
            defeat: self.defeat,
            memorial: true,
            hud: false,
            hint: Hint {
                id: id.into(),
                remaining: 10_000,
                ..default()
            },
            revision: self.revision.wrapping_add(1),
            ..default()
        };
    }

    pub(crate) fn depart(&mut self) {
        // World.exitStep owns a separate transition. A script can still
        // release its own controls or award the previous area's completion.
        self.control = false;
        self.departure.get_or_insert(0.);
    }

    pub(crate) fn depart_in_blackout(&mut self) {
        self.depart();
        // World.exitLand(true) bypasses the normal fade when a scripted
        // cutscene already owns a full blackout.
        self.departure = Some(1.);
    }

    #[cfg(any(feature = "client", test))]
    pub(crate) fn departed(&self) -> bool {
        self.departure == Some(1.)
    }

    /// A conversation may return movement before the next quest is granted.
    /// Manual travel replaces this state, so it must not discard those steps.
    /// A script's own GoToLand instruction still calls depart directly.
    pub(crate) fn can_travel(&self) -> bool {
        !self.input_blocked() && self.scripts_idle()
    }

    pub(crate) fn scripts_idle(&self) -> bool {
        self.running.is_none() && self.queue.is_empty()
    }

    pub fn can_save(&self) -> bool {
        self.can_travel() && self.caption.is_none()
    }

    pub(crate) fn running_for(&self, owner: &str) -> bool {
        !owner.is_empty() && self.running.as_ref().is_some_and(|r| r.owner == owner)
    }

    // Movement can continue before a script disables its area or marks
    // a conversation complete. Don't enqueue its owner again in that gap.
    pub(crate) fn owner_busy(&self, code: &str) -> bool {
        self.running_for(code) || self.queue.iter().any(|(request, _)| {
            matches!(request, StoryRequest::Script { owner, .. } if !code.is_empty() && owner == code)
        })
    }

    pub fn pose(&self) -> Option<(Clip, usize)> {
        self.pose_at(1.).map(|(clip, frame)| (clip, frame as usize))
    }

    pub(crate) fn defeat_clock(&self) -> Option<Downed> {
        (self.defeat > 0.).then_some(Downed {
            elapsed: self.defeat,
            fall: false,
        })
    }

    pub(crate) fn pose_at(&self, t: f32) -> Option<(Clip, f32)> {
        if let Some(clock) = self.defeat_clock() {
            return Some(clock.pose(t));
        }
        let a = self.animation.as_ref()?;
        Some(if a.hold {
            (a.motion.clip().0, a.frame as f32)
        } else {
            a.motion.sample(a.frame as f32 + self.phase, t)
        })
    }

    #[cfg(feature = "client")]
    pub(crate) fn speaking(&self) -> bool {
        self.caption.is_some()
    }

    #[cfg(feature = "client")]
    pub(crate) fn camera_target(&self) -> Option<&str> {
        self.camera_target.as_deref()
    }

    /// UnitPlayer.controlOff lasts until the script or the defeat sequence
    /// returns control. An opaque fade by itself only masks input.
    pub(crate) fn control_locked(&self) -> bool {
        !self.control || self.defeat > 0.
    }

    /// The story may change the world, but it directs only the host's avatar.
    pub(crate) fn for_actor(&self, id: PlayerId) -> Option<&Self> {
        (id == PlayerId::HOST).then_some(self)
    }

    pub(crate) fn controls(&self, id: PlayerId) -> bool {
        self.for_actor(id).is_some_and(Self::control_locked)
    }

    pub fn input_blocked(&self) -> bool {
        self.control_locked() || self.black >= 1.
    }

    #[cfg(feature = "client")]
    fn blackout(&self) -> f32 {
        if self.memorial {
            return 0.;
        }
        let death_alpha = self.defeat_clock().map_or(0., Downed::blackout);
        let exit = self
            .departure
            .map_or(0., |a| a + Self::DEPARTURE_STEP * self.phase);
        (self.black + self.fade * self.phase)
            .max(exit)
            .max(death_alpha)
            .clamp(0., 1.)
    }

    pub(crate) fn countdown(&mut self, seconds: u16) {
        if !self.memorial {
            self.message("", false, Some(u32::from(seconds)));
        }
    }

    fn message(&mut self, id: &str, down: bool, number: Option<u32>) {
        if self.hint.id != id || self.hint.down != down || self.hint.number != number {
            self.hint.id = id.into();
            self.hint.down = down;
            self.hint.number = number;
            // A dialogue owns the whole caption layer. A level-up behind
            // it only updates the queued hint. Closing the dialogue
            // already redraws whichever hint is still visible.
            if self.caption.is_none() {
                self.revision += 1;
            }
        }
        self.hint.remaining = 150;
    }

    fn show(&mut self, id: &str, index: usize, wait: Wait, out: &mut MessageWriter<StoryCommand>) {
        if wait.locks_control() {
            self.control = false;
        }
        if !matches!(wait, Wait::LandLevel(_) | Wait::Trial { .. }) {
            out.write(StoryCommand::Note(id.into()));
        }
        self.caption = Some(Caption {
            id: id.into(),
            index,
            wait,
            age: 0,
        });
        self.click = None;
        self.revision += 1;
    }

    fn execute(
        &mut self,
        step: &Step,
        owner: &str,
        origin: Option<&Arc<RoomScript>>,
        out: &mut MessageWriter<StoryCommand>,
    ) {
        match &step.action {
            Action::Command(command) => {
                let command = command.for_owner(owner);
                if let Some(origin) = origin
                    && command.targets_room()
                {
                    self.room_commands.push((origin.clone(), command));
                    return;
                }
                if let StoryCommand::Actor(id, ActorAction::Show) = &command {
                    self.camera_target = (!id.is_empty()).then(|| id.clone());
                }
                out.write(command);
            }
            Action::Black(alpha) => {
                self.black = *alpha;
                self.fade = 0.;
            }
            Action::SceneColor(matrix) => {
                self.scene_color = *matrix;
            }
            Action::Fade(delta) => {
                self.fade = *delta;
            }
            Action::Hud(show) => {
                self.hud = *show;
            }
            Action::GoodMusic(id) => {
                if self.good_ending {
                    out.write(StoryCommand::Music(id.clone(), None));
                }
            }
            Action::Scene(clip) => self.show_scene(*clip),
            Action::Endgame => {
                self.show_scene(Some(data::SceneClip {
                    scene: data::Scene::Endgame,
                    frame: 1,
                    stop: 1,
                }));
                if self.good_ending {
                    out.write(StoryCommand::Music("music_fall_2".into(), None));
                }
            }
            Action::ReadEnding => {
                if let Some(scene) = &mut self.cinema {
                    scene.reading = true;
                    self.click = None;
                }
            }
            Action::Control(on) => {
                self.control = *on && self.departure.is_none();
                if *on {
                    self.camera_target = None;
                }
            }
            Action::Animation(motion, hold) => {
                self.animation = Some(Animation {
                    motion: *motion,
                    frame: if *hold { motion.clip().1 - 1 } else { 0 },
                    hold: *hold,
                });
            }
            Action::Message(id, down) => self.message(id, *down, None),
            Action::Line(id, index) => {
                let wait = if step.frames == 0 {
                    Wait::Line
                } else {
                    Wait::Timed
                };
                self.show(id, *index, wait, out);
            }
            Action::Dialog(id) => self.show(id, 0, Wait::Dialog, out),
            Action::LandLevel(id, minimum) => {
                self.show(id, 0, Wait::LandLevel(*minimum), out);
            }
            Action::Wait => {}
        }
    }

    fn next(
        &mut self,
        content: &Content,
        options: &GameOptions,
        out: &mut MessageWriter<StoryCommand>,
    ) {
        let Some(mut running) = self.running.take() else {
            return;
        };
        let script = &content.programs.scripts[&running.script];
        if let Some(step) = script.get(running.next) {
            if options.dialogue
                || !matches!(step.action, Action::Dialog(_) | Action::LandLevel(_, _))
            {
                self.execute(step, &running.owner, running.origin.as_ref(), out);
            }
            running.next += 1;
            running.delay = step.frames;
            self.running = Some(running);
        } else {
            // Some conversations end without an explicit camera release.
            self.camera_target = None;
        }
    }

    fn frame(
        &mut self,
        content: &Content,
        options: &GameOptions,
        out: &mut MessageWriter<StoryCommand>,
    ) {
        if let Some(alpha) = &mut self.departure {
            *alpha = (*alpha + Self::DEPARTURE_STEP).min(1.);
        }
        if self.fade != 0. {
            self.black = (self.black + self.fade).clamp(0., 1.);
            if self.black == 0. || self.black == 1. {
                self.fade = 0.;
            }
        }
        if let Some(a) = &mut self.animation
            && !a.hold
        {
            a.frame += 1;
            if a.frame == a.motion.clip().1 {
                self.animation = None;
            }
        }
        // GUI.messText refreshes while inside an area, then fades over 100 frames.
        let hint = &mut self.hint;
        if hint.remaining > 0 || hint.alpha > 0 {
            hint.alpha = hint.next_alpha();
            hint.remaining = hint.remaining.saturating_sub(1);
            if hint.alpha == 0 {
                hint.id.clear();
                hint.number = None;
                if self.caption.is_none() {
                    self.revision += 1;
                }
            }
        }
        if let Some(scene) = &mut self.cinema {
            scene.advance();
            if scene.reading && !scene.read_page(self.click.take(), &content.texts) {
                return;
            }
        }
        if let Some(c) = self.caption.as_mut() {
            c.age += 1;
        }
        // Once a program uses the script clock, Script.step advances at most
        // one instruction per frame, even between consecutive zero delays.
        if let Some(r) = &mut self.running {
            r.delay = r.delay.saturating_sub(1);
            if r.delay > 0 {
                return;
            }
        }
        if let Some(c) = &mut self.caption {
            if c.wait != Wait::Timed {
                let Some(click) = self.click.take() else {
                    return;
                };
                if c.wait.locks_control() {
                    if c.wait == Wait::Dialog
                        && click == MouseButton::Left
                        && c.index + 1 < content.texts.lines[&c.id].len()
                    {
                        c.index += 1;
                        c.age = 0;
                        self.revision += 1;
                        return;
                    }
                    self.control = self.departure.is_none() && self.cinema.is_none();
                }
            }
            self.caption = None;
            self.revision += 1;
        }
        self.next(content, options, out);
    }
}

pub(crate) fn install_mouse(app: &mut App) {
    app.init_resource::<GameOptions>()
        .add_systems(PreUpdate, mouse);
}

// The layout belongs to the host's own view. Validate the request against the
// live caption, including clicks issued before another frame has been drawn.
#[cfg(all(feature = "coop", feature = "client"))]
pub(crate) fn trial_click(
    source: &mut World,
    view: &mut World,
    event: &WindowEvent,
    mut cursor: Option<Vec2>,
) -> bool {
    if source.resource::<Time<Virtual>>().is_paused() {
        return false;
    }
    let mut state = source.resource_mut::<StoryState>();
    if !matches!(
        state.caption.as_ref().map(|c| c.wait),
        Some(Wait::Trial { revealed: false })
    ) {
        return false;
    }
    let mut button = bevy::ecs::system::SystemState::<view::trial::HelpButton>::new(view);
    button
        .get(view)
        .unwrap()
        .consume(&mut state, event, &mut cursor)
}

fn mouse(
    #[cfg(feature = "client")] capture: Option<Res<crate::input::UiCapture>>,
    mut events: MessageReader<WindowEvent>,
    mut state: ResMut<StoryState>,
    clock: Res<Time<Virtual>>,
    #[cfg(feature = "client")] help: view::trial::HelpButton,
) {
    let listening = state
        .caption
        .as_ref()
        .is_some_and(|c| c.wait != Wait::Timed)
        || state.cinema.as_ref().is_some_and(|scene| scene.reading);
    #[cfg(feature = "client")]
    let listening = listening && !capture.as_ref().is_some_and(|c| c.console || c.modal);
    if clock.is_paused() || !listening {
        events.clear();
        state.click = None;
        return;
    }
    // Mouse motion during loading or between dialogues is discarded above.
    // Preserve event order only within this batch.
    #[cfg(feature = "client")]
    let mut cursor = None;
    for (event, _id) in events.read_with_id() {
        #[cfg(feature = "client")]
        if capture.as_ref().is_some_and(|c| c.consumed(_id.id))
            || help.consume(&mut state, event, &mut cursor)
        {
            continue;
        }
        match event {
            WindowEvent::MouseButtonInput(b)
                if b.state.is_pressed()
                    && matches!(b.button, MouseButton::Left | MouseButton::Right) =>
            {
                // Ctr.keyPressed2 is latched independently of keyPressed.
                if state.click.is_none() || b.button == MouseButton::Right {
                    state.click = Some(b.button);
                }
            }
            WindowEvent::WindowFocused(f) if !f.focused => state.click = None,
            WindowEvent::KeyboardFocusLost(_) => state.click = None,
            _ => {}
        }
    }
}

pub(crate) fn play(
    time: Res<Time<Fixed>>,
    (content, options): (Res<Content>, Res<GameOptions>),
    mut state: ResMut<StoryState>,
    mut requests: MessageReader<StoryRequest>,
    levels: Option<MessageReader<crate::play::LevelUp>>,
    (journey, room): (Option<Res<Journey>>, Option<Res<crate::room::Room>>),
    party: Option<Res<crate::play::PartyRules>>,
    mut commands: MessageWriter<StoryCommand>,
) {
    // Pers.repGood controls both the graveyard score and the epilogue.
    state.good_ending = journey.is_some_and(|j| j.campaign.read().objectives.reputation >= 70);
    state.phase += time.delta_secs() * REFERENCE_HZ;
    while state.phase >= 1. {
        state.phase -= 1.;
        state.frame(&content, &options, &mut commands);
    }
    if state.memorial || state.game_over() {
        requests.clear();
        return;
    }
    for request in requests.read() {
        let (request, origin) = match request {
            StoryRequest::FromRoom(source) => (&source.request, Some(source)),
            _ => (request, None),
        };
        if let StoryRequest::Message { id, down } = request {
            // Area titles come from the UI language pack, like arrived().
            if id.starts_with("map/") || content.texts.lines.contains_key(id) {
                state.message(id, *down, None);
            }
        } else if let StoryRequest::Script { id, owner } = request
            && let Some(steps) = content.programs.scripts.get(id)
            && steps.iter().all(|step| {
                step.frames == 0
                    && !matches!(
                        step.action,
                        Action::Line(..)
                            | Action::Dialog(_)
                            | Action::LandLevel(..)
                            | Action::ReadEnding
                    )
            })
        {
            // Script.start dispatches untimed programs in one pass, even
            // while another program is waiting for a dialogue click.
            for step in steps {
                state.execute(step, owner, origin, &mut commands);
            }
        } else {
            state.queue.push_back((request.clone(), origin.cloned()));
        }
    }
    if let Some(mut levels) = levels {
        for level in levels.read() {
            if level.owner == crate::play::PlayerId::HOST {
                state.message("levelUp", false, Some(level.level));
            }
        }
    }
    if state.running.is_none()
        && state.caption.is_none()
        && let Some((request, origin)) = state.queue.pop_front()
    {
        match request {
            StoryRequest::Script { id, owner } if content.programs.scripts.contains_key(&id) => {
                state.running = Some(Running {
                    origin,
                    script: id,
                    owner,
                    next: 0,
                    delay: 0,
                });
                state.next(&content, &options, &mut commands);
            }
            StoryRequest::TrialHelp => {
                if let Some(trial) = room.as_ref().and_then(|room| room.trial.as_deref()) {
                    state.show(&trial.id, 0, Wait::Trial { revealed: false }, &mut commands);
                }
            }
            StoryRequest::Dialog(id) if content.texts.lines.contains_key(&id) => {
                if options.dialogue {
                    state.show(&id, 0, Wait::Dialog, &mut commands);
                }
            }
            other => warn!("Missing tutorial data for {other:?}"),
        }
    }
    // A clinic transfer can start while the host is reading a guest's
    // pickup dialogue. Keep the scene visible until the host answers.
    if party.is_some()
        && state.departure.is_some()
        && state.caption.is_some()
        && !state.scripts_idle()
    {
        state.departure = Some(0.);
    }
}

pub(crate) fn install_simulation(app: &mut App) {
    actor::install(app);
    app.add_systems(
        FixedUpdate,
        play.in_set(StoryStep)
            .in_set(crate::play::Authority::Campaign)
            .run_if(resource_exists::<Content>),
    );
}

pub struct StoryPlugin;
impl Plugin for StoryPlugin {
    fn build(&self, app: &mut App) {
        install_mouse(app);
        install_simulation(app);
    }
}

pub fn load(app: &mut App, game: &Pack, language: &Pack) -> io::Result<()> {
    app.insert_resource(Content {
        programs: game.decode("story")?,
        texts: language.decode("story")?,
    })
    .add_plugins(StoryPlugin);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        SIMULATION_HZ,
        input::{Controls, ControlsPlugin},
    };
    use bevy::{
        input::{ButtonState, mouse::MouseButtonInput},
        time::TimeUpdateStrategy,
    };
    use std::time::Duration;

    fn script_world(programs: Programs) -> (World, Schedule) {
        let mut world = World::new();
        world.insert_resource(Content {
            programs: programs.into(),
            texts: default(),
        });
        world.init_resource::<Time<Fixed>>();
        world.init_resource::<GameOptions>();
        world.init_resource::<StoryState>();
        world.init_resource::<Messages<StoryRequest>>();
        world.init_resource::<Messages<StoryCommand>>();
        world.init_resource::<Messages<crate::play::LevelUp>>();
        let mut schedule = Schedule::default();
        schedule.add_systems(play);
        (world, schedule)
    }

    #[cfg(feature = "coop")]
    #[test]
    fn a_guest_script_waits_for_the_host_and_sends_only_the_switch_back() {
        let mut programs = Programs::default();
        programs.scripts.insert(
            "diary".into(),
            [
                Action::Dialog("note".into()),
                Action::Command(StoryCommand::SetOpen("this".into(), true)),
                Action::Command(StoryCommand::Xp(5000)),
            ]
            .map(|action| Step { frames: 0, action })
            .into(),
        );
        let (mut world, mut schedule) = script_world(programs);
        let origin = Arc::new(RoomScript {
            region: "sewer".into(),
            at: [2, 3, 0],
            request: StoryRequest::Script {
                id: "diary".into(),
                owner: "gate".into(),
            },
        });
        world.write_message(StoryRequest::FromRoom(origin.clone()));
        schedule.run(&mut world);
        let mut state = world.resource_mut::<StoryState>();
        assert!(state.caption.is_some() && state.room_commands.is_empty());
        state.click = Some(MouseButton::Right);
        state.phase = 2.;
        schedule.run(&mut world);
        assert_eq!(
            world
                .resource_mut::<Messages<StoryCommand>>()
                .drain()
                .collect::<Vec<_>>(),
            [StoryCommand::Note("note".into()), StoryCommand::Xp(5000)]
        );
        let [(source, command)] = world.resource::<StoryState>().room_commands.as_slice() else {
            panic!("missing switch command");
        };
        assert!(Arc::ptr_eq(source, &origin));
        assert_eq!(*command, StoryCommand::SetOpen("gate".into(), true));
    }

    #[test]
    fn untimed_exit_runs_in_order_during_a_dialogue_without_taking_its_clock() {
        let mut programs = Programs::default();
        let step = |action| Step { frames: 0, action };
        programs.scripts.insert(
            "talk".into(),
            vec![
                step(Action::Dialog("line".into())),
                step(Action::Command(StoryCommand::Passed)),
            ],
        );
        programs.scripts.insert(
            "exit".into(),
            vec![
                step(Action::Command(StoryCommand::Refill)),
                step(Action::Command(StoryCommand::UpLand)),
                step(Action::Command(StoryCommand::SetActive(
                    "this".into(),
                    false,
                ))),
                step(Action::Command(StoryCommand::Passed)),
            ],
        );
        let (mut world, mut schedule) = script_world(programs);
        for (id, owner) in [("talk", "speaker"), ("exit", "sensor")] {
            world.write_message(StoryRequest::Script {
                id: id.into(),
                owner: owner.into(),
            });
            schedule.run(&mut world);
        }
        let output: Vec<_> = world
            .resource_mut::<Messages<StoryCommand>>()
            .drain()
            .collect();
        assert_eq!(
            output,
            [
                StoryCommand::Note("line".into()),
                StoryCommand::Refill,
                StoryCommand::UpLand,
                StoryCommand::SetActive("sensor".into(), false),
                StoryCommand::Passed,
            ]
        );
        let state = world.resource::<StoryState>();
        assert!(state.running_for("speaker") && state.caption.is_some());
        assert!(state.queue.is_empty());
    }

    #[cfg(feature = "client")]
    #[test]
    fn fades_between_script_ticks_do_not_advance_the_transfer() {
        let mut state = StoryState {
            phase: 0.5,
            black: 1.,
            fade: -0.25,
            ..default()
        };
        assert_eq!(state.blackout(), 0.875);
        assert!(state.input_blocked());

        state.departure = Some(0.99);
        assert!(state.blackout() > 0.99 && state.blackout() < 1.);
        assert!(!state.departed());
    }

    #[cfg(feature = "client")]
    #[test]
    fn memorial_keeps_the_room_visible_and_owns_the_hint_after_death() {
        let mut state = StoryState::loaded(true);
        state.defeat = 135.;
        state.depart();
        state.show_memorial("hardDie2");
        state.countdown(3);
        assert_eq!(state.hint.id, "hardDie2");
        assert_eq!(state.hint.remaining, 10_000);
        assert_eq!(state.pose(), Some((Clip::Die, 39)));
        assert_eq!(state.defeat_clock().unwrap().opacity(), 0.);
        assert_eq!(state.blackout(), 0.);
        assert!(state.input_blocked() && !state.can_save());
    }

    #[test]
    fn final_control_on_cannot_cancel_a_land_transfer() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = World::new();
        world.init_resource::<Messages<StoryCommand>>();
        world
            .run_system_once(|mut out: MessageWriter<StoryCommand>| {
                let content = Content {
                    programs: default(),
                    texts: default(),
                };
                let options = GameOptions::default();
                // An earlier script's blackout does not advance exitStep.
                let mut state = StoryState {
                    black: 1.,
                    ..default()
                };
                // zebraWay releases control immediately after its accepted
                // gotoLand, while the departure fade is still in progress.
                let script = [
                    Action::Command(StoryCommand::GoToLand {
                        id: "covert".into(),
                        quick: false,
                        encounter: Some("encounter_way".into()),
                        passed: false,
                    }),
                    Action::Control(true),
                ];
                for action in script {
                    let step = Step { action, frames: 0 };
                    state.execute(&step, "", None, &mut out);
                    if step.destination().is_some() {
                        state.depart();
                    }
                }
                assert!(state.input_blocked());
                for _ in 0..66 {
                    state.frame(&content, &options, &mut out);
                }
                assert!(!state.departed());
                state.frame(&content, &options, &mut out);
                assert!(state.departed());
                assert!(!state.can_save());
            })
            .unwrap();
        assert_eq!(
            world
                .resource_mut::<Messages<StoryCommand>>()
                .drain()
                .collect::<Vec<_>>(),
            [StoryCommand::GoToLand {
                id: "covert".into(),
                quick: false,
                encounter: Some("encounter_way".into()),
                passed: false,
            }]
        );
    }

    #[test]
    #[ignore = "requires the compiled finale and language packs"]
    fn failed_finale_waits_for_a_fresh_click_then_only_opens_load() {
        use bevy::ecs::system::RunSystemOnce;
        #[cfg(feature = "client")]
        {
            let art = &crate::content::VECTOR;
            assert!(art.roots.contains_key("scene/gameover/001"));
        }
        for lang in crate::content::LANGUAGES {
            let content = Content {
                programs: crate::content::test_game().decode("story").unwrap(),
                texts: Pack::language(crate::content::TEST_ROOT, lang)
                    .unwrap()
                    .decode("story")
                    .unwrap(),
            };
            let lines = &content.texts.lines["end_bad"];
            assert_eq!(lines.len(), 1);
            assert!(lines[0].parts.iter().any(|p| matches!(p, data::Part::Name)));
            let mut world = World::new();
            world.init_resource::<Messages<StoryCommand>>();
            world
                .run_system_once(move |mut out: MessageWriter<StoryCommand>| {
                    let mut story = StoryState {
                        defeat: 150.,
                        click: Some(MouseButton::Left),
                        ..default()
                    };
                    story.fail_finale();
                    let options = GameOptions::default();
                    for _ in 0..60 {
                        story.good_ending = true;
                        assert!(story.game_over() && !story.can_save());
                        story.frame(&content, &options, &mut out);
                    }
                    let scene = story.cinema.as_ref().unwrap();
                    assert!(scene.reading && scene.ending == "end_bad");
                    assert_eq!(story.black, 0.);
                    story.click = Some(MouseButton::Left);
                    for _ in 0..300 {
                        story.frame(&content, &options, &mut out);
                    }
                    assert!(story.game_over() && story.input_blocked() && !story.hud);
                    #[cfg(feature = "client")]
                    assert!(story.can_reopen_load());
                })
                .unwrap();
            let commands: Vec<_> = world
                .resource_mut::<Messages<StoryCommand>>()
                .drain()
                .collect();
            assert_eq!(commands, [StoryCommand::Pip(5, 1)]);
        }
    }

    #[test]
    #[ignore = "requires the compiled storm handoff"]
    fn storm_handoff_blocks_manual_travel_until_the_next_quest_even_when_skipping() {
        use bevy::ecs::system::RunSystemOnce;
        let content = Content::test_programs();
        let mut world = World::new();
        world.init_resource::<Messages<StoryCommand>>();
        world
            .run_system_once(move |mut out: MessageWriter<StoryCommand>| {
                for dialogue in [true, false] {
                    let options = GameOptions {
                        dialogue,
                        ..default()
                    };
                    let mut state = StoryState {
                        running: Some(Running {
                            origin: None,
                            script: "npc/steel/dialStorm5".into(),
                            owner: "speaker".into(),
                            next: 0,
                            delay: 0,
                        }),
                        ..default()
                    };
                    let mut showed = false;
                    for _ in 0..90 {
                        if state.caption.is_some() {
                            state.click = Some(MouseButton::Right);
                        }
                        state.frame(&content, &options, &mut out);
                        if state.camera_target.is_some() && state.control {
                            showed = true;
                            assert!(state.running_for("speaker") && !state.can_travel());
                        }
                    }
                    assert!(showed && state.can_travel() && state.camera_target.is_none());
                }
            })
            .unwrap();
        let rewards = world
            .resource_mut::<Messages<StoryCommand>>()
            .drain()
            .filter(|cmd| matches!(cmd, StoryCommand::Quest(id) if id == "storyFbattle"))
            .count();
        assert_eq!(rewards, 2);
    }

    #[test]
    #[ignore = "requires the compiled fall sequence and language packs"]
    fn ending_pages_and_fall_frames_obey_script_stops() {
        let programs: Programs = crate::content::test_game().decode("story").unwrap();
        let mut state = StoryState::default();
        let mut stops = Vec::new();
        let mut music = Vec::new();
        for step in &programs.scripts["lp_fall"] {
            if let Action::Command(StoryCommand::Music(_, n)) = &step.action {
                music.push(n.map(|v| v.get()));
            }
            if let Action::Scene(segment) = &step.action {
                state.show_scene(*segment);
                if let Some(playback) = &mut state.cinema {
                    assert!(!state.control && !state.hud);
                    for _ in 0..300 {
                        playback.advance();
                    }
                    stops.push((playback.clip.scene, playback.clip.frame));
                }
            }
        }
        assert_eq!(music, [Some(1), None]);
        use data::Scene::{Thunder1, Thunder2, Thunder3};
        // lp_fall first opens Thunder2 under black and starts it again
        // after music_fall_2. The subsequent command resumes on frame 3.
        assert_eq!(
            stops,
            [
                (Thunder1, 210),
                (Thunder2, 2),
                (Thunder2, 2),
                (Thunder2, 31),
                (Thunder3, 2),
                (Thunder3, 50),
                (Thunder3, 270)
            ]
        );
        assert!(state.control && state.hud && state.cinema.is_none());
        for lang in crate::content::LANGUAGES {
            let texts: Texts = Pack::language(crate::content::TEST_ROOT, lang)
                .unwrap()
                .decode("story")
                .unwrap();
            for good in [false, true] {
                state.good_ending = good;
                state.show_scene(Some(data::SceneClip {
                    scene: data::Scene::Endgame,
                    frame: 1,
                    stop: 1,
                }));
                let screen = state.cinema.as_mut().unwrap();
                let key = if good { "end_good" } else { "end_norm" };
                assert_eq!(screen.ending, key);
                screen.reading = true;
                assert!(!screen.read_page(None, &texts));
                let pages = texts.lines[key].len();
                assert!(pages > 1);
                for n in 1..=pages {
                    assert_eq!(
                        screen.read_page(Some(MouseButton::Left), &texts),
                        n == pages
                    );
                }
                assert!(!screen.reading);
                state.show_scene(None);
            }
        }
    }

    #[cfg(feature = "client")]
    #[test]
    fn tutorial_waits_for_script_while_load_preserves_hud() {
        let intro = StoryState::tutorial();
        assert!(!intro.hud && intro.input_blocked());
        assert!(intro.hint.id.is_empty());
        assert_eq!((intro.black, intro.fade), (1., 0.));
        for saved in [false, true] {
            let mut state = StoryState::loaded(saved);
            state.depart_in_blackout();
            assert_eq!(state.hud, saved);
        }
    }

    #[test]
    #[ignore = "requires the compiled tutorial programs and language pack"]
    fn timed_opening_then_single_lines_and_terminal_clicks() {
        use MouseButton::{Left, Right};
        let mut app = App::new();
        app.world_mut().spawn(Controls::default());
        app.add_plugins((MinimalPlugins, ControlsPlugin))
            .insert_resource(StoryState::tutorial())
            .add_message::<StoryRequest>()
            .add_message::<StoryCommand>()
            .insert_resource(Time::<Fixed>::from_hz(f64::from(SIMULATION_HZ)))
            .insert_resource(TimeUpdateStrategy::ManualDuration(
                Duration::from_secs(1) / 16,
            ));
        let game = crate::content::test_game();
        let language = Pack::language(crate::content::TEST_ROOT, "zh").unwrap();
        load(&mut app, game, &language).unwrap();
        app.update();
        let mut commands = Vec::new();
        let mut advance = |app: &mut App, frames, button| {
            if let Some(button) = button {
                for state in [ButtonState::Pressed, ButtonState::Released] {
                    app.world_mut().write_message(WindowEvent::MouseButtonInput(
                        MouseButtonInput {
                            button,
                            state,
                            window: Entity::PLACEHOLDER,
                        },
                    ));
                }
            }
            for _ in 0..frames {
                app.update();
                commands.extend(
                    app.world_mut()
                        .resource_mut::<Messages<StoryCommand>>()
                        .drain(),
                );
            }
            let state = app.world().resource::<StoryState>();
            state.caption.as_ref().map(|c| c.index)
        };
        let script = |id: &str| StoryRequest::Script {
            id: id.into(),
            owner: "area".into(),
        };
        // Disabling pickup lessons must not suppress trWalk, scripted
        // rewards, terminal conversations or the checkpoint unlock below.
        app.world_mut().resource_mut::<GameOptions>().training = false;
        assert!(!app.world().resource::<StoryState>().hud);
        app.world_mut().write_message(script("beginBeg"));
        advance(&mut app, 16, None);
        assert_eq!(
            app.world().resource::<StoryState>().pose(),
            Some((Clip::Die, 39))
        );
        assert_eq!(advance(&mut app, 32, None), Some(0));
        assert_eq!(advance(&mut app, 1, Some(Right)), Some(0));
        advance(&mut app, 11 * 16, None);
        assert!(app.world().resource::<StoryState>().control);
        assert_eq!(app.world().resource::<StoryState>().hint.id, "trWalk");
        app.world_mut().write_message(script("beginMtn"));
        assert_eq!(advance(&mut app, 5 * 16, None), Some(2));
        assert_eq!(advance(&mut app, 36, Some(Left)), Some(3));
        assert_eq!(advance(&mut app, 1, Some(Right)), Some(4));
        for _ in 0..3 {
            advance(&mut app, 1, Some(Left));
        }
        advance(&mut app, 20, None);
        assert!(app.world().resource::<StoryState>().hud);
        app.world_mut()
            .write_message(StoryRequest::Dialog("begDialInvent".into()));
        assert_eq!(advance(&mut app, 1, None), Some(0));
        assert_eq!(advance(&mut app, 1, Some(Left)), Some(1));
        assert_eq!(advance(&mut app, 1, Some(Right)), None);
        assert!(app.world().resource::<StoryState>().control);
        assert!(crate::local::<Controls>(app.world()).edges().is_empty());

        // A right click advances one scripted line. The two-second quest
        // reward then runs before the information panel opens.
        app.world_mut().write_message(script("beginUp"));
        assert_eq!(advance(&mut app, 2, None), Some(0));
        assert_eq!(advance(&mut app, 1, Some(Right)), Some(1));
        assert_eq!(advance(&mut app, 1, Some(Left)), Some(2));
        assert_eq!(advance(&mut app, 1, Some(Left)), None);
        assert_eq!(advance(&mut app, 29, None), None);
        assert_eq!(advance(&mut app, 4, None), Some(3));
        assert_eq!(advance(&mut app, 1, Some(Left)), Some(4));
        advance(&mut app, 1, Some(Left));
        assert!(!app.world().resource::<StoryState>().can_save());
        advance(&mut app, 3, None);
        assert!(app.world().resource::<StoryState>().can_save());

        // Skipping the whole conversation must still grant all three quests.
        app.world_mut().write_message(script("beginStory"));
        assert_eq!(advance(&mut app, 2, None), Some(0));
        assert_eq!(advance(&mut app, 1, Some(Left)), Some(1));
        assert_eq!(advance(&mut app, 1, Some(Right)), None);
        advance(&mut app, 4, None);
        assert!(app.world().resource::<StoryState>().can_save());
        let content = app.world().resource::<Content>();
        let arrival = content.programs.scripts.iter().find(|(_, steps)| {
            matches!(&steps[0].action, Action::Dialog(id) if id == "surfDialFirst")
        }).unwrap().0.clone();
        app.world_mut().resource_mut::<GameOptions>().dialogue = false;
        app.world_mut().write_message(script(&arrival));
        assert_eq!(advance(&mut app, 3, None), None);
        use StoryCommand::*;
        assert!(commands.contains(&Note("storyDial1".into())));
        assert!(!commands.contains(&Note("surfDialFirst".into())));
        assert!(commands.contains(&Unlock("begDoor".into())));
        assert!(commands.contains(&Stage("toExit".into(), 1)));
        for id in ["storyContact", "storyFind", "storyMain"] {
            assert!(commands.contains(&Quest(id.into())));
        }
    }
}
