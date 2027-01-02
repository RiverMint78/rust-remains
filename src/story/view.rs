//! visualGUI.dial, inform and mess at their authored stage positions.
use super::{
    Content, Hint, StoryState, Wait,
    data::{Line, Part, Texts},
};
use crate::vector::Artwork;
use crate::{
    client::{PlayerView, UiFont, ViewOf},
    input::{Action, Bindings, InputButton},
    pip::{Menu, OpenPanels},
    play::save::Loaded,
    room::Language,
};
use bevy::prelude::*;

mod dialog;
pub(crate) mod lesson;
mod rich;
mod scene;
pub(super) mod trial;
use dialog::Dialog;

pub(crate) struct StoryView;

impl Plugin for StoryView {
    fn build(&self, app: &mut App) {
        super::actor::install_view(app);
        app.init_resource::<lesson::Lessons>()
            .add_systems(Startup, setup)
            .add_observer(attach_curtain)
            .add_systems(Update, curtains)
            .add_systems(
                OpenPanels,
                (
                    lesson::collect.run_if(not(resource_exists::<crate::play::PartyRules>)),
                    lesson::display,
                )
                    .chain(),
            )
            .add_systems(Update, animate)
            .add_systems(Update, (redraw, scene::display).before(animate))
            .add_systems(Update, place_hint.after(redraw))
            .add_systems(Update, dialog::scroll.after(animate));
    }
}

#[derive(Resource)]
struct MouseFrames([Handle<Image>; 2]);

// The curtain covers gameplay, including the HUD. Story text stays above it.
const WORLD_CURTAIN: i32 = 24;

fn curtain_layer(state: &StoryState) -> i32 {
    if state.cinema.is_some() {
        scene::LAYER + 1
    } else {
        WORLD_CURTAIN
    }
}

#[derive(Component)]
struct Blackout;
#[derive(Component)]
struct Captions;
#[derive(Component)]
struct HintSpan;
#[derive(Component)]
struct HintText;

// GUI.messText uses the same inset from either edge of the display.
const HINT_INSET: f32 = 50.;
#[derive(Component)]
struct Continue;

fn setup(mut commands: Commands, server: Res<Artwork>) {
    commands.insert_resource(MouseFrames(
        ["story/mouse0", "story/mouse1"].map(|key| server.load(key)),
    ));
}

fn attach_curtain(event: On<Add<PlayerView>>, mut commands: Commands) {
    commands.spawn((
        Blackout,
        ViewOf(event.entity),
        UiTargetCamera(event.entity),
        GlobalZIndex(WORLD_CURTAIN),
        Node {
            position_type: PositionType::Absolute,
            width: percent(100.),
            height: percent(100.),
            ..default()
        },
        BackgroundColor(Color::NONE),
    ));
}

impl Texts {
    // Ctr.retKey prefers the configured keys, then the built-in mouse gesture.
    pub(crate) fn action_name(&self, keys: &Bindings, action: Action) -> String {
        let key = crate::input::rebind::binding(keys, action);
        if !key.is_empty() {
            return key;
        }
        keys.mouse_icon(action)
            .and_then(|name| self.mouse.get(name))
            .cloned()
            .unwrap_or_else(|| "???".into())
    }
}

impl Bindings {
    pub(crate) fn mouse_icon(&self, action: Action) -> Option<&'static str> {
        [
            (InputButton::Mouse(MouseButton::Left), "lmb"),
            (InputButton::Mouse(MouseButton::Right), "rmb"),
            (InputButton::Mouse(MouseButton::Middle), "mmb"),
            (InputButton::WheelUp, "scru"),
            (InputButton::WheelDown, "scrd"),
        ]
        .into_iter()
        .find(|(button, _)| self.0.get(button) == Some(&action))
        .map(|(_, name)| name)
    }
}

pub(super) fn key_name(id: &str, texts: &Texts, keys: &Bindings) -> String {
    use crate::input::rebind;
    let action = match rebind::action_for(id) {
        Some(Action::Hover) if rebind::hint(keys, Action::Hover).is_none() => Action::Jump,
        Some(action) => action,
        None => return "?".into(),
    };
    texts.action_name(keys, action)
}

