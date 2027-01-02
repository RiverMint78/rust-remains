use super::*;
use crate::input::InputButton;

// Y points up. A quarter turn takes 0.75 s in simulation time.
const TURN_RATE: f32 = std::f32::consts::TAU / 3.;
const HOLD: f32 = 0.2;

/// Ownership of the current Q/right-button press. It survives losing the
/// body to damage, distance, a spell, or a throw while Q is still down.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::play) enum TeleKey {
    #[default]
    Ready,
    Aiming,
    Grip,
}

impl TeleKey {
    pub(in crate::play) fn cancels_targeting(self, input: &Controls) -> bool {
        // Once a grip is established the same key can rotate the held object.
        self != Self::Grip
            && (input.chord(Action::Attack, Action::Telekinesis)
                || input.automatic() && input.active(Action::Telekinesis))
    }

    pub(in crate::play) fn sample(
        &mut self,
        input: &Controls,
        carrying: bool,
        using: bool,
    ) -> bool {
        use Action::Telekinesis;
        if input.suppressed() {
            return false;
        }
        let pressed = input.pressed(Telekinesis);
        let held = input.held(Telekinesis);
        // Retain the last owner's claim through a final release edge in
        // case a primary click preceded it in this same fixed step.
        if pressed || !held && !input.released(Telekinesis) {
            *self = Self::Ready;
        }
        if carrying {
            if pressed {
                *self = Self::Grip;
            }
            return pressed;
        }
        // Empty-handed E takes precedence. A Q held across its release
        // gets one attempt, then only an empty press may charge teleport.
        if !using && (pressed || held) && *self == Self::Ready {
            *self = Self::Aiming;
            return true;
        }
        false
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::play) enum Grip {
    Drop,
    Throw,
}

impl Grip {
    fn action(self) -> Action {
        match self {
            Self::Drop => Action::Telekinesis,
            Self::Throw => Action::Interact,
        }
    }

