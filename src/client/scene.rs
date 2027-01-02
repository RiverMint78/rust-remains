//! A preview has one seat and one screen. The simulation owns every room.
//! A persistent, client-owned world animates the observed visit. The renderer
//! consumes only that projection and the window, including on zero-step frames.
use super::*;
use crate::{
    input::{Bindings, ViewButtons},
    options::GameOptions,
    play::coop,
};
use bevy::{camera::RenderTargetInfo, ecs::schedule::Schedules, time::TimeUpdateStrategy};
use std::{mem, time::Duration};
mod start;
pub use start::Start;
mod effects;
mod observe;
mod sprites;
mod ui;

#[derive(Component)]
pub(crate) struct Inspecting;

pub(super) struct Campaign {
    pub(super) sim: App,
    scene: Option<Scene>,
}

#[derive(Component)]
pub(super) struct Seat(pub(super) PlayerId);

#[derive(Resource, Clone, Copy)]
struct WindowView {
    seat: PlayerId,
    window: Entity,
    camera: Entity,
}

pub fn coop_at(root: &Path, lang: &str, visible: bool, seat: u8) -> Result<App, Box<dyn Error>> {
    campaign_at(root, lang, visible, seat, Start::Factory)
}

pub fn campaign_at(
    root: &Path,
    lang: &str,
    visible: bool,
    seat: u8,
    start: Start<'_>,
) -> Result<App, Box<dyn Error>> {
    if seat > 1 {
        return Err("expected seat 0 or 1".into());
    }
    let primary = PlayerId(seat.into());
    let mut sim = App::new();
    let mut shell = super::build(root, lang, visible, None, Some(&mut sim))?;

    start.install(&mut sim)?;
    sim.insert_resource(TimeUpdateStrategy::ManualDuration(
        Duration::from_secs(1) / crate::SIMULATION_HZ,
    ));
    sim.insert_resource(
        shell
            .world_mut()
            .remove_resource::<crate::play::CastOrigins>()
            .unwrap(),
    );
    install_room(&mut sim, coop::Listening(primary));
    sim.finish();
    sim.cleanup();
    sim.update();
    start.connect(sim.world_mut())?;

    console::install_view(&mut shell);
    crate::pip::install_layout(&mut shell);
    crate::pip::material(&mut shell);
    crate::sound::install_client(&mut shell);
    shell
        .init_resource::<crate::input::UiCapture>()
        .init_resource::<Bindings>()
        .init_resource::<crate::hud::PartyMarkers>()
        .init_resource::<GameOptions>()
        .insert_resource(Time::<Fixed>::from_hz(crate::SIMULATION_HZ.into()))
        .add_systems(PostStartup, move |world: &mut World| {
            connect(world, primary)
        })
        .add_systems(PreUpdate, seat::capture.after(bevy::input::InputSystems))
        .add_systems(FixedUpdate, step)
        .add_systems(
            RunFixedMainLoop,
            display.in_set(RunFixedMainLoopSystems::AfterFixedMainLoop),
        )
        .add_systems(Update, crate::hud::scale);
    shell.world_mut().insert_non_send(Campaign::new(sim));
    Ok(shell)
}

pub fn split_party(shell: &mut App) -> Result<usize, String> {
    coop::position_party(shell.world_mut().non_send_mut::<Campaign>().sim.world_mut())
}

pub(super) fn probe(app: &mut App) -> bool {
    if !app.world().contains_non_send::<Campaign>() {
        return false;
    }
    app.add_systems(
        Last,
        |game: NonSend<Campaign>, mut exit: MessageWriter<AppExit>| {
            let tick = coop::tick(game.sim.world());
            if tick >= u64::from(crate::SIMULATION_HZ / 2)
                && game.scene.as_ref().is_some_and(|s| s.ready)
            {
                eprintln!("Co-op preview ready after {tick} fixed steps");
                exit.write(AppExit::Success);
            }
        },
    );
    true
}

fn connect(shell: &mut World, seat: PlayerId) {
    let window = shell
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(shell)
        .unwrap();
    shell.entity_mut(window).insert((
        Seat(seat),
        ViewButtons::default(),
        seat::Controls::default(),
    ));
    let camera = shell
        .spawn((
            Camera2d,
            IsDefaultUiCamera,
            crate::hud::info::History::default(),
            ViewOf(window),
        ))
        .id();
    shell.insert_resource(WindowView {
        seat,
        window,
        camera,
    });
}

// Occupied rooms only record sound and handle commands. No render
// schedules, graphics assets, sprites or cameras are installed here.
pub(crate) fn inherit(main: &World, app: &mut App) {
    if let Some(listener) = main.get_resource::<coop::Listening>() {
        crate::story::install_mouse(app);
        install_room(app, *listener);
    }
}

