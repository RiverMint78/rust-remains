//! Local factory input. A window owns one seat even if its camera follows another.
use super::{
    LocalMotion, ViewParts,
    scene::{Campaign, Seat},
};
use crate::{
    input::{Action, InputButton, InputCamera, ViewButtons, cursor_event, lost_focus, world_point},
    motor::Player,
    play::{
        Loadout, PlayerId,
        coop::{self, Client},
        save::Atlas,
    },
};
use bevy::{prelude::*, window::WindowEvent};

pub fn enter_factory(app: &mut App) -> Result<(), String> {
    let library = app
        .world()
        .resource::<Atlas>()
        .library("random_plant")
        .ok_or("Factory map is missing")?;
    let (journey, room) = coop::factory(library, 17)?;
    app.insert_resource(journey)
        .insert_resource(room)
        .insert_resource(Loadout::SkipTraining);
    Ok(())
}

#[derive(Component, Default)]
pub(super) struct Controls {
    pub(super) console: super::console::Console,
    pub(super) events: Vec<WindowEvent>,
    pub(super) zoom: Option<crate::options::Zoom>,
}

fn with_client<T>(
    world: &mut World,
    seat: PlayerId,
    run: impl FnOnce(&mut Client) -> T,
) -> Option<T> {
    coop::player_component::<Client>(world, seat).map(|mut client| run(&mut client))
}

pub(super) fn capture(
    mut events: MessageReader<WindowEvent>,
    mut campaign: NonSendMut<Campaign>,
    source: Single<(&Seat, &mut Window, &mut ViewButtons, &mut Controls)>,
    bindings: Res<crate::input::Bindings>,
    camera: InputCamera,
    mut exit: MessageWriter<AppExit>,
) {
    let world = campaign.sim.world_mut();
    let (&Seat(seat), mut source, mut view, mut controls) = source.into_inner();
    controls.events.clear();
    view.zooms = 0;
    for event in events.read() {
        if matches!(event, WindowEvent::WindowCloseRequested(_)) {
            exit.write(AppExit::Success);
            continue;
        }
        controls.events.push(event.clone());
        if lost_focus(event) {
            with_client(world, seat, Client::release_buttons);
            view.release();
            if !source.focused {
                view.cursor = None;
            }
            continue;
        }
        if let Some((_, point)) = cursor_event(event) {
            view.cursor = point;
            continue;
        }
        if matches!(event, WindowEvent::WindowFocused(_)) {
            // Alt-Tab can return the stationary cursor without a move event.
            view.cursor = source.cursor_position();
            continue;
        }
        if controls.console.capture(seat, event) {
            controls.events.pop();
            with_client(world, seat, Client::release_buttons);
            view.release();
            continue;
        }
        if source.focused
            && let WindowEvent::KeyboardInput(key) = event
            && key.state.is_pressed()
            && !key.repeat
            && matches!(key.key_code, KeyCode::ArrowLeft | KeyCode::ArrowRight)
            && coop::cycle_observer(world, seat, key.key_code == KeyCode::ArrowRight)
        {
            controls.events.pop();
            continue;
        }
        let Some((button, state)) = InputButton::event(event) else {
            continue;
        };
        if !source.focused {
            continue;
        }
        // Spectators have no actor or menu. While playing, PipBuck owns
        // display shortcuts so rebinding and text input take precedence.
        if coop::observing(world, seat) != seat {
            if super::display_shortcut(
                event,
                matches!(source.mode, bevy::window::WindowMode::Windowed),
                &bindings,
            ) {
                super::toggle_window(&mut source);
            }
            continue;
        }
        let point = world_point(&camera, view.cursor);
        with_client(world, seat, |client| {
            if client.inspecting()
                || button == InputButton::Key(KeyCode::Escape)
                || matches!(
                    bindings.0.get(&button),
                    Some(
                        Action::Fullscreen
                            | Action::Pip
                            | Action::Inventory
                            | Action::Status
                            | Action::Skills
                            | Action::Medical
                            | Action::Map
                            | Action::Quest
                    )
                )
            {
                return;
            }
            view.button(button, state, &bindings);
            client.bound_button(button, state, point, &bindings);
        });
    }
    let inspecting = with_client(world, seat, |client| {
        client.separate_hover = bindings.separate_hover();
        client.cursor = world_point(&camera, view.cursor);
        client.inspecting()
    });
    if inspecting.unwrap_or(true) {
        view.release();
    }
}