const MINT: Color = Color::srgb_u8(0, 255, 153);
const YELLOW: Color = Color::srgb_u8(255, 255, 0);
const CRIMSON: Color = Color::srgb_u8(255, 35, 106);
const PLAYER_NAME: &str = "LP"; // Pers.persName at new game.
type Spans = Vec<(String, Color)>;

fn spawn_spans(parts: &mut ChildSpawnerCommands, font: &TextFont, spans: Spans, hint: bool) {
    for (text, color) in spans {
        let mut face = font.clone();
        if color == YELLOW {
            face.weight = FontWeight::BOLD;
        }
        let mut span = parts.spawn((TextSpan::new(text), face, UiFont::DENSE, TextColor(color)));
        if hint {
            span.insert(HintSpan);
        }
    }
}

impl Line {
    fn speech_style(&self, alicorn: bool) -> (&str, Color) {
        if self.info {
            ("", MINT)
        } else if alicorn && self.portrait.starts_with("lp") {
            ("lpa", CRIMSON)
        } else {
            (&self.portrait, MINT)
        }
    }
}

impl super::Caption {
    // GUI.dialText appends to the text already shown. Explicit script
    // commands may repeat and skip lines, unlike a sequential dialogue.
    fn block(&self, lines: &[Line], script: &[super::Step]) -> Vec<usize> {
        let mut commands = script.iter().rev().skip(1);
        let mut block: Vec<_> = std::iter::successors(Some(self.index), |&index| {
            if !lines[index].append {
                return None;
            }
            if self.wait == Wait::Dialog {
                return index.checked_sub(1);
            }
            commands.find_map(|step| match &step.action {
                super::Action::Line(id, i) if *id == self.id => Some(*i),
                _ => None,
            })
        })
        .collect();
        block.reverse();
        block
    }
}

#[test]
#[ignore = "requires compiled story and language packs"]
fn scripted_speech_uses_the_played_lines_and_current_portrait() {
    let programs: super::Programs = crate::content::test_game().decode("story").unwrap();
    for lang in crate::content::LANGUAGES {
        let texts: Texts = crate::content::Pack::language(crate::content::TEST_ROOT, lang)
            .unwrap()
            .decode("story")
            .unwrap();
        let lines = &texts.lines["dialFin5"];
        let player = lines
            .iter()
            .find(|line| line.portrait.starts_with("lp"))
            .unwrap();
        assert_eq!(player.speech_style(false), (player.portrait.as_str(), MINT));
        assert_eq!(player.speech_style(true), ("lpa", CRIMSON));
        assert_eq!(
            lines[0].speech_style(true),
            (lines[0].portrait.as_str(), MINT)
        );
        assert_eq!(
            texts.lines["alicornArmor"][0].speech_style(true),
            ("", MINT)
        );

        for (script, id, index, expected) in [
            ("smokeRollup", "dialSmoke", 4, &[1, 4][..]),
            ("beginMtn", "begDialCP", 2, &[0, 1, 2][..]),
        ] {
            let steps = &programs.scripts[script];
            let end = steps.iter().position(|step| {
                matches!(&step.action, super::Action::Line(key, i) if key == id && *i == index)
            }).unwrap();
            let caption = super::Caption {
                id: id.into(),
                index,
                wait: Wait::Line,
                age: 0,
            };
            let lines = &texts.lines[id];
            assert_eq!(caption.block(lines, &steps[..=end]), expected);
        }
    }
}

pub(crate) fn player_name(name: &str) -> &str {
    if name.is_empty() { PLAYER_NAME } else { name }
}

impl Content {
    fn spans(
        &self,
        parts: &[Part],
        keys: &Bindings,
        normal: Color,
        highlight: Color,
        brackets: bool,
        name: &str,
    ) -> impl Iterator<Item = (String, Color)> {
        parts.iter().map(move |part| match part {
            Part::Text(text) => (text.clone(), normal),
            Part::Highlight(text) => (text.clone(), highlight),
            Part::Name => (player_name(name).into(), normal),
            Part::Binding(id) => {
                let key = self.key_name(id, keys);
                (if brackets { format!("[{key}]") } else { key }, highlight)
            }
        })
    }

    pub(crate) fn initial_notes(&self) -> &[String] {
        &self.programs.initial_notes
    }