fn install_room(app: &mut App, listener: coop::Listening) {
    app.insert_resource(listener)
        .init_resource::<crate::input::UiCapture>()
        .init_resource::<Language>()
        .init_resource::<crate::client::console::Console>();
    crate::play::debug::install(app);
    crate::sound::install_room(app);
}

fn presentation(materials: BodyMaterials) -> World {
    let mut app = App::new();
    app.insert_resource(materials)
        .init_resource::<Language>()
        .init_resource::<Bindings>()
        .init_resource::<GameOptions>()
        .init_resource::<crate::input::UiCapture>()
        .init_resource::<coop::Rules>()
        .add_message::<bevy::window::WindowEvent>()
        .add_message::<crate::play::Cue>()
        .register_required_components::<Player, LocalMotion>();
    effects::Effects::install(&mut app);
    prop_motion::install(&mut app);
    app.add_plugins(TransformPlugin);
    app.register_required_components::<Mesh2d, Visibility>();
    camera::install(&mut app);
    crate::hud::party::install(&mut app);
    crate::pip::install_session(&mut app);
    install_view(&mut app);
    app.add_systems(PostUpdate, seat::position_parts.before(glow::FollowSprites))
        .add_systems(
            PostUpdate,
            project
                .before(Projected)
                .in_set(bevy::camera::CameraUpdateSystems),
        );
    for (_, s) in app.world_mut().resource_mut::<Schedules>().iter_mut() {
        crate::serial_executor(s);
    }
    app.finish();
    app.cleanup();
    mem::take(app.world_mut())
}

fn project(
    windows: Query<&Window>,
    mut cameras: Query<(
        &ViewOf,
        &mut Camera,
        &mut Projection,
        &Transform,
        &mut GlobalTransform,
    )>,
) {
    for (view, mut camera, mut projection, transform, mut global) in &mut cameras {
        let w = windows.get(view.0).unwrap();
        projection.update(w.width(), w.height());
        camera.computed.target_info = Some(RenderTargetInfo {
            physical_size: w.physical_size(),
            scale_factor: w.scale_factor(),
        });
        camera.computed.clip_from_view = projection.get_clip_from_view();
        *global = (*transform).into();
    }
}

fn step(shell: &mut World) {
    let mut game = shell.remove_non_send::<Campaign>().unwrap();
    let sim = game.sim.world_mut();
    let seat = shell.resource::<WindowView>().seat;
    sim.resource_mut::<coop::Listening>().0 = coop::observing(sim, seat);
    coop::advance(&mut game.sim);
    let sim = game.sim.world_mut();
    let output = *shell.resource::<WindowView>();
    if let Some(scene) = select(shell, sim, output, &mut game.scene) {
        let target = scene.route.target;
        if scene.started {
            scene.view.run_schedule(FixedPreUpdate);
        }
        let sounds = coop::with_player(sim, target, |room, actor| {
            scene.capture(shell, room, actor, output, false);
            crate::sound::collect(room, target)
        })
        .unwrap();
        crate::sound::enqueue(shell, sounds);
        scene.animate(shell);
    }
    shell.insert_non_send(game);
}

fn display(shell: &mut World) {
    let mut game = shell.remove_non_send::<Campaign>().unwrap();
    let sim = game.sim.world_mut();
    shell
        .resource_mut::<crate::hud::PartyMarkers>()
        .refresh(sim);
    let output = *shell.resource::<WindowView>();
    if let Some(scene) = select(shell, sim, output, &mut game.scene) {
        let target = scene.route.target;
        let audio = coop::with_player(sim, target, |room, actor| {
            scene.capture(shell, room, actor, output, true);
            crate::sound::sample(room, target)
        })
        .unwrap();
        scene.draw(shell, output);
        crate::sound::listen(shell, audio);
    }
    shell.insert_non_send(game);
}

fn select<'a>(
    shell: &mut World,
    sim: &mut World,
    output: WindowView,
    current: &'a mut Option<Scene>,
) -> Option<&'a mut Scene> {
    let route = coop::route(sim, output.seat);
    if current.as_ref().map(|s| s.route) != route {
        let mut previous = current.take();
        if let Some(old) = &mut previous {
            old.ui.clear(shell);
            old.sprites.clear(shell);
            old.swap_log(shell, output);
        }
        if let Some(route) = route {
            let mut next = Scene::new(shell, output, route);
            if let Some(mut old) = previous {
                // Retain completed and predicted textures, never outgoing entity IDs.
                let mut art = old.view.remove_resource::<RoomArt>().unwrap();
                art.name.clear();
                art.water = default();
                next.view.insert_resource(art);
                crate::breakable::carry_marks(&mut old.view, &mut next.view);
                if old.route.room == route.room {
                    next.stream.follow(old.stream);
                }
            }
            *current = Some(next);
        }
    }
    current.as_mut()
}

