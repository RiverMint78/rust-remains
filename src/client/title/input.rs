use super::*;
use crate::input::{Action, Bindings, InputButton};
use bevy::window::Ime;

impl Title {
    pub(super) fn point(&mut self, point: Option<Vec2>, layout: &TitleData) {
        self.cursor = point;
        let hit = point
            .and_then(|p| self.hits.iter().rev().find(|(r, _)| r.contains(p)))
            .map(|(_, t)| *t)
            .unwrap_or_default();
        if self.hover != hit {
            self.hover = hit;
            self.changed = true;
            match hit {
                Target::Slot(i) => self.preview = Some(i),
                Target::Difficulty(_) | Target::Option(_) => self.help = hit,
                _ => {}
            }
        }
        let (Some(p), Some((drag, MouseButton::Left))) = (point, self.pressed) else {
            return;
        };
        match drag {
            Target::Edit(Control::Channel(i)) => {
                self.changed |= self.editor.slide(i, p.x);
            }
            Target::Scroll => {
                let [_, y, _, h] = layout.layout["dialAbout_scroll"];
                self.scroll = ((p.y - y) / h).clamp(0., 1.) * self.scroll_limit;
                self.changed = true;
            }
            _ => {}
        }
    }

    fn begin(&mut self) {
        if self.game.options[0] {
            self.queue(Start::New(self.game.clone()));
        } else {
            self.go(Page::Prologue);
        }
    }

    fn cancel(&mut self) {
        self.go(match self.page {
            Page::Appearance | Page::Hardcore => Page::New,
            _ => Page::Home,
        })
    }

    fn open_file(&mut self, selection: std::io::Result<Option<SaveTarget>>) {
        match selection {
            Ok(Some(source)) => self.queue(Start::Load(source)),
            Ok(None) => {}
            Err(error) => {
                warn!("Open save dialog: {error}");
                self.report("info/noLoadGame");
            }
        }
    }

    pub(super) fn choose(
        &mut self,
        target: Target,
        right: bool,
        menu: &mut Menu,
        lang: &Language,
    ) -> bool {
        use Target::*;
        if right && target != Advice {
            return false;
        }
        self.changed = true;
        self.error = None;
        let target = match target {
            Confirm if self.page == Page::Appearance => Edit(Control::Confirm),
            _ => target,
        };
        match target {
            New => {
                self.game.appearance = menu.new_game_appearance;
                self.go(Page::New);
            }
            Options => {
                self.go(Page::Settings);
                menu.open_title_options();
            }
            Load => self.browse(menu, Page::Load),
            About => self.go(Page::About),
            Back => self.cancel(),
            Difficulty(i) => {
                self.game.difficulty = i;
                self.help = target;
            }
            Option(i) => {
                self.game.options[i] = !self.game.options[i];
                self.help = target;
            }
            Advice if !self.tips.is_empty() => {
                let count = self.tips.len();
                self.advice = (self.advice + if right { count - 1 } else { 1 }) % count
            }
            EditName => self.name.focus(&self.game.name),
            Appearance => {
                self.editor = Editor::new(self.game.appearance);
                self.go(Page::Appearance);
            }
            Confirm if self.page == Page::Prologue => self.queue(Start::New(self.game.clone())),
            Confirm if self.page == Page::New => {
                if self.game.name.trim().is_empty() {
                    self.game.name = tr(lang, "unit/littlepip").into();
                }
                if self.game.options[1] {
                    self.browse(menu, Page::Hardcore);
                } else {
                    self.game.slot = None;
                    self.begin();
                }
            }
            File if self.page == Page::Load => self.open_file(SaveTarget::choose(lang)),
            Slot(i) => {
                let Some(slot) = menu.saves.as_ref().and_then(|s| s.slots.get(i)) else {
                    return false;
                };
                match self.page {
                    Page::Hardcore if i != 0 && matches!(slot, crate::play::save::Slot::Empty) => {
                        self.game.slot = Some(i);
                        self.begin();
                    }
                    Page::Home | Page::Load if slot.playable().is_some() => {
                        self.queue(Start::Load(SaveTarget::Slot(i)))
                    }
                    _ => return false,
                }
            }
            Edit(control) if self.page == Page::Appearance => {
                if self.editor.press(control, &mut self.game.appearance) {
                    if control == Control::Confirm {
                        menu.new_game_appearance = self.game.appearance;
                    }
                    self.go(Page::New);
                }
            }
            Link(i) => visit(match i {
                usize::MAX => "https://creativecommons.org/licenses/by-nc/4.0/legalcode",
                _ => tr(lang, &format!("url/{i}")),
            }),
            _ => return false,
        }
        true
    }