    pub(crate) fn remark(&self, id: &str, keys: &Bindings, name: &str) -> Option<String> {
        let line = fastrand::choice(self.texts.lines.get(id)?)?;
        Some(
            self.spans(&line.parts, keys, MINT, YELLOW, false, name)
                .map(|(text, _)| text)
                .collect(),
        )
    }

    /// The list needs just the headings, even in a late-game journal.
    pub(crate) fn note_heading(&self, id: &str, name: &str) -> Option<(String, u8)> {
        let (importance, title) = self.texts.notes.get(id)?;
        let expanded = (title.contains("@lp") || title.contains("&lp")).then(|| {
            title
                .replace("&lp", "@lp")
                .replace("@lp", player_name(name))
        });
        let raw = expanded.as_deref().unwrap_or(title);
        let title = raw
            .strip_prefix(" - ")
            .unwrap_or(raw)
            .chars()
            .take(60)
            .collect();
        Some((title, *importance))
    }

    /// Res.messText includes every line even if the dialogue was skipped.
    /// Expand the name as a text span, never as markup or a key binding.
    pub(crate) fn note(&self, id: &str, keys: &Bindings, name: &str, filter: bool) -> Spans {
        let (importance, _) = &self.texts.notes[id];
        let mut spans = Vec::new();
        for line in &self.texts.lines[id] {
            if !spans.is_empty() {
                spans.push(("\n".into(), MINT));
            }
            let mut color = MINT;
            if *importance == 1 {
                if line.portrait.is_empty() {
                    color = Color::srgb_u8(0, 126, 75);
                } else {
                    if line.portrait.starts_with("lp") {
                        color = Color::srgb_u8(138, 255, 208);
                    }
                    spans.push((" - ".into(), color));
                }
            }
            // PipPageInfo consumes the binding brackets as highlight markup.
            spans.extend(self.spans(
                line.reading(filter),
                keys,
                color,
                crate::pip::YELLOW,
                false,
                name,
            ));
        }
        spans
    }
}