    fn speed(self) -> f32 {
        match self {
            Self::Drop => TURN_RATE,
            Self::Throw => -TURN_RATE,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Turn {
    entity: Entity,
    grip: Grip,
    elapsed: f32,
    // While the new key is undecided keep the previous rotation. A short
    // chord throws in either direction; a long one reverses the turn.
    previous: Option<Grip>,
    slow: bool,
}

#[derive(Default, Clone, Copy)]
struct TurnInput {
    press: Option<InputButton>,
    held: bool,
    released: bool,
    slow: bool,
}

impl Focus {
    pub(in crate::play) fn grip_input(
        &mut self,
        entity: Entity,
        can_turn: bool,
        input: &Controls,
        dt: f32,
    ) -> Option<Grip> {
        if input.suppressed() {
            return None;
        }
        self.used |= input.pressed(Action::Interact);
        // Never turn a held pickup key into a tap.
        let press = input.edges().iter().rev().find_map(|edge| {
            if !edge.state.is_pressed() {
                return None;
            }
            let grip = match edge.action {
                Action::Interact => Grip::Throw,
                Action::Telekinesis => Grip::Drop,
                _ => return None,
            };
            Some((grip, edge.button))
        });
        let grip = press
            .map(|(grip, _)| grip)
            .or_else(|| self.turn.as_ref().map(|t| t.grip))?;
        self.handle_grip(
            entity,
            can_turn,
            grip,
            TurnInput {
                press: press.map(|(_, button)| button),
                held: input.held(grip.action()),
                released: input.released(grip.action()),
                slow: input.held(Action::Run),
            },
            dt,
        )
    }

    pub(crate) fn turn_rate(&self, entity: Entity) -> f32 {
        match &self.turn {
            Some(turn)
                if self.carried == Some(entity)
                    && turn.entity == entity
                    && (turn.elapsed >= HOLD || turn.previous.is_some()) =>
            {
                turn.previous.unwrap_or(turn.grip).speed() * if turn.slow { 0.5 } else { 1. }
            }
            _ => 0.,
        }
    }

    /// Only a fresh keyboard press on an already held object arms a tap.
    /// A second key changes direction without dropping the object mid-turn.
    fn handle_grip(
        &mut self,
        entity: Entity,
        can_turn: bool,
        grip: Grip,
        input: TurnInput,
        dt: f32,
    ) -> Option<Grip> {
        if let Some(button) = input.press {
            if !matches!(button, InputButton::Key(_)) {
                self.turn = None;
                return Some(grip);
            }
            let previous = self
                .turn
                .as_ref()
                .filter(|t| t.entity == entity && t.grip != grip && t.elapsed >= HOLD)
                .map(|t| t.grip);
            self.turn = Some(Turn {
                entity,
                grip,
                elapsed: 0.,
                previous,
                slow: input.slow,
            });
        }
        let turn = self.turn.as_mut()?;
        if turn.entity != entity || !input.held {
            let tap = (turn.entity == entity && turn.elapsed < HOLD && input.released).then_some(
                if turn.previous.is_some() {
                    Grip::Throw
                } else {
                    turn.grip
                },
            );
            self.turn = None;
            return tap;
        }
        turn.slow = input.slow;
        turn.elapsed = (turn.elapsed + dt).min(HOLD);
        if turn.elapsed >= HOLD {
            turn.previous = None;
        }
        // A blocked hold owns its release too. Clearing the pending tap
        // leaves no command to repeat while the physical key stays down.
        if turn.elapsed >= HOLD && !can_turn {
            self.turn = None;
            self.notify("info/noRotate");
        }
        None
    }
}

#[test]
fn carrying_claims_one_press_even_if_the_grip_is_broken() {
    use Action::{Attack, Telekinesis};
    use KeyCode::{KeyE, KeyQ};
    let entity = Entity::PLACEHOLDER;
    let mut focus = Focus {
        carried: Some(entity),
        carried_mass: 2.,
        ..default()
    };
    for (first, next, speed) in [(KeyE, KeyQ, TURN_RATE), (KeyQ, KeyE, -TURN_RATE)] {
        let start = Controls::pressing(&[first]);
        assert_eq!(focus.grip_input(entity, true, &start, HOLD), None);
        assert_eq!(focus.turn_rate(entity), -speed);
        let switch = Controls::pressing(&[first, next]);
        assert!(focus.tele_key.sample(&switch, true, true));
        assert_eq!(focus.grip_input(entity, true, &switch, 0.), None);
        assert_eq!(focus.turn_rate(entity), -speed);
        assert_eq!(
            focus.grip_input(
                entity,
                true,
                &Controls::holding(&[Action::Interact, Action::Telekinesis]),
                HOLD
            ),
            None
        );
        assert_eq!(focus.turn_rate(entity), speed);
        focus.turn = None;
    }
    focus.drop_carried();
    assert_eq!(focus.carried_mass, 0.);
    let held = Controls::holding(&[Telekinesis, Attack]);
    assert!(!focus.tele_key.sample(&held, false, false));
    let mut world = World::new();
    world.spawn((focus, held));
    let mut step = Schedule::default();
    step.add_systems(cancel_targeting);
    step.run(&mut world);
    assert!(crate::local::<Controls>(&world).held(Attack));
    let mut focus = crate::local_mut::<Focus>(&mut world);
    assert!(
        focus
            .tele_key
            .sample(&Controls::pressing(&[KeyQ]), false, false)
    );
    assert_eq!(focus.tele_key, TeleKey::Aiming);
}

#[test]
fn rotating_chord_throws_without_changing_spin_and_shift_halves_speed() {
    let entity = Entity::PLACEHOLDER;
    for (first, next) in [(Grip::Drop, Grip::Throw), (Grip::Throw, Grip::Drop)] {
        let mut focus = Focus {
            carried: Some(entity),
            ..default()
        };
        let key = |g| {
            if g == Grip::Drop {
                KeyCode::KeyQ
            } else {
                KeyCode::KeyE
            }
        };
        let start = Controls::pressing(&[key(first), KeyCode::ShiftLeft]);
        assert_eq!(focus.grip_input(entity, true, &start, HOLD), None);
        assert_eq!(focus.turn_rate(entity), first.speed() * 0.5);
        let chord = Controls::pressing(&[key(first), key(next)]);
        assert_eq!(focus.grip_input(entity, true, &chord, HOLD * 0.5), None);
        assert_eq!(focus.turn_rate(entity), first.speed());
        let up = TurnInput {
            released: true,
            ..default()
        };
        assert_eq!(
            focus.handle_grip(entity, true, next, up, 0.),
            Some(Grip::Throw)
        );
    }
}

#[test]
fn turn_short_taps_and_opposite_holds_never_release_on_rotation() {
    let entity = Entity::PLACEHOLDER;
    let tick = 1. / crate::SIMULATION_HZ as f32;
    let mut focus = Focus {
        carried: Some(entity),
        ..default()
    };
    let hold = TurnInput {
        held: true,
        ..default()
    };
    let release = TurnInput {
        released: true,
        ..default()
    };
    for (grip, key, rate) in [
        (Grip::Drop, KeyCode::KeyQ, TURN_RATE),
        (Grip::Throw, KeyCode::KeyE, -TURN_RATE),
    ] {
        let press = TurnInput {
            press: Some(InputButton::Key(key)),
            ..hold
        };
        assert_eq!(focus.handle_grip(entity, true, grip, press, tick), None);
        assert_eq!(
            focus.handle_grip(entity, true, grip, release, tick),
            Some(grip)
        );
        assert_eq!(
            focus.handle_grip(
                entity,
                true,
                grip,
                TurnInput {
                    press: press.press,
                    ..release
                },
                tick
            ),
            Some(grip)
        );
        assert_eq!(focus.handle_grip(entity, true, grip, press, tick), None);
        for _ in 0..crate::SIMULATION_HZ / 4 {
            assert_eq!(focus.handle_grip(entity, true, grip, hold, tick), None);
        }
        assert_eq!(focus.turn_rate(entity), rate);
        assert_eq!(focus.handle_grip(entity, true, grip, release, tick), None);
        assert_eq!(focus.turn_rate(entity), 0.);
        assert_eq!(focus.handle_grip(entity, false, grip, press, tick), None);
        assert_eq!(
            focus.handle_grip(entity, false, grip, release, tick),
            Some(grip)
        );
    }
    let mouse = TurnInput {
        press: Some(InputButton::Mouse(MouseButton::Right)),
        ..hold
    };
    assert_eq!(
        focus.handle_grip(entity, true, Grip::Drop, mouse, tick),
        Some(Grip::Drop)
    );
}

#[test]
fn blocked_turn_warns_once_and_consumes_the_release() {
    let entity = Entity::PLACEHOLDER;
    let dt = 1. / crate::SIMULATION_HZ as f32;
    for (grip, key) in [(Grip::Drop, KeyCode::KeyQ), (Grip::Throw, KeyCode::KeyE)] {
        let mut focus = Focus {
            carried: Some(entity),
            ..default()
        };
        let press = Controls::pressing(&[key]);
        assert_eq!(focus.grip_input(entity, false, &press, dt), None);
        assert!(focus.notices.is_empty());
        let held = Controls::holding(&[grip.action()]);
        for _ in 0..crate::SIMULATION_HZ {
            assert_eq!(focus.grip_input(entity, false, &held, dt), None);
            assert_eq!(focus.turn_rate(entity), 0.);
        }
        assert_eq!(focus.notices.len(), 1);
        #[cfg(feature = "client")]
        assert_eq!(focus.notices[0].key, "info/noRotate");
        let release = TurnInput {
            released: true,
            ..default()
        };
        assert_eq!(focus.handle_grip(entity, false, grip, release, dt), None);
        assert_eq!(focus.carried, Some(entity));
        // A new short press still gets the normal drop or throw command.
        assert_eq!(focus.grip_input(entity, false, &press, dt), None);
        assert_eq!(
            focus.handle_grip(entity, false, grip, release, dt),
            Some(grip)
        );
        assert_eq!(focus.notices.len(), 1);
    }
}
