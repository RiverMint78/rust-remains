//! Each window owns its prompt. Only the host submits commands to gameplay.
mod commands;
mod overlay;
use super::{PlayerId, UiFont, ViewOf};
use crate::{
    play::debug::{self, ResetRoom},
    room::Language,
};
use bevy::{prelude::*, window::WindowEvent};
use std::collections::VecDeque;

const COMMANDS: &[&str] = &[
    "ap",
    "caps",
    "clear",
    "combat_mana",
    "debug",
    "enemies",
    "help",
    "hp",
    "kill",
    "level",
    "mana",
    "perk",
    "rad",
    "recover",
    "refill",
    "room",
    "rooms",
    "skill",
    "tp",
    "vision",
    "xp",
];
const LINES: usize = 128;
const FONT: f32 = 15.;
const ROW: f32 = 18.;
const INSET: f32 = 10.;

fn panel_height(height: f32) -> f32 {
    let rows = ((height * 0.75 - INSET) / ROW).round().max(1.);
    rows * ROW + INSET
}

#[derive(Resource, Default)]
pub(crate) struct Console {
    pub(crate) open: bool,
    debug: bool,
    vision: bool,
    panel: overlay::Panel,
    dirty: bool,
    line: String,
    caret: usize,
    blink: f32,
    history: VecDeque<String>,
    recall: Option<usize>,
    draft: String,
    completion: Option<Completion>,
    pending: Vec<String>,
    output: VecDeque<String>,
}

struct Completion {
    choices: Vec<String>,
    index: usize,
}