#[test]
#[ignore = "requires the compiled language packs"]
fn a_saved_note_uses_the_current_language_filter() {
    for lang in crate::content::LANGUAGES {
        let story = Content {
            programs: default(),
            texts: crate::content::Pack::language(crate::content::TEST_ROOT, lang)
                .unwrap()
                .decode("story")
                .unwrap(),
        };
        let read = |filter| story.note("slNote1", &Bindings::default(), "", filter);
        let filtered = read(true);
        let original = read(false);
        assert_ne!(original, filtered);
        assert!(
            filtered
                .iter()
                .chain(&original)
                .all(|(text, _)| !text.contains('|'))
        );
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct Canvas<'w, 's> {
    window: Single<'w, 's, &'static Window, With<bevy::window::PrimaryWindow>>,
    data: Res<'w, Content>,
    art: Res<'w, Artwork>,
    font: Res<'w, UiFont>,
    keys: Res<'w, Bindings>,
    options: Res<'w, crate::options::GameOptions>,
    room: Res<'w, crate::room::Room>,
    player: crate::LocalActor<'w, 's, &'static crate::play::Vitals>,
}

impl Canvas<'_, '_> {
    fn picture(&self, key: &str) -> ImageNode {
        ImageNode {
            image_mode: bevy::ui::widget::NodeImageMode::Stretch,
            ..ImageNode::new(self.art.load(format!("story/{key}")))
        }
    }

    fn text<'a>(
        &self,
        parent: &mut ChildSpawnerCommands,
        node: Node,
        lines: impl IntoIterator<Item = &'a Line>,
        message: Option<&Hint>,
        size: f32,
    ) {
        let hint = message.is_some();
        let mut spans = Vec::new();
        for line in lines {
            if !spans.is_empty() {
                spans.push((
                    if line.info {
                        "\n\n".into()
                    } else {
                        "\n".into()
                    },
                    MINT,
                ));
            }
            spans.extend(self.data.spans(
                line.reading(self.options.filter_language),
                &self.keys,
                line.speech_style(self.player.alicorn && !hint).1,
                YELLOW,
                hint,
                &self.player.name,
            ));
        }
        if let Some(hint) = message
            && let Some(number) = hint.number
        {
            let separator = if hint.id.starts_with("map/") {
                " - "
            } else {
                "  "
            };
            spans.push((format!("{separator}{number}"), MINT));
        }
        self.draw_text(parent, node, spans, hint, size);
    }

    fn draw_text(
        &self,
        parent: &mut ChildSpawnerCommands,
        node: Node,
        spans: Spans,
        hint: bool,
        size: f32,
    ) {
        let font = self.font.text(size);
        let mut root = parent.spawn((
            node,
            Text::default(),
            font.clone(),
            UiFont::DENSE,
            TextLayout::new(
                if hint { Justify::Center } else { Justify::Left },
                LineBreak::WordOrCharacter,
            ),
        ));
        if hint {
            root.insert((HintText, Visibility::Hidden));
            root.insert(crate::client::InkOutline);
        }
        root.with_children(|parts| spawn_spans(parts, &font, spans, hint));
    }
}

fn land_level(lang: &Language, map: &str, recommended: u32, level: u32) -> Line {
    let label = |key: &str| &lang.0[key].0;
    let mut parts = vec![
        Part::Text(format!(
            "{}\n{}: ",
            label(&format!("map/{map}")),
            label("pip/recLevel")
        )),
        Part::Highlight(recommended.to_string()),
        Part::Text(format!("\n{}: ", label("pip/isperslvl"))),
        Part::Highlight(level.to_string()),
    ];
    if level < recommended {
        parts.push(Part::Text(format!("\n\n{}", label("pip/wrLevel"))));
    }
    Line {
        portrait: String::new(),
        append: false,
        info: true,
        parts: parts.into_boxed_slice(),
        unfiltered: None,
    }
}

fn redraw(
    mut commands: Commands,
    state: Res<StoryState>,
    lang: Res<Language>,
    mut loaded: MessageReader<Loaded>,
    mut last: Local<(u64, Vec2, i32, bool)>,
    nodes: Query<Entity, With<Captions>>,
    canvas: Canvas,
) {
    let size = canvas.window.size();
    if size.min_element() <= 0. {
        return;
    }
    let key = (
        state.revision,
        size,
        curtain_layer(&state),
        canvas.player.alicorn,
    );
    // Installing a fresh StoryState can repeat the previous revision number.
    if loaded.read().count() == 0
        && *last == key
        && !canvas.keys.is_changed()
        && !canvas.options.is_changed()
        && !lang.is_changed()
    {
        return;
    }
    *last = key;
    for node in &nodes {
        commands.entity(node).despawn();
    }
    if state.caption.is_none() && state.hint.id.is_empty() && state.hint.number.is_none() {
        return;
    }
    let lines = &canvas.data.texts.lines;
    commands
        .spawn((
            Captions,
            GlobalZIndex(curtain_layer(&state) + 1),
            Node {
                position_type: PositionType::Absolute,
                width: percent(100.),
                height: percent(100.),
                ..default()
            },
        ))
        .with_children(|parent| {
            if let Some(c) = &state.caption {
                if let Wait::Trial { revealed } = c.wait {
                    canvas.trial(parent, &lang, &c.id, revealed, Dialog::info(size));
                    return;
                }
                let prompt;
                let lines: &[Line] = if let Wait::LandLevel(minimum) = c.wait {
                    prompt = land_level(&lang, &c.id, minimum, canvas.player.progress.level);
                    std::slice::from_ref(&prompt)
                } else {
                    &lines[&c.id]
                };
                let line = &lines[c.index];
                let script = state.running.as_ref().map_or(&[][..], |run| {
                    &canvas.data.programs.scripts[&run.script][..run.next]
                });
                let portrait = line.speech_style(canvas.player.alicorn).0;
                let layout = if line.info {
                    Dialog::info(size)
                } else {
                    Dialog::speech(size, canvas.data.rect("mouse0")[0])
                };
                layout.panel(parent, &canvas, portrait, c.wait != Wait::Timed, |panel| {
                    layout.text(panel, |body| {
                        canvas.text(
                            body,
                            dialog::text_block(),
                            c.block(lines, script).into_iter().map(|i| &lines[i]),
                            None,
                            16. * layout.unit,
                        );
                    });
                });
            } else {
                let mut node = Node {
                    position_type: PositionType::Absolute,
                    left: px(275.),
                    right: px(275.),
                    ..default()
                };
                if state.hint.down {
                    node.bottom = px(HINT_INSET);
                } else {
                    node.top = px(HINT_INSET);
                }
                if state.hint.id.is_empty()
                    && let Some(number) = state.hint.number
                {
                    canvas.draw_text(parent, node, vec![(number.to_string(), MINT)], true, 20.);
                } else if let Some(hint) = lines.get(&state.hint.id) {
                    canvas.text(parent, node, hint, Some(&state.hint), 20.);
                } else if let Some((name, _)) = lang.0.get(&state.hint.id) {
                    let title = match state.hint.number {
                        Some(floor) => format!("{name} - {floor}"),
                        None => name.clone(),
                    };
                    canvas.draw_text(parent, node, vec![(title, MINT)], true, 20.);
                }
            }
        });
}

fn place_hint(
    hint: Single<(&ComputedNode, &mut Node, &mut Visibility), With<HintText>>,
    state: Res<StoryState>,
    room: Res<crate::room::Room>,
    journey: Res<crate::play::Journey>,
    hud: Res<crate::room::HudArt>,
) {
    let (layout, mut node, mut visibility) = hint.into_inner();
    // Allow the language and the actual bindings to determine line wrapping
    // before the first visible frame, including after a controls change.
    let height = layout.size().y * layout.inverse_scale_factor();
    if height == 0. {
        return;
    }
    visibility.set_if_neq(Visibility::Inherited);
    if state.hint.down {
        return;
    }
    // Keep the room title above the boss frame even when the encounter
    // starts a few ticks after entry. Use the actual localized line height.
    let top = if journey.boss_fight() || room.has_live_boss() {
        ((hud.0["boss_frame"][1] - height) * 0.5).clamp(0., HINT_INSET)
    } else {
        HINT_INSET
    };
    if node.top != px(top) {
        node.top = px(top);
    }
}

// A recall affects the operator's screen, never another player in the room.
// No local host or open story panel is required in a guest's room.
fn curtains(
    state: Res<StoryState>,
    cameras: Query<&PlayerView>,
    players: Query<&crate::play::Vitals>,
    mut masks: Query<(&ViewOf, &mut BackgroundColor, &mut GlobalZIndex), With<Blackout>>,
) {
    for (camera, mut color, mut layer) in &mut masks {
        let view = cameras.get(camera.0).unwrap();
        let script = state.for_actor(view.seat);
        let recall = players
            .get(view.operator)
            .ok()
            .and_then(|stats| stats.downed);
        let alpha = script
            .map_or(0., StoryState::blackout)
            .max(recall.map_or(0., super::Downed::blackout));
        color.set_if_neq(BackgroundColor(Color::BLACK.with_alpha(alpha)));
        layer.set_if_neq(GlobalZIndex(script.map_or(WORLD_CURTAIN, curtain_layer)));
    }
}

fn animate(
    state: Res<StoryState>,
    modes: (
        Res<Menu>,
        crate::LocalActor<&crate::play::sats::Sats>,
        Res<lesson::Lessons>,
    ),
    mouse: Res<MouseFrames>,
    mut captions: Query<&mut Visibility, With<Captions>>,
    mut hints: Query<&mut TextColor, With<HintSpan>>,
    mut cursor: Query<&mut ImageNode, With<Continue>>,
) {
    let (menu, sats, lessons) = modes;
    for mut visible in &mut captions {
        visible.set_if_neq(
            if menu.open_for(crate::play::PlayerId::HOST) || sats.planning() || lessons.active() {
                Visibility::Hidden
            } else {
                Visibility::Inherited
            },
        );
    }
    let alpha = f32::from(state.hint.alpha).lerp(f32::from(state.hint.next_alpha()), state.phase);
    for mut hint in &mut hints {
        let color = hint.0.with_alpha(alpha / 100.);
        hint.set_if_neq(TextColor(color));
    }
    let age = lessons
        .age()
        .or_else(|| state.caption.as_ref().map(|c| c.age));
    if let Some(age) = age {
        let frame = &mouse.0[usize::from(age % 30 >= 15)];
        for mut image in &mut cursor {
            if image.image != *frame {
                image.image = frame.clone();
            }
        }
    }
}
