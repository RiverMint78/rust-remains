//! Physical events arrive once per frame. Gameplay reads Controls after
//! ApplyControls in FixedUpdate, even when there are zero or many steps per frame.
use bevy::{input::ButtonState, prelude::*, window::WindowEvent};
use std::{collections::HashMap, time::Duration};

#[cfg(feature = "client")]
pub mod rebind;

const DEFAULT_SHORTCUTS: [KeyCode; 12] = {
    use KeyCode::*;
    [
        Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9, Digit0, Minus,
        Equal,
    ]
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Left,
    Right,
    Up,
    Down,
    Jump,
    Run,
    Dash,
    Hover,
    Punch,
    Interact,
    Telekinesis,
    Attack,
    Crack,
    Reload,
    Defend,
    Magic,
    Throw,
    Pet,
    Armor,
    Sats,
    Inventory,
    Pip,
    QuickHeal,
    QuickMana,
    SelectPrevious,
    SelectNext,
    UseItem,
    ItemPrevious,
    ItemNext,
    Status,
    Skills,
    Medical,
    Map,
    Quest,
    Look,
    Zoom,
    Shortcut1,
    Shortcut2,
    Shortcut3,
    Shortcut4,
    Shortcut5,
    Shortcut6,
    Shortcut7,
    Shortcut8,
    Shortcut9,
    Shortcut10,
    Shortcut11,
    Shortcut12,
    Spell1,
    Spell2,
    Spell3,
    Spell4,
    Fullscreen,
}

pub(crate) const SPELL_ACTIONS: [Action; 4] = [
    Action::Spell1,
    Action::Spell2,
    Action::Spell3,
    Action::Spell4,
];

pub(crate) const SHORTCUT_ACTIONS: [Action; DEFAULT_SHORTCUTS.len()] = {
    use Action::*;
    [
        Shortcut1, Shortcut2, Shortcut3, Shortcut4, Shortcut5, Shortcut6, Shortcut7, Shortcut8,
        Shortcut9, Shortcut10, Shortcut11, Shortcut12,
    ]
};

impl Action {
    // Ctr.keySit is shared by crouching, descending and dropping through shelves.
    #[expect(non_upper_case_globals, reason = "alias reads like an Action variant")]
    pub const Crouch: Self = Self::Down;

    fn bit(self) -> u64 {
        1 << self as u8
    }

