//! Live planning keeps the world running. Scan and command use the same
//! rules as paused targeting, with each seat's pointer and input edges.
use super::*;

impl Sats {
    #[cfg(any(feature = "client", test))]
    pub(crate) fn rebind(&mut self, target: impl Fn(Entity) -> Option<Entity>) {
        // None means an intentional point shot. A lost lock must be refunded
        // unless the shot is already in progress.
        let remap = |old| target(old).unwrap_or(Entity::PLACEHOLDER);
        for order in &mut self.orders {
            order.target = order.target.map(remap);
        }
        if self.planning {
            for item in &mut self.screen.candidates {
                item.entity = remap(item.entity);
            }
            self.revision = self.revision.wrapping_add(1);
        }
    }

    fn refresh(&mut self, screen: Screen, cap: f32) {
        // A moving target can leave sight, die or be replaced while the plan is open.
        // Keep point shots intact. Only live locks and affordable orders survive.
        let len = self.orders.len();
        let cost = screen.spec.and_then(|s| s.reservation(screen.proficiency));
        let mut available = self.points().min(cap);
        self.orders.retain_mut(|order| {
            let Some(cost) = cost.filter(|&n| n <= available) else {
                return false;
            };
            if let Some(entity) = order.target {
                let Some(unit) = screen.candidates.iter().find(|c| c.entity == entity) else {
                    return false;
                };
                order.point = unit.center;
            }
            order.reserved = cost;
            available -= cost;
            true
        });
        if self.orders.len() != len || self.screen.candidates != screen.candidates {
            self.revision = self.revision.wrapping_add(1);
        }
        self.available = available;
        self.screen = screen;
    }
}

// Rescan at the simulation reference rate and before clicks.
pub(in crate::play) fn streamed(
    time: Res<Time<Fixed>>,
    targets: Targets,
    mut players: Query<
        (
            (&Player, &Inventory, &Vitals),
            (&vision::Vision, &ranged::Aim, &swing::Swing),
            &Pointer,
            &mut Controls,
            &mut Sats,
            &mut Focus,
        ),
        With<crate::input::Streamed>,
    >,
) {
    let frame = (time.elapsed_secs_f64() * f64::from(REFERENCE_HZ)).fract()
        < f64::from(time.delta_secs() * REFERENCE_HZ);
    for (actor, senses, pointer, mut controls, mut sats, mut focus) in &mut players {
        let mut presses = controls.edges().iter().filter(|e| e.state.is_pressed());
        let opening = !sats.planning();
        if opening && !presses.any(|e| e.action == Action::Sats) {
            continue;
        }
        if controls.suppressed() || (!opening && actor.1.selected() != sats.gear) {
            sats.clear();
            continue;
        }
        if opening || frame || !controls.edges().is_empty() {
            let Some((id, screen)) = targets.scan(actor, senses, &mut focus) else {
                if !opening {
                    sats.clear();
                    controls.suppress_step();
                }
                continue;
            };
            if opening {
                sats.open(id, screen, &mut focus);
            } else {
                sats.refresh(screen, actor.2.bonuses.value("maxOd", SATS_MAX_OD));
            }
        }
        for edge in presses {
            sats.screen.point_at(edge.cursor.or(pointer.0));
            sats.command(Some(edge.action), &mut focus);
            if !sats.planning() {
                break;
            }
        }
        sats.screen.point_at(pointer.0);
        controls.consume(&[
            Action::Attack,
            Action::Telekinesis,
            Action::Interact,
            Action::Sats,
        ]);
        controls.suppress_step();
    }
}

#[test]
fn live_plan_follows_a_lock_then_refunds_it_without_discarding_aimed_shots() {
    let spec = SatsSpec {
        cost: 18.,
        shots: 1,
        precision: 1.,
        anti_precision: 0.,
        deviation: 0.,
        vision: 1.,
        melee: false,
        hide_chance: false,
    };
    let mut state = Sats {
        planning: true,
        ..default()
    };
    let enemy = Entity::PLACEHOLDER;
    assert!(state.select(Some(enemy), Vec2::ZERO, &spec, 1.));
    assert!(state.select(None, Vec2::Y, &spec, 1.));
    let mut screen = Screen {
        spec: Some(spec),
        proficiency: 1.,
        ..default()
    };
    screen.candidates.push(Candidate {
        entity: enemy,
        center: Vec2::X,
        index: 0,
        size: Vec2::ONE,
        bounds: Rect::from_center_size(Vec2::X, Vec2::ONE),
        analysis: None,
        chance: Some(1.),
    });
    state.refresh(screen, SATS_MAX_OD);
    assert_eq!(state.aiming_at(), Some(Vec2::X));
    state.rebind(|_| None);
    state.refresh(
        Screen {
            spec: Some(spec),
            proficiency: 0.5,
            ..default()
        },
        SATS_MAX_OD,
    );
    assert_eq!(state.aiming_at(), Some(Vec2::Y));
    assert_eq!(state.available(), SATS_MAX_OD - spec.cost * 2.);
    state.cross_room(Vec2::X, None);
    assert!(!state.planning());
    assert_eq!(state.available(), SATS_MAX_OD);
}

#[test]
#[ignore = "requires the compiled starting inventory"]
fn live_sats_consumes_only_its_seats_controls_and_confirms_the_click_position() {
    use crate::input::{Bindings, InputButton, Pending, Streamed};
    use bevy::{ecs::system::RunSystemOnce, input::ButtonState};
    let (mut world, ..) = strike::mortal_target();
    world.init_resource::<CastOrigins>();
    let [planner, other] = [KeyCode::KeyV, KeyCode::KeyD].map(|key| {
        let mut bag = Inventory::new_game(world.resource::<Catalog>(), true);
        bag.finish_switch();
        world
            .spawn((
                Player::new(Vec2::ONE),
                Vitals::new(default()),
                bag,
                Streamed,
                vision::Vision::default(),
                ranged::Aim::default(),
                swing::Swing::default(),
                Pointer(Some(Vec2::Y)),
                Controls::pressing(&[key]),
                Focus::default(),
                Sats::default(),
            ))
            .id()
    });
    world.run_system_once(streamed).unwrap();
    assert!(world.get::<Sats>(planner).unwrap().planning());
    assert!(world.get::<Controls>(planner).unwrap().suppressed());
    assert!(!world.get::<Controls>(other).unwrap().suppressed());
    let mut pending = Pending::default();
    for button in [
        InputButton::Mouse(MouseButton::Left),
        InputButton::Key(KeyCode::KeyE),
    ] {
        pending.button(
            button,
            ButtonState::Pressed,
            &Bindings::default(),
            default(),
            Some(Vec2::X),
        );
    }
    pending
        .take_step(None, false, default())
        .apply(&mut world.get_mut::<Controls>(planner).unwrap());
    world.run_system_once(streamed).unwrap();
    let plan = world.get::<Sats>(planner).unwrap();
    assert!(!plan.planning());
    assert_eq!(plan.aiming_at(), Some(Vec2::X));
    assert!(
        !world
            .get::<Controls>(planner)
            .unwrap()
            .pressed(Action::Interact)
    );
}