#[derive(Message)]
pub(crate) struct Notice(pub(crate) &'static str);

#[derive(Component)]
struct Prompt(Entity);

pub(super) fn install(app: &mut App) {
    debug::install(app);
    install_view(app);
    app.add_systems(PreUpdate, |world: &mut World| {
        if !world.resource::<Console>().pending.is_empty()
            || !world.resource::<Messages<Notice>>().is_empty()
        {
            world.resource_scope(|world, mut prompt: Mut<Console>| {
                prompt.apply(world, PlayerId::HOST);
            });
        }
    });
}

pub(super) fn install_view(app: &mut App) {
    app.add_systems(Update, (setup, display).chain());
}

pub(crate) fn toggle(event: &WindowEvent) -> bool {
    matches!(event, WindowEvent::KeyboardInput(k) if k.key_code == KeyCode::Backquote && k.state.is_pressed() && !k.repeat)
}

impl Console {
    fn advance_caret(&mut self, seconds: f32) -> bool {
        let visible = self.blink < 0.5;
        self.blink = (self.blink + seconds).fract();
        visible != (self.blink < 0.5)
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
        self.completion = None;
        self.recall = None;
        self.line.clear();
        self.caret = 0;
    }

    #[cfg(feature = "coop")]
    pub(super) fn capture(&mut self, seat: PlayerId, event: &WindowEvent) -> bool {
        if !self.open && !toggle(event) {
            return false;
        }
        self.read_for(seat, event);
        true
    }

    pub(crate) fn read(&mut self, event: &WindowEvent) {
        self.read_for(PlayerId::HOST, event);
    }

    fn read_for(&mut self, seat: PlayerId, event: &WindowEvent) {
        let WindowEvent::KeyboardInput(k) = event else {
            return;
        };
        if !k.state.is_pressed() {
            return;
        }
        self.blink = 0.;
        self.dirty = true;
        if toggle(event) {
            if self.open {
                self.close();
            } else {
                self.open = true;
            }
            return;
        }
        if !self.open {
            return;
        }
        if k.key_code != KeyCode::Tab {
            self.completion = None;
        }
        match k.key_code {
            KeyCode::Escape => self.close(),
            KeyCode::Tab if !k.repeat => self.complete(seat),
            KeyCode::ArrowUp | KeyCode::ArrowDown => self.recall(k.key_code == KeyCode::ArrowUp),
            KeyCode::ArrowLeft => self.caret = self.caret.saturating_sub(1),
            KeyCode::ArrowRight => self.caret = (self.caret + 1).min(self.line.len()),
            KeyCode::Home => self.caret = 0,
            KeyCode::End => self.caret = self.line.len(),
            KeyCode::Backspace if self.caret > 0 => {
                self.caret -= 1;
                self.line.remove(self.caret);
            }
            KeyCode::Delete if self.caret < self.line.len() => {
                self.line.remove(self.caret);
            }
            KeyCode::Enter | KeyCode::NumpadEnter if !k.repeat => {
                let cmd = self.line.trim().to_ascii_lowercase();
                if !cmd.is_empty() {
                    if self.history.back() != Some(&cmd) {
                        if self.history.len() == 32 {
                            self.history.pop_front();
                        }
                        self.history.push_back(cmd.clone());
                    }
                    self.pending.push(cmd);
                }
                self.line.clear();
                self.recall = None;
                self.caret = 0;
            }
            _ => {
                // The grammar is ASCII, so the byte cursor is also a character index.
                for c in k.text.as_deref().unwrap_or("").chars() {
                    if self.line.len() < 96
                        && (c.is_ascii_graphic() || c == ' ')
                        && !matches!(c, '`' | '~')
                    {
                        self.line.insert(self.caret, c.to_ascii_lowercase());
                        self.caret += 1;
                    }
                }
            }
        }
    }

    fn recall(&mut self, up: bool) {
        if self.history.is_empty() {
            return;
        }
        let index = self.recall.unwrap_or(self.history.len());
        if self.recall.is_none() {
            self.draft.clone_from(&self.line);
        }
        let index = if up {
            index.saturating_sub(1)
        } else {
            index + 1
        };
        self.recall = (index < self.history.len()).then_some(index);
        self.line
            .clone_from(self.history.get(index).unwrap_or(&self.draft));
        self.caret = self.line.len();
    }

    fn complete(&mut self, seat: PlayerId) {
        if let Some(tab) = &mut self.completion {
            tab.index = (tab.index + 1) % tab.choices.len();
        } else {
            let prefix = self.line.trim_start();
            let (name, partial) = prefix.split_once(' ').unwrap_or(("", prefix));
            let words: &[&str] = match name {
                "" if seat != PlayerId::HOST => &["debug"],
                "debug" => &["on", "off"],
                _ if seat != PlayerId::HOST => return,
                "" => COMMANDS,
                "room" => &["info", "reset"],
                "hp" | "mana" | "combat_mana" | "ap" | "rad" => &["max"],
                "kill" => &["nearest", "all"],
                "rooms" => &["phoenix"],
                "vision" => &["on", "off"],
                "tp" => &[
                    "cursor",
                    "spawn",
                    "checkpoint",
                    "room ",
                    "debug_quests",
                    "camp",
                ],
                _ => return,
            };
            let choices: Vec<_> = words
                .iter()
                .filter(|s| s.starts_with(partial.trim_start()))
                .map(|s| {
                    if name.is_empty() {
                        format!("{s} ")
                    } else {
                        format!("{name} {s}")
                    }
                })
                .collect();
            if choices.is_empty() {
                return;
            }
            self.completion = Some(Completion { choices, index: 0 });
        }
        let tab = self.completion.as_ref().unwrap();
        self.line.clone_from(&tab.choices[tab.index]);
        self.caret = self.line.len();
        if tab.choices.len() == 1 {
            self.completion = None;
        }
    }

    fn print(&mut self, text: &str) {
        self.dirty = true;
        for line in text.lines() {
            if self.output.len() == LINES {
                self.output.pop_front();
            }
            self.output.push_back(
                line.chars()
                    .map(|c| {
                        if c.is_ascii_graphic() || c == ' ' {
                            c
                        } else {
                            '?'
                        }
                    })
                    .collect(),
            );
        }
    }

    pub(super) fn apply(&mut self, room: &mut World, seat: PlayerId) {
        let host = seat == PlayerId::HOST;
        if host && !room.resource::<Messages<Notice>>().is_empty() {
            room.resource_scope(|world, mut notices: Mut<Messages<Notice>>| {
                let language = world.resource::<Language>();
                for Notice(key) in notices.drain() {
                    self.print(&language.0[key].0);
                }
            });
        }
        for line in std::mem::take(&mut self.pending) {
            self.print(&format!("> {line}"));
            let lang = &room.resource::<Language>().0;
            let mut words = line.split_whitespace();
            match words.next() {
                Some(name @ ("debug" | "vision")) if host || name == "debug" => {
                    let toggle = if name == "debug" {
                        &mut self.debug
                    } else {
                        &mut self.vision
                    };
                    *toggle = match (words.next(), words.next()) {
                        (None, _) => !*toggle,
                        (Some("on"), None) => true,
                        (Some("off"), None) => false,
                        _ => {
                            self.print(&lang["console/invalid"].0);
                            continue;
                        }
                    };
                    let state = if *toggle { "on" } else { "off" };
                    self.print(&format!("{name}={state}"));
                }
                _ if !host => self.print(&lang["console/unavailable"].0),
                _ if line == "clear" => self.output.clear(),
                _ if line == "help" => self.print(&lang["console/help"].0.replace('|', "\n")),
                _ if line == "room reset" => {
                    room.write_message(ResetRoom);
                }
                _ => {
                    let reply = room
                        .run_system_cached_with(commands::execute, line)
                        .unwrap();
                    self.print(&reply);
                }
            }
        }
        if host && room.resource::<debug::FullVision>().0 != self.vision {
            room.resource_mut::<debug::FullVision>().0 = self.vision;
        }
    }
}

fn setup(
    mut commands: Commands,
    font: Res<UiFont>,
    cameras: Query<(Entity, &ViewOf), Added<Camera2d>>,
) {
    for (camera, window) in &cameras {
        commands.spawn((
            Prompt(window.0),
            ViewOf(camera),
            UiTargetCamera(camera),
            GlobalZIndex(2000),
            Node {
                position_type: PositionType::Absolute,
                width: percent(100.),
                overflow: Overflow::clip(),
                ..default()
            },
            Visibility::Hidden,
            BackgroundColor(Color::srgba(0.005, 0.038, 0.021, 0.85)),
            children![(
                Node {
                    position_type: PositionType::Absolute,
                    left: px(14.),
                    right: px(14.),
                    bottom: px(INSET),
                    ..default()
                },
                Text::default(),
                font.prompt(FONT),
                bevy::text::LineHeight::RelativeToFont(ROW / FONT),
                TextColor(Color::srgb_u8(108, 247, 146)),
            )],
        ));
    }
}

fn display(
    mut commands: Commands,
    time: Res<Time<Real>>,
    fixed: Res<Time<Fixed>>,
    font: Res<UiFont>,
    mut single: Option<ResMut<Console>>,
    windows: Query<&Window>,
    #[cfg(feature = "coop")] mut controls: Query<&mut super::seat::Controls>,
    mut panels: Query<(
        &Prompt,
        &UiTargetCamera,
        &mut Node,
        &mut Visibility,
        &Children,
    )>,
    mut texts: Query<&mut Text>,
) {
    for (prompt, target, mut node, mut visibility, children) in &mut panels {
        let window = windows.get(prompt.0).unwrap();
        let console = single.as_deref_mut();
        #[cfg(feature = "coop")]
        let console = controls
            .get_mut(prompt.0)
            .ok()
            .map(|c| &mut c.into_inner().console)
            .or(console);
        let console = console.unwrap();
        console.panel.show(
            &mut commands,
            target.0,
            console.debug,
            &font,
            time.delta(),
            &fixed,
        );
        visibility.set_if_neq(if console.open {
            Visibility::Visible
        } else {
            Visibility::Hidden
        });
        if !console.open {
            continue;
        }
        let height = px(panel_height(
            window.height() / crate::hud::scale_factor(window.size()),
        ));
        if node.height != height {
            node.height = height;
        }
        let blinked = console.advance_caret(time.delta_secs());
        if !std::mem::take(&mut console.dirty) && !blinked {
            continue;
        }
        let mut text = texts.get_mut(children[0]).unwrap();
        let mut buffer = String::new();
        for line in &console.output {
            buffer.push_str(line);
            buffer.push('\n');
        }
        buffer.push_str("> ");
        buffer.push_str(&console.line[..console.caret]);
        buffer.push(if console.blink < 0.5 { '_' } else { ' ' });
        buffer.push_str(&console.line[console.caret..]);
        if let Some(tab) = &console.completion {
            buffer.push('\n');
            buffer.push_str(&tab.choices.join("  "));
        }
        if text.0 != buffer {
            text.0 = buffer;
        }
    }
}

#[test]
fn guest_prompt_never_dispatches_campaign_commands() {
    let mut room = World::new();
    let mut lang = Language::default();
    lang.0.insert(
        "console/unavailable".into(),
        ("Denied".into(), String::new()),
    );
    room.insert_resource(lang);
    room.init_resource::<Messages<ResetRoom>>();
    let mut guest = Console {
        pending: ["debug on", "room reset", "vision on", "tp camp", "hp max"]
            .map(String::from)
            .into(),
        ..default()
    };
    guest.apply(&mut room, PlayerId(1));
    assert!(guest.debug && !guest.vision);
    assert_eq!(guest.output.iter().filter(|s| *s == "Denied").count(), 4);
    assert!(room.resource::<Messages<ResetRoom>>().is_empty());
    guest.complete(PlayerId(1));
    assert_eq!(guest.line, "debug ");
}

#[test]
fn completion_cycles_then_recalls_the_unfinished_line() {
    let mut prompt = Console {
        line: "room ".into(),
        ..default()
    };
    prompt.complete(PlayerId::HOST);
    assert_eq!(prompt.line, "room info");
    prompt.complete(PlayerId::HOST);
    assert_eq!(prompt.line, "room reset");
    prompt.history.push_back("hp max".into());
    prompt.recall(true);
    assert_eq!(prompt.line, "hp max");
    prompt.recall(false);
    assert_eq!(prompt.line, "room reset");
}

#[test]
fn completion_distinguishes_commands_from_their_arguments() {
    for (prefix, result) in [
        ("deb", "debug "),
        ("tp deb", "tp debug_quests"),
        ("kill a", "kill all"),
    ] {
        let mut prompt = Console {
            line: prefix.into(),
            ..default()
        };
        prompt.complete(PlayerId::HOST);
        assert_eq!(prompt.line, result);
    }
}