    fn mask(actions: &[Self]) -> u64 {
        actions.iter().fold(0, |bits, a| bits | a.bit())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputButton {
    Key(KeyCode),
    Mouse(MouseButton),
    WheelUp,
    WheelDown,
}

// Window::cursor_position already contains the final position for the
// frame. Resolve a button with the last pointer event preceding it.
pub(crate) fn cursor_event(event: &WindowEvent) -> Option<(Entity, Option<Vec2>)> {
    match event {
        WindowEvent::CursorMoved(moved) => Some((moved.window, Some(moved.position))),
        WindowEvent::CursorLeft(left) => Some((left.window, None)),
        _ => None,
    }
}

pub(crate) fn lost_focus(event: &WindowEvent) -> bool {
    matches!(event, WindowEvent::KeyboardFocusLost(_))
        || matches!(event, WindowEvent::WindowFocused(focus) if !focus.focused)
}

impl InputButton {
    pub(crate) fn is_wheel(self) -> bool {
        matches!(self, Self::WheelUp | Self::WheelDown)
    }

    pub(crate) fn event(event: &WindowEvent) -> Option<(Self, ButtonState)> {
        match event {
            WindowEvent::KeyboardInput(k) if !k.repeat => Some((Self::Key(k.key_code), k.state)),
            WindowEvent::MouseButtonInput(b) => Some((Self::Mouse(b.button), b.state)),
            WindowEvent::MouseWheel(w) if w.y != 0. => Some((
                if w.y > 0. {
                    Self::WheelUp
                } else {
                    Self::WheelDown
                },
                ButtonState::Pressed,
            )),
            _ => None,
        }
    }
}

#[derive(Resource, Clone, PartialEq, Eq)]
pub struct Bindings(
    pub HashMap<InputButton, Action>,
    pub(crate) HashMap<Action, InputButton>,
);

impl Bindings {
    pub(crate) fn separate_hover(&self) -> bool {
        self.0.values().any(|&action| action == Action::Hover)
    }
}

impl Default for Bindings {
    fn default() -> Self {
        use Action::*;
        use InputButton::*;
        use KeyCode::*;
        // Ctr.keyXML. A dedicated Dash button is unassigned by default.
        let mut bindings = HashMap::from([
            (Key(KeyA), Left),
            (Key(KeyD), Right),
            (Key(KeyW), Up),
            (Key(KeyS), Down),
            (Key(Space), Jump),
            (Key(ShiftLeft), Run),
            (Key(ShiftRight), Run),
            (Key(KeyF), Punch),
            (Key(KeyE), Interact),
            (Key(KeyQ), Telekinesis),
            (Mouse(MouseButton::Right), Telekinesis),
            (Mouse(MouseButton::Left), Attack),
            (Key(KeyY), Crack),
            (Key(KeyR), Reload),
            (Key(KeyC), Defend),
            // Ctr.keyXML leaves the third and fourth spell keys unassigned.
            (Key(KeyZ), Spell1),
            (Key(KeyX), Spell2),
            (Key(KeyT), Magic),
            (Key(KeyG), Throw),
            (Key(KeyU), Pet),
            (Key(KeyN), Armor),
            (Key(KeyV), Sats),
            (Mouse(MouseButton::Middle), Sats),
            (Key(KeyI), Inventory),
            (Key(Tab), Pip),
            (Key(KeyH), QuickHeal),
            (Key(KeyB), QuickMana),
            (WheelUp, SelectPrevious),
            (WheelDown, SelectNext),
            (Key(KeyP), UseItem),
            (Key(BracketLeft), ItemPrevious),
            (Key(BracketRight), ItemNext),
            (Key(KeyO), Status),
            (Key(KeyK), Skills),
            (Key(KeyL), Medical),
            (Key(KeyM), Map),
            (Key(KeyJ), Quest),
            (Key(Semicolon), Look),
            (Key(Quote), Zoom),
            (Key(Enter), Fullscreen),
        ]);
        for (code, action) in DEFAULT_SHORTCUTS.into_iter().zip(SHORTCUT_ACTIONS) {
            bindings.insert(Key(code), action);
        }
        Self(bindings, default())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Edge {
    pub button: InputButton,
    pub action: Action,
    pub state: ButtonState,
    pub double_tap: bool,
    /// World point at this edge. Later motion in the same frame must not retarget a click.
    pub cursor: Option<Vec2>,
    held: u64,
}

impl Edge {
    /// The chord at this event, even if all buttons are up by the next step.
    pub fn held(self, action: Action) -> bool {
        self.held & action.bit() != 0
    }

    // Hide a command from the entire chord, even on unrelated edges.
    fn visible_without(&mut self, mask: u64) -> bool {
        self.held &= !mask;
        self.action.bit() & mask == 0
    }
}

/// This seat receives fixed steps from its client instead of this window.
#[derive(Component, Default, Clone)]
pub(crate) struct Streamed;

#[derive(Component, Debug, Default, Clone)]
#[require(Pending)]
pub struct Controls {
    #[cfg(feature = "physics")]
    pub(crate) pickups: crate::options::PickupFilter,
    held: u64,
    edges: Vec<Edge>,
    consumed: u64,
    separate_hover: bool,
    #[cfg(feature = "physics")]
    pub(crate) compulsion: Option<Compulsion>,
    #[cfg(feature = "physics")]
    automatic_consumed: bool,
    #[cfg(feature = "physics")]
    suppressed: bool,
}

/// UnitPlayer retains its involuntary aim and trigger through Ctr.clearAll.
/// Neither field represents a physical click or a cursor movement.
#[cfg(feature = "physics")]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Compulsion {
    pub aim: Vec2,
    pub active: bool,
}

impl Controls {
    /// Resolve a fixed step from action edges in arrival order. A release also
    /// ends a consumed hold, even when a new press follows it in the same step.
    fn read_step(&mut self, held: u64, edges: &[Edge]) {
        self.edges.clear();
        self.edges.extend_from_slice(edges);
        let mut consumed = self.consumed;
        if consumed != 0 {
            self.edges.retain_mut(|edge| {
                let visible = edge.visible_without(consumed);
                if !edge.state.is_pressed() {
                    consumed &= !edge.action.bit();
                }
                visible
            });
        }
        self.consumed = consumed & held;
        self.held = held & !consumed;
    }

    #[cfg(test)]
    pub(crate) fn holding(actions: &[Action]) -> Self {
        Self {
            held: Action::mask(actions),
            ..default()
        }
    }

    #[cfg(test)]
    pub(crate) fn pressing(keys: &[KeyCode]) -> Self {
        let mut pending = Pending::default();
        let bindings = Bindings::default();
        for &key in keys {
            pending.button(
                InputButton::Key(key),
                ButtonState::Pressed,
                &bindings,
                Duration::ZERO,
                None,
            );
        }
        Self {
            held: pending.held,
            edges: pending.edges,
            ..default()
        }
    }

    /// A selector click belongs to the selector until the physical release,
    /// including subsequent fixed ticks in the same rendered frame.
    pub fn consume(&mut self, actions: &[Action]) {
        let mask = Action::mask(actions);
        self.consumed |= self.held & mask;
        self.mask_step(mask);
    }

    fn mask_step(&mut self, mask: u64) {
        self.held &= !mask;
        self.edges.retain_mut(|edge| edge.visible_without(mask));
    }
}

#[cfg(feature = "physics")]
impl Controls {
    /// A later action can end a held command after its current invocation.
    /// Leave the current step's press and held state available to the reader.
    pub(crate) fn consume_after_step(&mut self, action: Action) {
        self.consumed |= self.held & action.bit();
    }

    /// Redirect this step only. Keep the modifiers of clicks that began and
    /// ended between physics ticks, just as for a physical punch key.
    pub(crate) fn unarmed_attack(&mut self) {
        use Action::{Attack, Punch};
        let redirect = |mask: &mut u64| {
            if *mask & Attack.bit() != 0 {
                *mask = (*mask & !Attack.bit()) | Punch.bit();
            }
        };
        redirect(&mut self.held);
        for edge in &mut self.edges {
            if edge.action == Attack {
                edge.action = Punch;
            }
            redirect(&mut edge.held);
        }
    }

    pub(crate) fn suppress_camp_actions(&mut self) {
        use Action::*;
        self.consume(&[Attack, Punch, Magic, Throw, Crack]);
        // Blink runs before the motor and interactions. Preserve the next
        // tick's held/release input for it, unlike the other camp actions.
        self.mask_step(Telekinesis.bit());
    }

    fn block_weapon_commands(&mut self, form_action: bool, mut mask: u64) {
        // In the two alternate forms F restores the player or teleports.
        // The motor leaves the form's action to its own handler.
        if !form_action {
            mask |= Action::Punch.bit();
        }
        self.mask_step(mask | Action::Throw.bit() | Action::Magic.bit() | Action::Reload.bit());
    }

    pub(crate) fn suppress_attacks(&mut self, form_action: bool) {
        self.compulsion = None;
        // UnitPlayer.control keeps movement, item shortcuts and independent
        // support spells active while atkPoss is zero.
        self.block_weapon_commands(form_action, Action::Attack.bit() | Action::Sats.bit());
    }

    pub(crate) fn compel(&mut self, attack: Compulsion, form_action: bool) {
        self.compulsion = Some(attack);
        self.automatic_consumed = false;
        self.block_weapon_commands(form_action, 0);
    }

    pub(crate) fn automatic(&self) -> bool {
        !self.suppressed && !self.automatic_consumed && self.compulsion.is_some_and(|a| a.active)
    }

    pub(crate) fn attacking(&self) -> bool {
        self.active(Action::Attack) || self.automatic()
    }

    /// A primary action spent cancelling targeting cannot fire in the same
    /// step. The next step still sees the original involuntary trigger.
    pub(crate) fn consume_attack(&mut self) {
        self.consume(&[Action::Attack]);
        self.automatic_consumed = true;
    }

    /// Ignore this fixed step only. ApplyControls supplies any buttons that
    /// are still held on the next step, without inventing another press.
    pub(crate) fn suppress_step(&mut self) {
        self.suppressed = true;
        self.held = 0;
        self.edges.clear();
    }

    pub(crate) fn suppressed(&self) -> bool {
        self.suppressed
    }
}

impl Controls {
    pub fn held(&self, action: Action) -> bool {
        self.held & action.bit() != 0
    }

    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// A release and another press can both arrive before the next fixed
    /// step. The current trigger owns the newer cursor and modifier snapshot.
    pub(crate) fn press_edge(&self, action: Action) -> Option<Edge> {
        self.edges
            .iter()
            .rfind(|e| e.action == action && e.state.is_pressed())
            .copied()
    }

    pub(crate) fn release_edge(&self, action: Action) -> Option<Edge> {
        self.edges
            .iter()
            .rfind(|e| e.action == action && !e.state.is_pressed())
            .copied()
    }

    pub fn pressed(&self, action: Action) -> bool {
        self.press_edge(action).is_some()
    }

    /// A complete tap between fixed steps counts for this step only.
    pub(crate) fn active(&self, action: Action) -> bool {
        self.held(action) || self.pressed(action)
    }

    pub fn released(&self, action: Action) -> bool {
        self.release_edge(action).is_some()
    }

    pub fn pressed_with(&self, action: Action, modifier: Action) -> bool {
        self.edges
            .iter()
            .any(|e| e.action == action && e.state.is_pressed() && e.held(modifier))
    }

    /// Either key may complete the chord. Disjoint taps in one batch don't qualify.
    pub(crate) fn chord(&self, a: Action, b: Action) -> bool {
        self.held(a) && self.held(b) || self.pressed_with(a, b) || self.pressed_with(b, a)
    }

    fn fixed_slots() -> impl Iterator<Item = Action> {
        SPELL_ACTIONS
            .into_iter()
            .chain([Action::Throw, Action::Magic])
    }

    #[cfg(feature = "client")]
    pub(crate) fn slot_for(action: Action, shifted: bool) -> Option<u8> {
        let row = SHORTCUT_ACTIONS.len();
        if let Some(index) = SHORTCUT_ACTIONS.iter().position(|&key| key == action) {
            return Some((index + 1 + usize::from(shifted) * row) as u8);
        }
        Self::fixed_slots()
            .position(|key| key == action)
            .map(|i| (2 * row + i + 1) as u8)
    }

    pub(crate) fn shortcut(slot: u8) -> Option<(Action, bool)> {
        let i = usize::from(slot.checked_sub(1)?);
        let row = SHORTCUT_ACTIONS.len();
        if i < 2 * row {
            return Some((SHORTCUT_ACTIONS[i % row], i >= row));
        }
        // Defend has a HUD label, but cannot be assigned in the inventory.
        Self::fixed_slots()
            .chain([Action::Defend])
            .nth(i - 2 * row)
            .map(|key| (key, false))
    }

    /// Both rows share physical keys. A tap uses the Run modifier
    /// at the key press, even if both keys are released before the next tick.
    pub fn shortcut_pressed(&self, slot: u8) -> bool {
        Self::shortcut(slot).is_some_and(|(action, shifted)| {
            self.edges.iter().any(|edge| {
                edge.action == action
                    && edge.state.is_pressed()
                    && edge.held(Action::Run) == shifted
            })
        })
    }

    /// A key held while busy uses the current modifier when it becomes usable.
    pub fn shortcut_held(&self, slot: u8) -> bool {
        Self::shortcut(slot)
            .is_some_and(|(action, shifted)| self.held(action) && self.held(Action::Run) == shifted)
    }

    pub fn double_tapped(&self, action: Action) -> bool {
        self.edges
            .iter()
            .any(|e| e.action == action && e.double_tap)
    }

    pub(crate) fn hover_button(&self) -> Action {
        if self.separate_hover {
            Action::Hover
        } else {
            Action::Jump
        }
    }

    // Accept either order within a tick, but only during the second
    // direction press. Two disjoint taps queued before a tick are not a chord.
    pub(crate) fn dash_direction(&self, facing: i8, reversed: bool) -> Option<i8> {
        use Action::*;
        let steer = |axis: i8| if reversed { -axis } else { axis };
        let mut second = None;
        for edge in &self.edges {
            if !edge.state.is_pressed() {
                if second == Some(edge.action) {
                    second = None;
                }
                continue;
            }
            match edge.action {
                Dash => {
                    let axis = i8::from(edge.held(Right)) - i8::from(edge.held(Left));
                    return Some(if axis == 0 { facing } else { steer(axis) });
                }
                Left | Right if edge.double_tap => second = Some(edge.action),
                Run => {}
                _ => continue,
            }
            if let Some(direction) = second
                && edge.held(Run)
            {
                return Some(steer(if direction == Left { -1 } else { 1 }));
            }
        }
        None
    }
}

#[cfg(feature = "coop")]
pub(crate) use stream::Step;

// The client sends physical input once per fixed step. Prediction and
// simulation consume the same edges, including taps between two steps.
#[cfg(feature = "coop")]
mod stream {
    use super::*;

    // Only ongoing locomotion survives a gap in the command stream. Jump
    // and hover are sustained actions too; a new jump still requires an edge.
    const MOVEMENT: &[Action] = {
        use Action::*;
        &[Left, Right, Up, Down, Run, Jump, Hover]
    };

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Step {
        pickups: crate::options::PickupFilter,
        held: u64,
        edges: Vec<Edge>,
        pub cursor: Option<Vec2>,
        separate_hover: bool,
    }

    impl Step {
        pub fn apply(&self, controls: &mut Controls) {
            controls.suppressed = false;
            controls.separate_hover = self.separate_hover;
            controls.pickups = self.pickups;
            controls.read_step(self.held, &self.edges);
        }

        pub fn release(&mut self) {
            self.held = 0;
            self.cursor = None;
            self.edges.clear();
        }

        pub fn movement_only(&mut self) {
            self.held &= Action::mask(MOVEMENT);
            self.edges.clear();
        }
    }

    impl Controls {
        pub(crate) fn retain_movement(&mut self) {
            let keep = Action::mask(MOVEMENT);
            self.held &= keep;
            self.consumed &= keep;
            self.edges.clear();
        }
    }

    impl Pending {
        pub(crate) fn cross_room(&mut self) {
            self.down.retain(|_, a| MOVEMENT.contains(a));
            self.held &= Action::mask(MOVEMENT);
            self.last_release.clear();
            self.edges.clear();
        }

        pub(crate) fn take_step(
            &mut self,
            cursor: Option<Vec2>,
            separate_hover: bool,
            pickups: crate::options::PickupFilter,
        ) -> Step {
            Step {
                pickups,
                held: self.held,
                edges: std::mem::take(&mut self.edges),
                cursor,
                separate_hover,
            }
        }
    }
}

// Button history belongs to a single actor, including taps between fixed
// steps. A camera can outlive that actor when loading another save.
#[derive(Component, Default)]
pub(crate) struct Pending {
    // Remember each binding until release, even if remapped while held.
    down: HashMap<InputButton, Action>,
    last_release: HashMap<Action, Duration>,
    held: u64,
    edges: Vec<Edge>,
    unfocused: bool,
    story_blocked: bool,
}

// Camera.calc keeps running when S.A.T.S. has stopped the world clock.
// Track its buttons in the original event stream, independently of fixed ticks.
#[derive(Component, Default, Clone)]
pub(crate) struct ViewButtons {
    down: HashMap<InputButton, Action>,
    pub(crate) zooms: usize,
    pub(crate) cursor: Option<Vec2>,
}

impl ViewButtons {
    pub(crate) fn release(&mut self) {
        self.down.clear();
        self.zooms = 0;
    }

    #[cfg(feature = "client")]
    pub(crate) fn looking(&self) -> bool {
        self.down.values().any(|a| *a == Action::Look)
    }

    pub(crate) fn button(&mut self, button: InputButton, state: ButtonState, bindings: &Bindings) {
        if !state.is_pressed() {
            self.down.remove(&button);
            return;
        }
        let Some(action @ (Action::Look | Action::Zoom)) = bindings.0.get(&button).copied() else {
            return;
        };
        if action == Action::Zoom && !self.down.values().any(|a| *a == action) {
            self.zooms += 1;
        }
        if !button.is_wheel() {
            self.down.insert(button, action);
        }
    }
}

impl Pending {
    fn cancel(&mut self, controls: &mut Controls) {
        self.down.clear();
        self.held = 0;
        self.clear_step(controls);
    }

    fn clear_step(&mut self, controls: &mut Controls) {
        self.last_release.clear();
        self.edges.clear();
        controls.held = 0;
        controls.consumed = 0;
        controls.edges.clear();
    }

    // UnitPlayer.controlOff calls Ctr.clearAll once, leaving Shift down.
    // A dialogue, an opaque fade and revival may overlap without an
    // intervening gameplay step. Treat them as one continuous lock.
    #[cfg(feature = "physics")]
    fn gate_story(&mut self, controls: &mut Controls, story: Option<&crate::story::StoryState>) {
        let blocked = story.is_some_and(|s| s.input_blocked());
        if blocked && !self.story_blocked {
            self.down.retain(|_, action| *action == Action::Run);
            self.held &= Action::Run.bit();
            self.clear_step(controls);
        }
        self.story_blocked = blocked;
    }

    // Keep held movement, modifiers and interaction through the wheel. Only
    // attack and telekinesis are repurposed as confirm/cancel until release.
    fn capture_selector(&mut self, controls: &mut Controls) {
        let mask = Action::Attack.bit() | Action::Telekinesis.bit();
        self.down.retain(|_, action| action.bit() & mask == 0);
        self.held &= !mask;
        self.edges.retain_mut(|edge| edge.visible_without(mask));
        controls.mask_step(mask);
        controls.consumed &= !mask;
    }

    pub(crate) fn button(
        &mut self,
        button: InputButton,
        state: ButtonState,
        bindings: &Bindings,
        now: Duration,
        cursor: Option<Vec2>,
    ) {
        self.record(button, state, bindings, now, cursor);
        // A wheel notch is a complete click in a single window event.
        if button.is_wheel() && state.is_pressed() {
            self.record(button, ButtonState::Released, bindings, now, cursor);
        }
    }

    fn record(
        &mut self,
        button: InputButton,
        state: ButtonState,
        bindings: &Bindings,
        now: Duration,
        cursor: Option<Vec2>,
    ) {
        let action = if state.is_pressed() {
            let Some(&action) = bindings.0.get(&button) else {
                return;
            };
            if self.story_blocked
                && !matches!(
                    action,
                    Action::Left | Action::Right | Action::Up | Action::Down | Action::Run
                )
            {
                return;
            }
            let std::collections::hash_map::Entry::Vacant(entry) = self.down.entry(button) else {
                return;
            };
            entry.insert(action);
            if self.held & action.bit() != 0 {
                return;
            }
            self.held |= action.bit();
            action
        } else {
            let Some(action) = self.down.remove(&button) else {
                return;
            };
            if self.down.values().any(|&other| other == action) {
                return;
            }
            self.held &= !action.bit();
            action
        };

        // Only a direction or modifier still held on return can resume.
        // Never buffer taps or double-taps across that boundary.
        if self.story_blocked {
            return;
        }

        // Ctr.dubleT counts from release to press, strictly below 5 steps at 30 Hz.
        let mut double_tap = false;
        if matches!(action, Action::Left | Action::Right | Action::Down) {
            if state.is_pressed() {
                double_tap = self
                    .last_release
                    .remove(&action)
                    .is_some_and(|then| now.saturating_sub(then) * 30 < Duration::from_secs(5));
            } else {
                self.last_release.insert(action, now);
            }
        }
        self.edges.push(Edge {
            button,
            action,
            state,
            double_tap,
            cursor,
            held: self.held,
        });
    }
}

/// A new world must not inherit held buttons or queued events. Keep the
/// window's pointer and focus, and the hover mode derived from the profile.
#[cfg(feature = "client")]
pub(crate) fn reset_session(world: &mut World) {
    let separate = world
        .get_resource::<Bindings>()
        .is_some_and(Bindings::separate_hover);
    let (mut controls, mut pending) = world
        .query_filtered::<(&mut Controls, &mut Pending), Without<crate::RemotePlayer>>()
        .single_mut(world)
        .unwrap();
    controls.separate_hover = separate;
    controls.compulsion = None;
    pending.cancel(&mut controls);
    for mut view in world.query::<&mut ViewButtons>().iter_mut(world) {
        view.release();
    }
}

/// First and PreUpdate read the same event stream. The event closing a menu
/// belongs to that menu, but later events in the same frame belong to play.
#[derive(Resource, Default)]
pub(crate) struct UiCapture {
    pub through: Option<usize>,
    /// A room download stops time without taking ownership of held controls.
    pub streaming: bool,
    pub selecting: bool,
    pub selector_through: Option<usize>,
    #[cfg(feature = "client")]
    pub console: bool,
    /// The primary seat owns the campaign panels, not the simulation clock.
    #[cfg(feature = "client")]
    pub modal: bool,
}

#[cfg(feature = "client")]
impl UiCapture {
    pub fn consumed(&self, id: usize) -> bool {
        self.modal
            || self.through.is_some_and(|last| id <= last)
            || self.selector_through.is_some_and(|last| id <= last)
    }
}

/// Clicks use the camera as drawn. Continuous aim is reprojected every
/// simulation step as the room scrolls.
#[cfg(feature = "client")]
pub(crate) type InputCamera<'w, 's> =
    Option<Single<'w, 's, (&'static Camera, &'static GlobalTransform), crate::client::MainCamera>>;

#[cfg(feature = "client")]
pub(crate) fn world_point(camera: &InputCamera, pixel: Option<Vec2>) -> Option<Vec2> {
    let &(view, transform) = camera.as_deref()?;
    view.viewport_to_world_2d(transform, pixel?).ok()
}

#[derive(bevy::ecs::system::SystemParam)]
struct Capture<'w, 's> {
    ui: Res<'w, UiCapture>,
    input:
        crate::LocalActor<'w, 's, (&'static mut Controls, &'static mut Pending), Without<Streamed>>,
    view: Option<
        Single<
            'w,
            's,
            (&'static Window, &'static mut ViewButtons),
            With<bevy::window::PrimaryWindow>,
        >,
    >,
    #[cfg(feature = "physics")]
    story: Option<Res<'w, crate::story::StoryState>>,
    #[cfg(feature = "physics")]
    options: Option<Res<'w, crate::options::GameOptions>>,
    #[cfg(feature = "client")]
    sats: Option<crate::LocalActor<'w, 's, &'static crate::play::sats::Sats>>,
    #[cfg(feature = "client")]
    pointer: Option<crate::LocalActor<'w, 's, &'static mut crate::play::Pointer>>,
}

fn collect(
    mut events: MessageReader<WindowEvent>,
    time: Res<Time<Virtual>>,
    bindings: Res<Bindings>,
    capture: Capture,
    #[cfg(feature = "client")] camera: InputCamera,
) {
    let (mut controls, mut pending) = capture.input.into_inner();
    let (window, mut view) = capture.view.map(Single::into_inner).unzip();
    let paused = time.is_paused() && !capture.ui.selecting && !capture.ui.streaming;
    #[cfg(feature = "physics")]
    {
        pending.gate_story(&mut controls, capture.story.as_deref());
        if let Some(options) = capture.options {
            controls.pickups = options.pickups;
        }
    }
    if bindings.is_changed() {
        controls.separate_hover = bindings.separate_hover();
    }
    #[cfg(feature = "client")]
    let (planning, project) = (
        capture.sats.as_ref().is_some_and(|sats| sats.planning()),
        |pixel| world_point(&camera, pixel),
    );
    #[cfg(not(feature = "client"))]
    let (planning, project) = (false, |_: Option<Vec2>| None);
    if let Some(view) = &mut view {
        view.zooms = 0;
        if !planning && (paused || pending.story_blocked || capture.ui.through.is_some()) {
            view.down.clear();
        }
    }
    if paused || capture.ui.through.is_some() {
        pending.cancel(&mut controls);
    } else if capture.ui.selector_through.is_some() {
        pending.capture_selector(&mut controls);
    }
    // Use the unified stream to preserve ordering between keyboard and mouse.
    for (event, id) in events.read_with_id() {
        if let Some((_, point)) = cursor_event(event) {
            if let Some(view) = &mut view {
                view.cursor = point;
            }
            continue;
        }
        if let WindowEvent::WindowFocused(focus) = event {
            pending.unfocused = !focus.focused;
            // Returning with Alt-Tab may not send a cursor move before a click.
            if focus.focused
                && let (Some(window), Some(view)) = (window, &mut view)
            {
                view.cursor = window.cursor_position();
            }
        }
        if lost_focus(event) {
            pending.cancel(&mut controls);
            if let Some(view) = &mut view {
                view.release();
                if pending.unfocused {
                    view.cursor = None;
                }
            }
            continue;
        }
        if pending.unfocused {
            continue;
        }
        let Some((button, state)) = InputButton::event(event) else {
            continue;
        };
        if capture.ui.streaming && state.is_pressed() {
            continue;
        }
        let selecting =
            capture.ui.selecting || capture.ui.selector_through.is_some_and(|end| id.id <= end);
        if selecting && state.is_pressed() && bindings.0.get(&button) != Some(&Action::Run) {
            continue;
        }
        let playable = !paused && capture.ui.through.is_none_or(|end| id.id > end);
        if (playable && !pending.story_blocked || planning)
            && let Some(view) = &mut view
        {
            view.button(button, state, &bindings);
        }
        if playable {
            let point = project(view.as_ref().and_then(|v| v.cursor));
            pending.button(button, state, &bindings, time.elapsed(), point);
        }
    }
    #[cfg(feature = "client")]
    if let Some(mut pointer) = capture.pointer
        && camera.is_some()
    {
        pointer.0 = project(view.as_ref().and_then(|v| v.cursor));
    }
}

fn apply(
    input: crate::LocalActor<(&mut Controls, &mut Pending), Without<Streamed>>,
    #[cfg(feature = "physics")] story: Option<Res<crate::story::StoryState>>,
) {
    let (mut controls, mut pending) = input.into_inner();
    #[cfg(feature = "physics")]
    {
        controls.suppressed = false;
        // A scene may take control between fixed ticks in one render frame.
        pending.gate_story(&mut controls, story.as_deref());
        if pending.story_blocked {
            return;
        }
    }
    controls.read_step(pending.held, &pending.edges);
    pending.edges.clear();
}

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ApplyControls;

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ReadButtons;

pub struct ControlsPlugin;

impl Plugin for ControlsPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<WindowEvent>()
            .init_resource::<Bindings>()
            .init_resource::<UiCapture>()
            .add_systems(PreUpdate, collect)
            .add_systems(FixedUpdate, apply.in_set(ReadButtons).in_set(ApplyControls));
    }
}

#[cfg(test)]
#[path = "../tests/unit/input.rs"]
mod tests;