    fn browse(&mut self, menu: &mut Menu, page: Page) {
        if let Some(browser) = &mut menu.saves {
            browser.rescan = true;
        }
        self.go(page);
    }
}

fn switch_language(
    files: &mut Files,
    t: &mut Title,
    language: &mut Language,
    story: &mut crate::story::Content,
    code: &str,
) -> io::Result<()> {
    let pack = Pack::language(&files.directory, code)?;
    let translated: Language = pack.decode("ui")?;
    let lines = pack.decode("story")?;
    if t.game.name == tr(language, "unit/littlepip") {
        t.game.name = tr(&translated, "unit/littlepip").into();
    }
    t.tips = advice_ids(&translated);
    t.advice %= t.tips.len().max(1);
    t.name = default();
    t.changed = true;
    t.hits.clear();
    *language = translated;
    story.texts = lines;
    files.language = code.into();
    Ok(())
}

fn visit(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://"))
        || url.chars().any(char::is_control)
    {
        return;
    }
    crate::client::host::open_url(url);
}

pub(super) fn read(
    _: bevy::ecs::system::NonSendMarker,
    mut commands: Commands,
    (mut events, mut window): (
        MessageReader<WindowEvent>,
        Single<&mut Window, With<PrimaryWindow>>,
    ),
    title: Option<ResMut<Title>>,
    (mut menu, mut opening, mut clock): (ResMut<Menu>, ResMut<Opening>, ResMut<Time<Virtual>>),
    (mut files, mut lang, mut story): (
        ResMut<Files>,
        ResMut<Language>,
        ResMut<crate::story::Content>,
    ),
    (layout, time): (Res<TitleData>, Res<Time<Real>>),
    (keys, bindings): (Res<ButtonInput<KeyCode>>, Res<Bindings>),
    capture: Res<crate::input::UiCapture>,
) {
    let Some(mut title) = title else {
        // A single-life death keeps the room on screen. Ignore held keys and
        // ordinary attacks. Only a fresh menu press may leave the memorial.
        if opening.active
            && !menu.unfocused
            && events
                .read()
                .filter_map(InputButton::event)
                .any(|(key, state)| {
                    state.is_pressed()
                        && (key == InputButton::Key(KeyCode::Escape)
                            || bindings.0.get(&key) == Some(&Action::Pip))
                })
            && opening.dismiss_memorial()
        {
            let mut next = Title::new(&lang);
            next.page = Page::Load;
            if let Some(SaveTarget::Slot(i)) = menu.saves.as_ref().and_then(|s| s.selected.as_ref())
            {
                next.preview = Some(*i);
            }
            menu.pause_title(&mut clock);
            commands.insert_resource(next);
        }
        events.clear();
        return;
    };
    let t = &mut *title;
    if let Some(error) = opening.failure.take() {
        t.report(error);
    }
    let stage = Stage::fit(window.size());
    if t.stage != Some(stage) {
        t.stage = Some(stage);
        t.cursor = window.cursor_position().map(|p| stage.point(p));
        t.changed = true;
    }
    if t.page == Page::Settings {
        if !menu.open {
            t.go(Page::Home);
        }
        events.clear();
        return;
    }
    // A second press in the batch that opens the prologue predates its first frame.
    let prologue_open = t.page == Page::Prologue;
    if prologue_open && capture.streaming {
        events.clear();
        return;
    }
    if t.page == Page::Load && t.pending.is_none() {
        t.open_file(SaveTarget::selected());
    }
    if let Some((_, wait)) = &mut t.pending {
        *wait -= time.delta_secs();
        if *wait <= 0. {
            opening.request = t.pending.take().map(|(cmd, _)| cmd);
            t.changed = true;
        }
        events.clear();
        return;
    }
    for event in events.read() {
        if t.pending.is_some() || t.page == Page::Settings {
            continue;
        }
        match event {
            _ if crate::client::display_shortcut(
                event,
                matches!(window.mode, bevy::window::WindowMode::Windowed),
                &bindings,
            ) && (matches!(event, WindowEvent::KeyboardInput(k) if k.key_code == KeyCode::F11)
                || !t.name.focused
                    && (!matches!(t.page, Page::New | Page::Appearance | Page::Prologue)
                        || !matches!(window.mode, bevy::window::WindowMode::Windowed))) =>
            {
                commands.run_system_cached(crate::client::toggle_fullscreen);
            }
            _ if t.page == Page::Prologue => {
                if let Some((
                    InputButton::Mouse(MouseButton::Left)
                    | InputButton::Key(
                        KeyCode::Escape | KeyCode::Space | KeyCode::Enter | KeyCode::NumpadEnter,
                    ),
                    state,
                )) = InputButton::event(event)
                    && prologue_open
                    && state.is_pressed()
                {
                    t.choose(Target::Confirm, false, &mut menu, &lang);
                }
            }
            WindowEvent::WindowFocused(f) if !f.focused => {
                t.pressed = None;
                t.point(None, &layout);
                t.name = default();
                t.changed = true;
            }
            WindowEvent::WindowFocused(_) => {
                t.point(window.cursor_position().map(|p| stage.point(p)), &layout);
            }
            _ if menu.unfocused => continue,
            WindowEvent::CursorMoved(e) => t.point(Some(stage.point(e.position)), &layout),
            WindowEvent::CursorLeft(_) => t.point(None, &layout),
            WindowEvent::MouseWheel(w) if t.page == Page::About => {
                let dy = match w.unit {
                    bevy::input::mouse::MouseScrollUnit::Line => w.y * 42.,
                    _ => w.y / stage.scale,
                };
                t.scroll = (t.scroll - dy).clamp(0., t.scroll_limit);
                t.changed = true;
            }
            WindowEvent::MouseButtonInput(m)
                if matches!(m.button, MouseButton::Left | MouseButton::Right) =>
            {
                if m.state.is_pressed() {
                    t.pressed = Some((t.hover, m.button));
                    if t.hover != Target::EditName && t.name.focused {
                        t.name = default();
                        t.changed = true;
                    }
                    t.point(t.cursor, &layout);
                } else if t.pressed.take() == Some((t.hover, m.button)) {
                    let accepted = match t.hover {
                        Target::Language(code)
                            if m.button == MouseButton::Left && files.language != code =>
                        {
                            if let Err(error) =
                                switch_language(&mut files, t, &mut lang, &mut story, code)
                            {
                                warn!("Language pack: {error}");
                                t.report("info/noLoadGame");
                                continue;
                            }
                            true
                        }
                        hit => t.choose(hit, m.button == MouseButton::Right, &mut menu, &lang),
                    };
                    if accepted {
                        commands.write_message(crate::pip::button_cue(3));
                    }
                }
            }
            WindowEvent::Ime(Ime::Preedit { value, .. }) if t.name.focused => {
                t.name.compose(value);
                t.changed = true;
            }
            WindowEvent::Ime(Ime::Commit { value, .. }) if t.name.focused => {
                t.name.insert(&mut t.game.name, value);
                t.changed = true;
            }
            WindowEvent::KeyboardInput(k) if k.state.is_pressed() => {
                if t.name.focused {
                    match k.key_code {
                        KeyCode::Escape | KeyCode::Enter | KeyCode::NumpadEnter => {
                            t.name = default()
                        }
                        key => t.name.key(
                            &mut t.game.name,
                            key,
                            k.text.as_deref(),
                            keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]),
                        ),
                    }
                    t.changed = true;
                } else if !k.repeat {
                    match k.key_code {
                        KeyCode::Escape => t.cancel(),
                        KeyCode::Enter | KeyCode::NumpadEnter
                            if matches!(t.page, Page::New | Page::Appearance) =>
                        {
                            t.choose(Target::Confirm, false, &mut menu, &lang);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if window.ime_enabled != t.name.focused {
        window.ime_enabled = t.name.focused;
    }
    if t.name.focused {
        let rect = stage.area("dialNew_inputName", layout.fields["dialNew_inputName"].rect);
        window.ime_position = stage.offset + stage.scale * rect.max;
    }
}
