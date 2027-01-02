//! The game and the paused menu consume the same ordered window events.
//! Binding a key must never perform its old action or start a new one.
use super::*;
use crate::input::rebind;

impl Content<'_, '_> {
    pub(super) fn control_label(&self, action: Action, id: &str) -> &str {
        if action == Action::Hover {
            self.text("eff/selflevit")
        } else {
            self.text(&format!("key/{id}"))
        }
    }
}

impl Menu {
    pub(super) fn control_tip(&self) -> Option<(Action, &'static str)> {
        if !self.showing(Section::Controls) {
            return None;
        }
        let action = self.listening.map(|(a, _)| a).or(match self.inspected {
            Target::Binding(a, _) => Some(a),
            _ => None,
        })?;
        if !matches!(action, Action::Dash | Action::Hover) {
            return None;
        }
        self.control_rows()
            .find(|&(_, other, _)| action == other)
            .map(|(_, action, key)| (action, key))
    }

    pub(super) fn control_rows(&self) -> impl Iterator<Item = (Vec2, Action, &'static str)> {
        self.visible_rows().map(|(index, by)| {
            let (action, id) = rebind::EDITABLE[index];
            (by, action, id)
        })
    }

    pub(super) fn main_tabs(&self) -> impl Iterator<Item = (Vec2, Target, &'static str)> {
        let load = (self.saves.is_some() && self.mode != MenuMode::Title)
            .then_some((Target::SaveTab(Page::Load), "opt1"));
        let save = (self.saves.is_some() && self.mode == MenuMode::Game)
            .then_some((Target::SaveTab(Page::Save), "opt2"));
        let options = Some((Target::Section(Section::Options), "opt3"));
        let controls = Some((Target::Section(Section::Controls), "opt4"));
        let log = (self.mode == MenuMode::Game).then_some((Target::Section(Section::Log), "opt5"));
        // Leave the file picker and the selected slot's action in the footer.
        let back = self.browsing_saves().then(|| self.return_title());
        [load, save, options, controls, log, back]
            .into_iter()
            .enumerate()
            .filter_map(|(i, tab)| {
                tab.map(|(target, label)| (Vec2::X * (i as f32 * TAB_WIDTH), target, label))
            })
    }

    pub(super) fn stop_listening(&mut self) {
        self.dirty |= self.listening.take().is_some();
    }
}

impl Interaction<'_, '_> {
    pub(super) fn bind(&mut self, (action, second): (Action, bool), button: Option<InputButton>) {
        let now = self.real.elapsed_secs_f64();
        // Apply after the menu finishes reading this batch, before the world
        // collects input in PreUpdate. The save browser never receives edits.
        self.commands.queue(move |world: &mut World| {
            if rebind::assign_slot(
                &mut world.resource_mut::<Bindings>(),
                action,
                second,
                button,
            )
            .is_err()
            {
                world
                    .resource_mut::<Menu>()
                    .report("controls/conflict", now);
            }
        });
    }

    pub(super) fn capture_binding(&mut self, menu: &mut Menu, event: &WindowEvent) -> bool {
        let Some(action) = menu.listening else {
            return false;
        };
        let button = match event {
            WindowEvent::KeyboardInput(k) if k.state.is_pressed() && !k.repeat => {
                InputButton::Key(k.key_code)
            }
            WindowEvent::MouseButtonInput(m) if m.state.is_pressed() => {
                InputButton::Mouse(m.button)
            }
            _ => return false,
        };
        menu.pressed = None;
        menu.stop_listening();
        match button {
            InputButton::Key(KeyCode::Tab) | InputButton::Mouse(MouseButton::Right) => return true,
            InputButton::Key(KeyCode::Escape | KeyCode::Delete) => self.bind(action, None),
            _ => self.bind(action, Some(button)),
        }
        self.cue(1);
        true
    }
}
