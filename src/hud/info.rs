//! The right-aligned GUI.infoText history and its shared countdown.
use super::*;
use crate::{client::GuestView, pip_data::PipData, play::Notice};
use std::collections::VecDeque;

const FEED_LINE_HEIGHT: bevy::text::LineHeight = bevy::text::LineHeight::Px(16.);

#[derive(Clone, PartialEq)]
pub(crate) struct Line {
    text: String,
    emphasis: std::ops::Range<usize>,
    pub(crate) color: Color,
}

impl Line {
    pub(crate) fn parts(&self) -> [(&str, bool); 3] {
        [
            (&self.text[..self.emphasis.start], false),
            (&self.text[self.emphasis.clone()], true),
            (&self.text[self.emphasis.end..], false),
        ]
    }

    fn resolve(notice: Notice, lang: &Language, catalog: &Catalog) -> Option<Self> {
        let (template, _) = lang.0.get(notice.key.as_ref())?;
        let mut arg = match (notice.item, notice.name) {
            (Some(item), _) => pickup::item_name(lang, catalog.get(item)),
            (_, Some(key)) => lang.0.get(&key)?.0.clone(),
            _ => notice.value.map(|v| v.to_string()).unwrap_or_default(),
        };
        if let Some(n) = notice.value {
            match notice.key.as_ref() {
                "info/collect" => {
                    if let Some(total) = notice.total {
                        arg.push_str(&format!(" {n}/{total}"));
                    }
                }
                "info/skill" | "info/perk" if n > 0 => arg.push_str(&format!("-{n}")),
                _ => {}
            }
        }
        let mut text = template.clone();
        if let Some(n) = notice.value {
            text = text.replace("@2", &n.to_string());
        }
        let emphasis = if let Some(at) = text.find("@1") {
            text.replace_range(at..at + 2, &arg);
            at..at + arg.len()
        } else {
            0..0
        };
        let class = lang.1.get(notice.key.as_ref()).copied().unwrap_or(u8::MAX);
        Some(Self {
            text,
            emphasis,
            color: message_color(class),
        })
    }
}

#[derive(Component, Default)]
pub(crate) struct History(pub Vec<Line>);

// Completed attempts are discrete results, even when the next roll is identical.
fn attempt_result(key: &str) -> bool {
    matches!(
        key,
        "info/remineFail"
            | "info/created"
            | "info/created2"
            | "info/created3"
            | "info/created4"
            | "info/signalFail"
            | "info/unFixFail"
            | "info/unLockFail"
            | "info/unLockFailA"
            | "info/unLockFailP"
            | "info/unRepFail"
            | "info/unRepZhopa"
            | "info/unTermLockFail"
            | "info/unTermLockFail1"
            | "info/unTermLockFail2"
    )
}

// Keep the inventory's combat refusal and return-rune explanation in the log.
fn recorded(key: &str) -> bool {
    let Some(id) = key.strip_prefix("info/") else {
        return false;
    };
    !matches!(
        id,
        "alicornNot"
            | "brokenWeapon"
            | "disSpell"
            | "disWeapon"
            | "imprAmmo"
            | "misfire"
            | "needCons"
            | "needSkill"
            | "noAmmo"
            | "noChArmor"
            | "noChArmor2"
            | "noClose"
            | "noDrop1"
            | "noDrop2"
            | "noMana"
            | "noOutLoc"
            | "coopItem"
            | "coopStory"
            | "coopFirst"
            | "coopFloor"
            | "coopTravel"
            | "noPetCall"
            | "noPoss"
            | "noSpells"
            | "noVisible"
            | "overMana"
            | "persLevel"
            | "petNot"
            | "petNot2"
            | "petNot3"
            | "spellCuld"
            | "unloadWeapon"
            | "weaponCircuit"
            | "weaponJammed"
            | "weaponSkillLevel"
    )
}

#[derive(Component)]
pub(super) struct Feed {
    lines: VecDeque<Line>,
    previous_info: Option<usize>,
    remaining: f32,
    alpha: f32,
}

impl Default for Feed {
    fn default() -> Self {
        Self {
            lines: VecDeque::new(),
            previous_info: None,
            remaining: 0.,
            alpha: 1.,
        }
    }
}

impl Feed {
    fn tick(&mut self, frames: f32) -> bool {
        if self.lines.is_empty() {
            return false;
        }
        self.remaining -= frames;
        if self.remaining <= 100. {
            self.previous_info = None;
        }
        let mut changed = false;
        while self.remaining <= 0. && !self.lines.is_empty() {
            self.lines.pop_front();
            self.remaining += 60.;
            changed = true;
        }
        changed
    }

    fn push(&mut self, line: Line, repeatable: bool) -> bool {
        // GUI.infoEffText neither consults nor replaces prevInfoText.
        // Distinct effects can share the same localized warning.
        if !repeatable && self.previous_info.and_then(|i| self.lines.get(i)) == Some(&line) {
            return false;
        }
        if self.lines.len() == Focus::MAX_NOTICES {
            self.lines.pop_front();
            self.previous_info = self.previous_info.and_then(|i| i.checked_sub(1));
        }
        if !repeatable {
            self.previous_info = Some(self.lines.len());
        }
        self.lines.push_back(line);
        self.remaining = 150.;
        true
    }
}

#[test]
fn effect_warnings_share_text_without_repeating_action_errors() {
    let mut feed = Feed::default();
    let line = || Line {
        text: String::from("!"),
        emphasis: 0..0,
        color: message_color(5),
    };
    assert!(feed.push(line(), false));
    assert!(feed.push(line(), true));
    assert!(feed.push(line(), true));
    assert!(!feed.push(line(), false));
    for key in [
        "info/unFixFail",
        "info/unLockFail",
        "info/unTermLockFail",
        "info/remineFail",
        "info/created2",
    ] {
        assert!(recorded(key));
        assert!(feed.push(line(), attempt_result(key)));
        assert!(feed.push(line(), attempt_result(key)));
    }
    feed.tick(50.);
    assert!(feed.push(line(), false));
}