impl Campaign {
    pub(super) fn new(sim: App) -> Self {
        Self { sim, scene: None }
    }
}

// Only the window and its private presentation world share graphics resources.
// Only held weapons, spray paint and the throw trail need assets during
// fixed steps. The UI, texture stores and other draw caches stay in the shell.
macro_rules! loans {
    ($name:ident, $($ty:ty),* $(,)?) => {
        fn $name(from: &mut World, to: &mut World) {
            $(to.insert_resource(from.remove_resource::<$ty>().unwrap());)*
        }
    };
}

loans!(
    animation_assets,
    Artwork,
    crate::room::HudArt,
    Assets<Mesh>,
    Assets<ColorMaterial>
);
loans!(
    frame_assets,
    AssetServer,
    crate::hud::PartyMarkers,
    Motion,
    crate::content::Media,
    UiFont,
    crate::room::HazardArt,
    ScreenBlend,
    FlashSprites,
    Assets<Image>,
    Assets<RoomImages>,
    Assets<Screen>,
    Assets<screen::FlashBlend>,
    Assets<FlashFill>,
    Assets<glow::Aura>,
    Assets<glow::Dash>,
    Assets<target::Target>,
    Assets<crate::play::vision::Shade>,
    Assets<crate::pip::Silhouette>
);

struct Scene {
    route: coop::Route,
    view: World,
    stream: observe::Observation,
    ids: observe::Ids,
    window: Entity,
    camera: Entity,
    pip: crate::pip::PipBuck,
    sprites: sprites::Sprites,
    ui: ui::Interface,
    started: bool,
    ready: bool,
    language: Option<bevy::ecs::change_detection::Tick>,
}

fn swap_text(shell: &mut World, world: &mut World) {
    mem::swap(
        shell.resource_mut::<Language>().bypass_change_detection(),
        world.resource_mut::<Language>().bypass_change_detection(),
    );
}

impl Scene {
    fn new(shell: &mut World, output: WindowView, route: coop::Route) -> Self {
        let mut view = presentation(shell.resource::<BodyMaterials>().clone());
        let guest = (output.seat != PlayerId::HOST).then_some(GuestView(output.seat));
        let mut window = view.spawn(shell.get::<Window>(output.window).unwrap().clone());
        if let Some(g) = guest {
            window.insert(g);
        } else {
            window.insert(PrimaryWindow);
        }
        let window = window.id();
        let camera = camera::spawn_camera(&mut view.commands(), window, guest);
        view.flush();
        let mut controls = shell.get_mut::<seat::Controls>(output.window).unwrap();
        controls.events.clear();
        let mut tracking = view.get_mut::<camera::Tracking>(camera).unwrap();
        tracking.zoom = controls.zoom;
        tracking.target = route.target;
        let mut scene = Self {
            route,
            window,
            camera,
            pip: crate::pip::PipBuck::new(&mut view, output.seat, camera),
            view,
            stream: default(),
            ids: default(),
            sprites: default(),
            ui: default(),
            started: false,
            ready: false,
            language: None,
        };
        scene.swap_log(shell, output);
        scene
    }

    fn swap_log(&mut self, shell: &mut World, output: WindowView) {
        use crate::hud::info::History;
        mem::swap(
            &mut *shell.get_mut::<History>(output.camera).unwrap(),
            &mut *self.view.get_mut::<History>(self.camera).unwrap(),
        );
    }

    // The local transport finishes all authoritative commands and copies
    // their results before either the animation or the display pass starts.
    fn capture(
        &mut self,
        shell: &mut World,
        source: &mut World,
        actor: Entity,
        output: WindowView,
        frame: bool,
    ) {
        let view = &mut self.view;
        if frame {
            let window = shell.get::<Window>(output.window).unwrap().clone();
            let buttons = shell.get::<ViewButtons>(output.window).unwrap().clone();
            view.entity_mut(self.window).insert((window, buttons));
        }
        view.insert_resource(*source.resource::<Time>());
        view.insert_resource(*source.resource::<Time<Fixed>>());
        view.insert_resource(*source.resource::<Time<Real>>());
        view.insert_resource(*source.resource::<Time<Virtual>>());
        if self.route.target == output.seat && (frame || crate::pip::PipBuck::pending(source)) {
            source
                .get_resource_or_init::<GameOptions>()
                .set_if_neq(*shell.resource::<GameOptions>());
            source.insert_resource(*shell.resource::<crate::sound::Mix>());
            source
                .get_resource_or_init::<Bindings>()
                .set_if_neq(shell.resource::<Bindings>().clone());
            swap_text(shell, source);
            let frame_delta = frame.then_some(shell.resource::<Time<Real>>().delta_secs());
            let mut controls = shell.get_mut::<seat::Controls>(output.window).unwrap();
            if frame {
                controls.console.apply(source, output.seat);
            }
            let fullscreen =
                self.pip
                    .submit(source, view, self.window, &mut controls.events, frame_delta);
            swap_text(shell, source);
            if fullscreen {
                super::toggle_window(&mut shell.get_mut::<Window>(output.window).unwrap());
            }
            shell
                .resource_mut::<Bindings>()
                .set_if_neq(source.resource::<Bindings>().clone());
            shell
                .resource_mut::<GameOptions>()
                .set_if_neq(*source.resource::<GameOptions>());
            shell
                .resource_mut::<crate::sound::Mix>()
                .set_if_neq(*source.resource::<crate::sound::Mix>());
        }
        let mut options = *shell.resource::<GameOptions>();
        if self.route.target == output.seat {
            options.pickups = source.get::<coop::Client>(actor).unwrap().pickups;
        }
        view.resource_mut::<GameOptions>().set_if_neq(options);
        self.stream.collect(source, actor, frame, view);
        self.stream.apply(view, &mut self.ids, frame);
        if frame && self.route.target == output.seat {
            self.pip.bind(view, self.ids.get(actor));
            if !source.get::<Focus>(actor).unwrap().notices.is_empty() {
                source.get_mut::<Focus>(actor).unwrap().notices.clear();
            }
        }
    }