// Body, horn, weapon, trail and shield sprites have absolute transforms
// authored in Update. Move them together before their glows are sampled.
pub(super) fn position_parts(
    time: Res<Time<Fixed>>,
    players: Query<(&Player, &LocalMotion, &ViewParts)>,
    mut parts: Query<(&mut Transform, &Visibility), With<Sprite>>,
) {
    let t = time.overstep_fraction();
    for (sim, local, sprites) in &players {
        let delta = (local.previous - sim.previous).lerp(local.feet - sim.feet, t);
        if delta != Vec2::ZERO {
            for &sprite in &sprites.0 {
                // Hidden parts skip their absolute pose update in Update.
                if let Ok((mut pose, visibility)) = parts.get_mut(sprite)
                    && *visibility != Visibility::Hidden
                {
                    pose.translation += delta.extend(0.);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::{Catalog, Kind, Role},
        input::Controls as Applied,
        play::{Journey, RoomVisit, Vitals},
    };
    use bevy::{
        input::{
            ButtonState::{self, Pressed, Released},
            keyboard::{Key, KeyboardInput, NativeKey},
        },
        window::WindowFocused,
    };

    use crate::play::coop::GUEST;

    fn preview() -> (App, Entity) {
        // Use the actual local command stream, without a level or a GPU.
        let mut sim = App::new();
        let mut data = crate::pip_data::PipData::default();
        data.entries.entry(Kind::Item).or_default();
        sim.add_plugins(coop::local_players(2))
            .insert_resource(data)
            .insert_resource(Catalog::fixture(&[
                ("pip", Role::Outfit),
                ("potion_rat", Role::Stack),
            ]))
            .insert_resource(crate::room::Room::test_grid(12, 8))
            .init_resource::<Time<Fixed>>()
            .init_resource::<crate::creature::CreatureData>()
            .init_resource::<crate::play::CastOrigins>()
            .init_resource::<crate::story::StoryState>()
            .init_resource::<Loadout>()
            .init_resource::<Journey>()
            .init_resource::<RoomVisit>();
        let world = sim.world_mut();
        world.spawn((
            Player::new(vec2(5., 3.)),
            crate::inventory::Inventory::default(),
            Vitals::new(default()),
        ));
        world.run_schedule(Startup);
        world.run_schedule(PostStartup);
        let mut shell = App::new();
        shell
            .add_message::<WindowEvent>()
            .init_resource::<crate::input::Bindings>()
            .add_systems(PreUpdate, capture);
        let world = shell.world_mut();
        world.insert_non_send(Campaign::new(sim));
        let id = world
            .spawn((
                Window {
                    focused: true,
                    ..default()
                },
                Seat(GUEST),
                ViewButtons::default(),
                Controls::default(),
            ))
            .id();
        (shell, id)
    }

    fn key(window: Entity, key_code: KeyCode, state: ButtonState) -> WindowEvent {
        WindowEvent::KeyboardInput(KeyboardInput {
            key_code,
            logical_key: Key::Unidentified(NativeKey::Unidentified),
            state,
            text: None,
            repeat: false,
            window,
        })
    }

    fn frame(shell: &mut World, steps: usize) -> Vec<(PlayerId, Action, ButtonState)> {
        shell.run_schedule(PreUpdate);
        let mut game = shell.non_send_mut::<Campaign>();
        let sim = game.sim.world_mut();
        let mut edges = Vec::new();
        for _ in 0..steps {
            sim.run_schedule(FixedFirst);
            sim.run_schedule(FixedUpdate);
            for (&id, input) in sim.query::<(&PlayerId, &Applied)>().iter(sim) {
                edges.extend(input.edges().iter().map(|e| (id, e.action, e.state)));
            }
        }
        edges
    }

    #[test]
    fn a_tap_between_steps_reaches_only_the_sending_seat_once() {
        let (mut app, guest) = preview();
        let shell = app.world_mut();
        shell
            .resource_mut::<crate::input::Bindings>()
            .0
            .insert(InputButton::Key(KeyCode::ArrowRight), Action::Punch);
        shell.write_message(key(guest, KeyCode::ArrowRight, Pressed));
        assert!(frame(shell, 0).is_empty());
        assert_eq!(shell.get::<Controls>(guest).unwrap().events.len(), 1);
        shell.write_message(key(guest, KeyCode::ArrowRight, Released));
        let edges: Vec<_> = [1, 4, 8, 0]
            .into_iter()
            .flat_map(|n| frame(shell, n))
            .collect();
        assert_eq!(
            edges,
            [
                (GUEST, Action::Punch, Pressed),
                (GUEST, Action::Punch, Released)
            ]
        );
        assert!(shell.get::<Controls>(guest).unwrap().events.is_empty());
    }

    #[test]
    fn focus_loss_releases_the_local_seat_and_a_spectator_cannot_drive() {
        let (mut app, guest) = preview();
        let shell = app.world_mut();
        shell.write_message(key(guest, KeyCode::KeyA, Pressed));
        shell.write_message(key(guest, KeyCode::ArrowRight, Pressed));
        let edges = frame(shell, 4);
        assert!(edges.contains(&(GUEST, Action::Left, Pressed)));
        assert!(edges.iter().all(|(id, _, _)| *id == GUEST));
        shell.get_mut::<Window>(guest).unwrap().focused = false;
        shell.write_message(WindowEvent::WindowFocused(WindowFocused {
            window: guest,
            focused: false,
        }));
        frame(shell, 4);
        {
            let mut game = shell.non_send_mut::<Campaign>();
            let sim = game.sim.world_mut();
            for input in sim.query::<&Applied>().iter(sim) {
                assert!(!input.held(Action::Left) && !input.held(Action::Right));
            }
            coop::watch_finale(sim, GUEST);
        }
        shell.get_mut::<Window>(guest).unwrap().focused = true;
        shell.write_message(key(guest, KeyCode::KeyF, Pressed));
        shell.write_message(key(guest, KeyCode::F11, Pressed));
        assert!(frame(shell, 4).is_empty());
        assert!(!matches!(
            shell.get::<Window>(guest).unwrap().mode,
            bevy::window::WindowMode::Windowed
        ));
    }
}