pub(super) fn setup(
    mut commands: Commands,
    data: Res<PipData>,
    font: Res<UiFont>,
    cameras: Query<(Entity, Option<&GuestView>), Added<Camera2d>>,
) {
    let field = &data.fields["hud_info"];
    let [x, y, width, _] = field.rect;
    for (camera, guest) in &cameras {
        let mut panel = commands.spawn((
            ViewOf(camera),
            UiTargetCamera(camera),
            Feed::default(),
            GlobalZIndex(101),
            Node {
                position_type: PositionType::Absolute,
                right: px(20. - x - width),
                top: px(y),
                max_width: px(width),
                ..default()
            },
            Text::default(),
            TextLayout::justify(Justify::Right),
            font.text(field.size),
            // Crafting and pickup notices share this feed. Keep their rows
            // evenly spaced even when the same recipe completes repeatedly.
            FEED_LINE_HEIGHT,
            crate::client::InkOutline,
        ));
        if let Some(&guest) = guest {
            panel.insert(guest);
        }
    }
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Screen<'w> {
    title: Option<Res<'w, crate::client::title::Title>>,
    lang: Res<'w, Language>,
    catalog: Res<'w, Catalog>,
    menu: Res<'w, crate::pip::Menu>,
    story: Res<'w, StoryState>,
    time: Res<'w, Time<Real>>,
    lessons: Res<'w, crate::story::Lessons>,
}

pub(super) fn update(
    (mut commands, mut feedback): (Commands, MessageWriter<pickup::Response>),
    screen: Screen,
    mut views: Query<(&PlayerView, &Sightline, &mut History)>,
    mut players: Query<(&crate::play::PlayerId, &mut Focus)>,
    mut loaded: MessageReader<crate::play::save::Loaded>,
    mut panels: Query<(
        Entity,
        &UiTargetCamera,
        &TextFont,
        &mut Visibility,
        &mut Feed,
        Option<&Children>,
    )>,
    mut ink: Query<&mut TextColor>,
) {
    let load = loaded.read().last().copied();
    let reset = load.is_some();
    for (root, camera, font, mut visible, mut feed, children) in &mut panels {
        let (actors, sight, mut history) = views.get_mut(camera.entity()).unwrap();
        let Ok((&seat, mut focus)) = players.get_mut(actors.operator) else {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        };
        let mut changed = reset;
        if reset {
            *feed = default();
            // World.loadGame clears the log. Changing lands only clears the HUD.
            if load == Some(crate::play::save::Loaded::Campaign) {
                history.0.clear();
            }
        }
        let frames = screen.time.delta_secs() * REFERENCE_HZ;
        // GUI.step still runs over the Pip-Buck while simulation is paused.
        let host = screen.story.for_actor(seat);
        let hidden = screen.menu.covers_for(seat)
            || host.is_some_and(|story| screen.title.is_some() || story.speaking());
        if !hidden && (host.is_none() || !screen.lessons.active() && !screen.menu.unfocused) {
            changed |= feed.tick(frames);
        }
        while let Some(notice) = focus.notices.pop_front() {
            let at = notice.at;
            let record = recorded(&notice.key);
            let repeatable = notice.key.starts_with("eff_start/") || attempt_result(&notice.key);
            if let Some(line) = Line::resolve(notice, &screen.lang, &screen.catalog) {
                if let Some(feet) = at {
                    feedback.write(pickup::Response {
                        owner: seat,
                        feet,
                        text: line.text.clone(),
                        color: line.color,
                    });
                }
                if feed.push(line, repeatable) {
                    changed = true;
                    if record && let Some(line) = feed.lines.back() {
                        history.0.push(line.clone());
                    }
                }
            }
        }
        visible.set_if_neq(if hidden || feed.lines.is_empty() {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        });
        // Ctr.onMouseMove1 fades the panel so it never masks the target.
        let right = sight.screen.x;
        let alpha = sight.opacity(Rect::new(right - 400., 0., right, 100.), feed.alpha);
        if feed.alpha != alpha {
            feed.alpha = alpha;
            if !changed && let Some(children) = children {
                for child in children.iter() {
                    ink.get_mut(child).unwrap().0.set_alpha(alpha);
                }
            }
        }
        if !changed {
            continue;
        }
        commands
            .entity(root)
            .despawn_children()
            .with_children(|parent| {
                for (index, line) in feed.lines.iter().enumerate() {
                    let mut parts = line.parts();
                    let before = format!("{}{}", if index == 0 { "" } else { "\n" }, parts[0].0);
                    parts[0].0 = &before;
                    for (part, bold) in parts {
                        if part.is_empty() {
                            continue;
                        }
                        let mut style = font.clone();
                        if bold {
                            style.weight = FontWeight::BOLD;
                        }
                        parent.spawn((
                            TextSpan::new(part),
                            style,
                            FEED_LINE_HEIGHT,
                            TextColor(line.color.with_alpha(alpha)),
                        ));
                    }
                }
            });
    }
}

#[test]
fn log_keeps_action_results_and_highlighted_arguments_in_order() {
    assert!(recorded("info/take") && recorded("info/noTravel"));
    assert!(recorded("info/unLockFail") && !recorded("eff_start/burning"));
    let line = Line {
        text: "A物品!".into(),
        emphasis: 1..7,
        color: message_color(2),
    };
    assert_eq!(line.parts(), [("A", false), ("物品", true), ("!", false)]);
}