    fn prepare(&mut self, shell: &mut World) {
        let view = &mut self.view;
        animation_assets(shell, view);
        if !self.started {
            frame_assets(shell, view);
            view.run_schedule(Startup);
            view.run_schedule(PostStartup);
            frame_assets(view, shell);
            self.started = true;
        }
    }

    fn animate(&mut self, shell: &mut World) {
        self.prepare(shell);
        let view = &mut self.view;
        view.run_schedule(FixedFirst);
        view.run_schedule(FixedUpdate);
        view.run_schedule(FixedPostUpdate);
        view.run_schedule(FixedLast);
        animation_assets(view, shell);
    }

    fn draw(&mut self, shell: &mut World, output: WindowView) {
        self.prepare(shell);
        let view = &mut self.view;
        let local = self.camera;
        self.ui.feedback(view, shell);
        view.insert_resource(*shell.resource::<Time>());
        view.insert_resource(*shell.resource::<Time<Real>>());
        view.insert_resource(*shell.resource::<Time<Fixed>>());
        view.insert_resource(*shell.resource::<Time<Virtual>>());
        view.insert_resource(*shell.resource::<crate::sound::Mix>());
        view.resource_mut::<Bindings>()
            .set_if_neq(shell.resource::<Bindings>().clone());
        let revision = shell.get_resource_ref::<Language>().unwrap().last_changed();
        swap_text(shell, view);
        if self.language.replace(revision) != Some(revision) {
            view.resource_mut::<Language>().set_changed();
        }
        frame_assets(shell, view);
        view.run_schedule(PreUpdate);
        view.run_schedule(RunFixedMainLoop);
        view.run_schedule(Update);
        view.run_schedule(PostUpdate);
        view.run_schedule(Last);
        view.run_schedule(First);
        shell.write_message_batch(view.resource_mut::<Messages<crate::play::Cue>>().drain());
        frame_assets(view, shell);
        animation_assets(view, shell);
        swap_text(shell, view);
        self.ready = !view.resource::<RoomArt>().pending;
        self.sprites.publish(view, shell, self.route.target);
        crate::cursor::publish(view, self.window, shell, output.window);
        shell.get_mut::<seat::Controls>(output.window).unwrap().zoom =
            view.get::<camera::Tracking>(local).unwrap().zoom;
        let mut target = shell.entity_mut(output.camera);
        target.insert((
            *view.get::<Transform>(local).unwrap(),
            view.get::<Projection>(local).unwrap().clone(),
        ));
        if let Some(field) = view.get::<refraction::Field>(local) {
            target.insert(field.clone());
        } else {
            target.remove::<refraction::Field>();
        }
        if let Some(filter) = view.get::<scene_filter::SceneFilter>(local) {
            target.insert(filter.clone());
        } else {
            target.remove::<scene_filter::SceneFilter>();
        }
        self.ui.publish(view, shell, local, output.camera);
        // This World runs schedules directly, outside App::update.
        view.clear_trackers();
    }
}

#[test]
fn presentation_schedules_initialize_without_a_simulation() {
    let mut world = presentation(BodyMaterials {
        normal: default(),
        frozen: default(),
    });
    assert!(!world.contains_resource::<coop::Session>());
    assert!(!world.contains_resource::<Journey>());
    let labels: Vec<_> = world
        .resource::<Schedules>()
        .iter()
        .map(|(_, schedule)| schedule.label())
        .collect();
    for label in labels {
        world.schedule_scope(label, |world, schedule| {
            schedule.initialize(world).unwrap();
        });
    }
}
