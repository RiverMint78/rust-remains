//! Camera projection uses logical pixels. Native size is defined in physical pixels.
//! The room's Y axis points up in Bevy and the pointer's Y axis points down.
use super::*;
use crate::{input::ViewButtons, options::Zoom, play::sats::Planner};
use bevy::{
    camera::{CameraUpdateSystems, RenderTarget, visibility::VisibilitySystems},
    transform::TransformSystems,
    ui::UiSystems,
    window::WindowRef,
};

pub(super) struct CameraPlugin;

/// The seat sending input stays fixed even while spectating another actor.
#[derive(Component, Clone, Copy)]
pub struct GuestView(pub PlayerId);

impl GuestView {
    pub(crate) fn seat(view: Option<&Self>) -> PlayerId {
        view.map_or(PlayerId::HOST, |v| v.0)
    }
}

/// Observation redirects the camera, combat HUD and sight mask only.
#[derive(Component, Clone, Copy, PartialEq)]
pub(crate) struct PlayerView {
    pub seat: PlayerId,
    pub operator: Entity,
    pub owner: Entity,
}

/// Campaign panels and the single speaker mix use the primary view.
pub(crate) type MainCamera = (With<Camera2d>, Without<GuestView>);

/// Rasterize at the current physical scale, keeping subpixel registration.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct WorldViews<'w, 's> {
    views: Query<'w, 's, (&'static ViewOf, &'static Projection), With<Camera2d>>,
    windows: Query<'w, 's, &'static Window>,
}

impl WorldViews<'_, '_> {
    pub(crate) fn density(&self, samples: u32) -> u32 {
        let Ok((source, Projection::Orthographic(view))) = self.views.single() else {
            return 1;
        };
        let Ok(window) = self.windows.get(source.0) else {
            return 1;
        };
        ((samples as f32 * window.scale_factor() / (view.scale * TILE)).ceil() as u32)
            .clamp(1, 4 * samples)
    }
}

/// Project annotations with the same camera as the current rendered world.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Projected;

impl Plugin for CameraPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Startup,
            |mut commands: Commands, window: Single<Entity, With<PrimaryWindow>>| {
                spawn_camera(&mut commands, *window, None);
            },
        );
        install(app);
        app.add_systems(
            PostUpdate,
            retarget
                .after(CameraUpdateSystems)
                .after(TransformSystems::Propagate)
                .before(Projected),
        );
    }
}
pub(super) fn install(app: &mut App) {
    app.init_resource::<Quake>()
        .add_systems(
            FixedFirst,
            track_aim.run_if(resource_exists::<crate::play::RoomVisit>),
        )
        .add_systems(
            RunFixedMainLoop,
            (
                change_zoom.in_set(RunFixedMainLoopSystems::BeforeFixedMainLoop),
                follow.after(crate::pip::open_panels),
            ),
        )
        .add_systems(FixedLast, shake.after(crate::play::RoomTransition))
        .add_systems(Update, (sky, room_borders, super::animate))
        // The caption and work meter change together. Propagating visibility
        // before projection leaves the old children's state for one frame.
        .configure_sets(
            PostUpdate,
            Projected
                .before(UiSystems::Prepare)
                .before(VisibilitySystems::VisibilityPropagate),
        );
}

pub(super) fn spawn_camera(
    commands: &mut Commands,
    window: Entity,
    guest: Option<GuestView>,
) -> Entity {
    commands.entity(window).insert(ViewButtons::default());
    let mut camera = commands.spawn((
        ViewOf(window),
        Camera2d,
        Tracking {
            target: GuestView::seat(guest.as_ref()),
            ..default()
        },
        PlayerView {
            seat: GuestView::seat(guest.as_ref()),
            operator: Entity::PLACEHOLDER,
            owner: Entity::PLACEHOLDER,
        },
    ));
    if let Some(guest) = guest {
        camera.insert((guest, RenderTarget::Window(WindowRef::Entity(window))));
    } else {
        camera.insert(IsDefaultUiCamera);
    }
    let owner = camera.id();
    for edge in [Border::Left, Border::Right, Border::Floor, Border::Ceiling] {
        commands.spawn((
            ViewOf(owner),
            edge,
            Sprite::from_color(Color::BLACK, Vec2::ONE),
            Visibility::Hidden,
        ));
    }
    commands.spawn((
        ViewOf(owner),
        Sky::default(),
        Sprite::default(),
        Visibility::Hidden,
    ));
    owner
}

// Mask the world once, including sprites crossing an exit and the player
// falling below a cliff. The HUD stays in the separate UI pass.
#[derive(Component)]
enum Border {
    Left,
    Right,
    Floor,
    Ceiling,
}

fn room_borders(
    windows: Query<&Window>,
    cameras: Query<(&ViewOf, &Projection, &Transform), With<Tracking>>,
    room: Res<Room>,
    mut bars: Query<(&ViewOf, &Border, &mut Transform, &mut Visibility), Without<Tracking>>,
) {
    for (owner, edge, mut pose, mut visibility) in &mut bars {
        let (source, projection, camera) = cameras.get(owner.0).unwrap();
        let window = windows.get(source.0).unwrap();
        let Projection::Orthographic(view) = projection else {
            continue;
        };
        let mut bar =
            Rect::from_center_size(camera.translation.truncate(), window.size() * view.scale);
        match edge {
            Border::Left => bar.max.x = 0.,
            Border::Right => bar.min.x = room.columns as f32,
            Border::Floor => bar.max.y = 0.,
            Border::Ceiling => bar.min.y = room.rows as f32,
        }
        if bar.size().min_element() <= 0. {
            visibility.set_if_neq(Visibility::Hidden);
            continue;
        }
        pose.set_if_neq(
            Transform::from_translation(bar.center().extend(100.))
                .with_scale(bar.size().extend(1.)),
        );
        visibility.set_if_neq(Visibility::Inherited);
    }
}

#[derive(Component, Default)]
pub(super) struct Sky(pub(super) String);

fn sky(
    windows: Query<&Window>,
    cameras: Query<(&ViewOf, &Projection, &Transform), With<Tracking>>,
    mut layers: Query<
        (
            &ViewOf,
            &mut Sky,
            &mut Sprite,
            &mut Transform,
            &mut Visibility,
        ),
        Without<Tracking>,
    >,
    journey: Res<Journey>,
    room: Res<Room>,
    server: Res<crate::vector::Artwork>,
    images: Res<Assets<Image>>,
) {
    for (owner, mut sky, mut sprite, mut pose, mut visibility) in &mut layers {
        let Some(backdrop) = journey.land.region.skies.get(&journey.scene.at) else {
            if !sky.0.is_empty() {
                sky.0.clear();
                sprite.image = default();
                *visibility = Visibility::Hidden;
            }
            continue;
        };
        // Two adjacent rooms can share an image but have different filters.
        let [r, g, b] = backdrop.tint;
        let tint = Color::srgb(r, g, b);
        if sprite.color != tint {
            sprite.color = tint;
        }
        let name = &backdrop.image;
        if sky.0 != *name {
            sky.0.clone_from(name);
            sprite.image = server.load(format!("skies/{name}"));
            *visibility = Visibility::Hidden;
        }
        let (source, projection, camera) = cameras.get(owner.0).unwrap();
        let window = windows.get(source.0).unwrap();
        let (Projection::Orthographic(projection), Some(image)) =
            (projection, images.get(&sprite.image))
        else {
            continue;
        };
        let screen = window.size();
        if screen.min_element() <= 0. {
            continue;
        }
        let room = vec2(room.columns as f32, room.rows as f32);
        let view = screen * projection.scale;
        // Tracking centers the room on every axis where it fits. Clip the sky
        // to this same intersection so the black bars never contain clouds.
        let visible = view.min(room);
        let rect = if view.cmpge(room).all() {
            // Grafon.setFonSize stretches the complete image onto the native room.
            None
        } else {
            // Otherwise the sky covers the window from its top left, independent
            // of scrolling. The room mask trims both sides of each letterboxed axis.
            let scale = (view / image.size_f32()).max_element();
            Some(Rect::from_center_size(view * 0.5 / scale, visible / scale))
        };
        if sprite.rect != rect || sprite.custom_size != Some(visible) {
            sprite.rect = rect;
            sprite.custom_size = Some(visible);
        }
        pose.set_if_neq(Transform::from_translation(
            camera.translation.truncate().extend(-1.),
        ));
        visibility.set_if_neq(Visibility::Inherited);
    }
}

// The planning cursor can stay still while the view underneath it moves.
// Clicks are already resolved in First using the view the player clicked on.
fn retarget(
    input: Single<&ViewButtons, With<PrimaryWindow>>,
    planner: Planner,
    mut sats: Single<&mut crate::play::sats::Sats>,
) {
    if sats.planning() {
        planner.cursor(&mut sats, input.cursor);
    }
}

impl Zoom {
    fn tile(self, window: &Window, room: Vec2, flight: bool) -> f32 {
        let axes = window.size() / room;
        // The flight arena temporarily overrides the view, never the preference.
        match if flight { Self::Fit } else { self } {
            Self::Native => TILE / window.scale_factor(),
            Self::Fill => axes.max_element(),
            Self::Fit => axes.min_element(),
            Self::Magnified => axes.min_element() * 1.5,
        }
    }
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct Tracking {
    pub(super) target: PlayerId,
    pub(super) zoom: Option<Zoom>,
    look: f32,
    last_y: Option<f32>,
    last_tile: f32,
    lag: f32,
}

#[derive(Resource, Default)]
pub(super) struct Quake {
    offset: Vec2,
    frames: f32,
}

// World.quake adds a screen-pixel impulse, then Camera.calc changes each
// axis independently once per source frame. Pause keeps the current sample.
fn shake(
    mut quake: ResMut<Quake>,
    visit: Res<crate::play::RoomVisit>,
    room: Res<Room>,
    options: Res<crate::options::GameOptions>,
    time: Res<Time<Fixed>>,
    (mut impulses, mut effects, mut pulses): (
        MessageReader<crate::play::CameraImpulse>,
        MessageReader<crate::play::TrapEffect>,
        MessageReader<crate::pulse::PulseFx>,
    ),
) {
    // Retire only the old room's shake, then apply the current step's impulses.
    if visit.is_changed() || !options.camera_shake {
        quake.offset = Vec2::ZERO;
        quake.frames = 0.;
    }
    if !options.camera_shake {
        effects.clear();
        pulses.clear();
        impulses.clear();
        return;
    }
    let mut frames = time.delta_secs() * REFERENCE_HZ;
    let traps = effects
        .read()
        .filter(|fx| fx.shake > 0.)
        .map(|fx| vec2(fastrand::f32() * 8. - 4., 0.8) * fx.shake);
    let quakes = pulses.read().filter_map(|pulse| {
        matches!(pulse, crate::pulse::PulseFx::Quake(_)).then_some(vec2(12., 3.))
    });
    for impulse in traps.chain(quakes).chain(impulses.read().map(|q| q.0)) {
        quake.offset = (quake.offset + impulse).clamp(Vec2::splat(-20.), Vec2::splat(20.));
        quake.frames = 0.;
        // Present the full impulse once before the first 30 Hz decay.
        frames = 0.;
    }
    if room.tremor > 0 {
        // Location.trus injects (n / 2, n) once per reference frame,
        // independently of display FPS and the one-shot explosion impulses.
        let ticks = (quake.frames + frames).floor();
        let impulse = vec2(0.5, 1.) * f32::from(room.tremor) * ticks;
        quake.offset = (quake.offset + impulse).min(Vec2::splat(20.));
    }
    if room.tremor == 0 && quake.offset == Vec2::ZERO {
        return;
    }
    quake.frames += frames;
    while quake.frames >= 1. {
        quake.frames -= 1.;
        for axis in 0..2 {
            let offset = &mut quake.offset[axis];
            if *offset != 0. && fastrand::f32() > 0.2 {
                *offset *= -(0.5 + fastrand::f32() * 0.3);
            }
            if offset.abs() < 1. {
                *offset = 0.;
            }
        }
    }
}

impl Tracking {
    fn follow_height(&mut self, y: f32, frames: f32) -> f32 {
        // Follow a quarter of the upward gap per source frame, with bounded lag.
        const RETAIN: f32 = 0.75;
        const RANGE: f32 = 50.;
        let last = self.last_y.replace(y);
        let delta = y - last.unwrap_or(y);
        if last.is_none() || delta.abs() >= RANGE * frames.max(1.) {
            self.lag = 0.;
        } else if frames > 0. {
            let step = delta / frames;
            if self.lag > 0. || step > 5. {
                let steady = 3. * step;
                self.lag =
                    (steady + (self.lag - steady) * RETAIN.powf(frames)).clamp(0., RANGE * RETAIN);
            }
        }
        y - self.lag
    }

    fn center(
        &mut self,
        feet: Vec2,
        look: Option<(bool, Option<Vec2>)>,
        screen: Vec2,
        room: Vec2,
        tile: f32,
        frames: f32,
    ) -> Vec2 {
        if self.last_tile != tile {
            self.last_y = None;
            self.last_tile = tile;
        }
        let half = screen * 0.5;
        let mut target = feet * tile;
        if look.is_none() {
            self.look = 0.;
        } else if look.is_some_and(|(active, _)| active) {
            self.look = (self.look + 0.05 * frames).min(1.);
        } else {
            self.look = (self.look - 0.2 * frames).max(0.);
        }
        if let Some((_, Some(point))) = look {
            target += (point - half) * vec2(1., -1.) * self.look;
        }
        // Leave a hundred screen pixels below the midpoint for the feet.
        // Manual look and story focus are not player motion.
        if self.look > 0. || look.is_none() {
            self.last_y = None;
            self.lag = 0.;
        } else {
            target.y = self.follow_height(target.y, frames);
        }
        target.y += 100.;
        let center = room * tile * 0.5;
        let travel = (center - half).max(Vec2::ZERO);
        target.clamp(center - travel, center + travel) / tile
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct ViewTarget<'w, 's> {
    windows: Query<'w, 's, (&'static Window, &'static ViewButtons)>,
    players: Query<
        'w,
        's,
        (
            Entity,
            &'static PlayerId,
            &'static Player,
            Option<&'static LocalMotion>,
        ),
    >,
    quake: Res<'w, Quake>,
    room: Res<'w, Room>,
    story: Res<'w, StoryState>,
    props: Query<
        'w,
        's,
        (
            &'static Prop,
            &'static Position,
            Has<crate::story::Revealed>,
            Option<&'static PreviousPose>,
            Option<&'static crate::creature::Brain>,
        ),
    >,
}

impl ViewTarget<'_, '_> {
    fn actor(&self, seat: PlayerId) -> Option<Entity> {
        self.players
            .iter()
            .find_map(|(entity, &id, ..)| (id == seat).then_some(entity))
    }

    fn view(&self, guest: Option<&GuestView>, watching: PlayerId) -> PlayerView {
        let seat = GuestView::seat(guest);
        let operator = self.actor(seat).unwrap_or(Entity::PLACEHOLDER);
        let owner = if watching == seat {
            operator
        } else {
            self.actor(watching).unwrap_or(Entity::PLACEHOLDER)
        };
        PlayerView {
            seat,
            operator,
            owner,
        }
    }

    fn subject(&self, seat: PlayerId, fraction: f32) -> Option<Vec2> {
        let target = self.story.for_actor(seat)?.camera_target()?;
        self.props
            .iter()
            .find_map(|(prop, pos, revealed, prev, brain)| {
                let obj = self.room.objects.get(prop.0)?;
                ((obj.enabled || revealed) && obj.is_script_target(target))
                    .then(|| PreviousPose::center(prev, brain, pos.0, fraction))
            })
    }

    fn project(
        &self,
        camera: &mut Tracking,
        source: Entity,
        view: PlayerView,
        zoom: Zoom,
        fraction: f32,
        seconds: f32,
    ) -> Option<(Vec2, f32)> {
        let (window, buttons) = self.windows.get(source).unwrap();
        if window.size().min_element() <= 0. {
            return None;
        }
        let (_, &id, player, motion) = self.players.get(view.owner).ok()?;
        let extent = vec2(self.room.columns as f32, self.room.rows as f32);
        let look = (buttons.looking(), buttons.cursor);
        let tile = camera
            .zoom
            .unwrap_or(zoom)
            .tile(window, extent, self.room.open_sky);
        let subject = if view.owner == view.operator {
            self.subject(id, fraction)
        } else {
            None
        };
        let feet = subject.unwrap_or_else(|| LocalMotion::feet_at(player, motion, fraction));
        let center = camera.center(
            feet,
            subject.is_none().then_some(look),
            window.size(),
            extent,
            tile,
            seconds * REFERENCE_HZ,
        );
        Some((center + self.quake.offset * vec2(-1., 1.) / tile, tile))
    }
}

fn change_zoom(
    target: ViewTarget,
    mut options: ResMut<crate::options::GameOptions>,
    mut views: Query<(&ViewOf, Option<&GuestView>, &mut Tracking)>,
    mut players: Query<(&mut Focus, Has<crate::input::Streamed>)>,
) {
    for (source, guest, mut tracking) in &mut views {
        let (_, buttons) = target.windows.get(source.0).unwrap();
        let seat = GuestView::seat(guest);
        let steps = buttons.zooms;
        if steps == 0 || target.room.open_sky || target.subject(seat, 1.).is_some() {
            continue;
        }
        let Some(owner) = target.actor(seat) else {
            continue;
        };
        let (mut focus, streamed) = players.get_mut(owner).unwrap();
        // Only the campaign writes the persistent preference.
        let zoom = if streamed {
            tracking.zoom.get_or_insert(options.zoom)
        } else {
            &mut options.zoom
        };
        for _ in 0..steps {
            *zoom = zoom.step(crate::options::Step::Next);
            focus.notify(format!("info/{}", zoom.key()));
        }
    }
}

// A single mouse sample can span several physics steps on a scrolling map.
// Keep held aim relative to the view at the start of each step.
// Presses retain the displayed world point captured in input::collect.
fn track_aim(
    mut cameras: Query<(&ViewOf, Option<&GuestView>, &mut Tracking)>,
    options: Res<crate::options::GameOptions>,
    target: ViewTarget,
    visit: Res<crate::play::RoomVisit>,
    fixed: Res<Time<Fixed>>,
    mut pointer: Query<&mut crate::play::Pointer, Without<crate::input::Streamed>>,
) {
    for (source, guest, mut camera) in &mut cameras {
        if visit.is_changed() {
            camera.last_y = None;
        }
        let view = target.view(guest, camera.target);
        if let Some((center, tile)) = target.project(
            &mut camera,
            source.0,
            view,
            options.zoom,
            1.,
            fixed.delta_secs(),
        ) && guest.is_none()
            && let Ok(mut pointer) = pointer.get_mut(view.operator)
        {
            let (window, buttons) = target.windows.get(source.0).unwrap();
            pointer.0 = buttons
                .cursor
                .map(|p| center + (p - window.size() * 0.5) * vec2(1., -1.) / tile);
        }
    }
}

fn follow(
    options: Res<crate::options::GameOptions>,
    target: ViewTarget,
    menu: Res<crate::pip::Menu>,
    mut cameras: Query<(
        &ViewOf,
        Option<&GuestView>,
        &mut PlayerView,
        &mut Tracking,
        &mut Projection,
        &mut Transform,
    )>,
    visit: Res<crate::play::RoomVisit>,
    (fixed, time, sats): (
        Res<Time<Fixed>>,
        Res<Time<Real>>,
        Query<&crate::play::sats::Sats, Without<crate::input::Streamed>>,
    ),
) {
    for (source, guest, mut player, mut tracking, mut projection, mut transform) in &mut cameras {
        if player.set_if_neq(target.view(guest, tracking.target)) || visit.is_changed() {
            tracking.last_y = None;
        }
        // Paused targeting still pans. Ordinary display frames sample the
        // intervening fraction without advancing the fixed tracking state.
        let mut sample = *tracking;
        let planning = sats.get(player.operator).is_ok_and(|s| s.planning());
        let (view, seconds) = if planning && !menu.open && !menu.unfocused {
            (&mut *tracking, time.delta_secs())
        } else {
            (&mut sample, fixed.overstep().as_secs_f32())
        };
        let Some((center, tile)) = target.project(
            view,
            source.0,
            *player,
            options.zoom,
            fixed.overstep_fraction(),
            seconds,
        ) else {
            continue;
        };
        let scale = tile.recip();
        if let Projection::Orthographic(current) = &*projection
            && current.scale != scale
        {
            *projection = Projection::Orthographic(OrthographicProjection {
                scale,
                ..OrthographicProjection::default_2d()
            });
        }
        if transform.translation.truncate() != center {
            transform.translation = center.extend(transform.translation.z);
        }
    }
}

#[cfg(feature = "coop")]
#[test]
fn spectating_switches_the_camera_without_transferring_controls() {
    use bevy::ecs::system::RunSystemOnce;
    let mut app = App::new();
    app.add_plugins(CameraPlugin)
        .init_resource::<StoryState>()
        .init_resource::<crate::pip::Menu>()
        .init_resource::<crate::play::RoomVisit>()
        .init_resource::<crate::options::GameOptions>()
        .init_resource::<Time<Virtual>>()
        .init_resource::<Time<Fixed>>()
        .init_resource::<Time<Real>>();
    let world = app.world_mut();
    world.resource_mut::<crate::options::GameOptions>().zoom = Zoom::Native;
    world.insert_resource(Room::test_grid(48, 25));
    let guest = world
        .spawn((Window::default(), GuestView(PlayerId(1))))
        .id();
    // The confirmed positions are deliberately opposite each seat's prediction.
    let prediction = |x| LocalMotion {
        previous: vec2(x, 1.),
        feet: vec2(x, 1.),
    };
    let main = world
        .spawn((Player::new(vec2(47., 1.)), prediction(1.)))
        .id();
    let teammate = world
        .spawn((
            crate::RemotePlayer,
            crate::input::Streamed,
            PlayerId(1),
            Player::new(vec2(1., 1.)),
            prediction(47.),
        ))
        .id();
    let other = spawn_camera(&mut world.commands(), guest, Some(GuestView(PlayerId(1))));
    world.flush();
    world.run_system_once(follow).unwrap();
    world.run_system_once(room_borders).unwrap();
    let guest_x = world.get::<Transform>(other).unwrap().translation.x;
    // The spectator sees the host but view commands still belong to the guest.
    world.get_mut::<Tracking>(other).unwrap().target = PlayerId::HOST;
    world.run_system_once(follow).unwrap();
    assert_eq!(world.get::<PlayerView>(other).unwrap().owner, main);
    assert_eq!(world.get::<PlayerView>(other).unwrap().operator, teammate);
    assert!(world.get::<Transform>(other).unwrap().translation.x < guest_x);
    world.get_mut::<ViewButtons>(guest).unwrap().zooms = 1;
    world.run_system_once(change_zoom).unwrap();
    assert!(world.get::<Focus>(main).unwrap().notices.is_empty());
    assert_eq!(world.get::<Focus>(teammate).unwrap().notices.len(), 1);
    // A dead spectator has no enabled actor to receive input.
    use bevy::ecs::entity_disabling::Disabled;
    world.entity_mut(teammate).insert(Disabled);
    world.run_system_once(follow).unwrap();
    let spectator = world.get::<PlayerView>(other).unwrap();
    assert_eq!(spectator.seat, PlayerId(1));
    assert_eq!(spectator.owner, main);
    assert_eq!(spectator.operator, Entity::PLACEHOLDER);
    world.entity_mut(teammate).remove::<Disabled>();
    world.get_mut::<Tracking>(other).unwrap().target = PlayerId(1);
    let mut fallen = crate::play::Vitals::new(default());
    fallen.downed = Some(default());
    world.entity_mut(main).insert(fallen);
    world.run_system_once(follow).unwrap();
    assert_eq!(world.get::<PlayerView>(other).unwrap().owner, teammate);
    // Loading a new game can replace the observed actor.
    world.get_mut::<Tracking>(other).unwrap().target = PlayerId::HOST;
    world.despawn(main);
    let replacement = world.spawn(Player::new(vec2(1., 1.))).id();
    world.run_system_once(follow).unwrap();
    assert_eq!(world.get::<PlayerView>(other).unwrap().owner, replacement);
    let density = |views: WorldViews| views.density(2);
    let mut projection = world.get_mut::<Projection>(other).unwrap();
    let Projection::Orthographic(view) = &mut *projection else {
        unreachable!()
    };
    view.scale = 0.5 / TILE;
    assert_eq!(world.run_system_once(density).unwrap(), 4);
    world.despawn(guest);
    assert!(world.get_entity(other).is_err());
    assert_eq!(world.query::<&Border>().iter(world).count(), 0);
}

#[test]
fn entering_a_scrolled_room_reprojects_the_pointer_before_the_next_shot() {
    use crate::{options::GameOptions, play::Pointer};
    let mut world = World::new();
    let mut schedule = Schedule::default();
    schedule.add_systems(track_aim);
    world.init_resource::<Quake>();
    let window = world
        .spawn((
            Window {
                resolution: (1920, 1080).into(),
                ..default()
            },
            PrimaryWindow,
        ))
        .id();
    world.spawn((Tracking::default(), ViewOf(window)));
    let actor = world.spawn(Player::new(vec2(1., 4.))).id();
    world.insert_resource(Room::test_grid(48, 25));
    world.init_resource::<crate::play::RoomVisit>();
    world.init_resource::<StoryState>();
    let mut clock = Time::<Fixed>::from_hz(f64::from(crate::SIMULATION_HZ));
    clock.advance_by(clock.timestep());
    world.insert_resource(clock);
    world.entity_mut(window).insert(ViewButtons::default());
    world.get_mut::<ViewButtons>(window).unwrap().cursor = Some(vec2(60., 540.));
    *crate::local_mut::<Pointer>(&mut world) = Pointer(Some(vec2(17., 4.)));
    world.init_resource::<GameOptions>();
    for (mode, x) in [(Zoom::Magnified, 1.), (Zoom::Fit, 1.5)] {
        world.resource_mut::<GameOptions>().zoom = mode;
        schedule.run(&mut world);
        assert!((crate::local::<Pointer>(&world).0.unwrap().x - x).abs() < 0.001);
    }
    // Same cursor sample, multiple simulation steps in a scrolling view.
    world.resource_mut::<GameOptions>().zoom = Zoom::Magnified;
    world.get_mut::<ViewButtons>(window).unwrap().cursor = Some(vec2(1020., 540.));
    for x in [20., 20.05, 20.1, 20.15] {
        world.get_mut::<Player>(actor).unwrap().feet.x = x;
        schedule.run(&mut world);
        assert!((crate::local::<Pointer>(&world).0.unwrap().x - x - 1.).abs() < 0.001);
    }
}

#[test]
fn jump_tracking_does_not_release_a_full_frame_of_lag() {
    for fps in [30., 60., 120., 144., 165., 240.] {
        let mut camera = Tracking::default();
        let dt = REFERENCE_HZ / fps;
        let mut prev = camera.follow_height(400., dt);
        let mut peak = 0.;
        for frame in 1..=(fps as usize) {
            let t = frame as f32 * dt;
            let y = 400. + (20. * t - t * t).max(0.);
            let next = camera.follow_height(y, dt);
            let speed = (next - prev) / dt;
            assert!(speed.abs() <= 20.01, "{fps} Hz frame {frame}: {speed}");
            if t <= 10. {
                assert!(next >= prev);
            }
            peak = f32::max(peak, next);
            prev = next;
        }
        assert!(peak > 475. && peak <= 500.);
        assert_eq!(prev, 400.);
        assert_eq!(camera.follow_height(800., dt), 800.);
    }
}

#[test]
fn zoom_keeps_native_pixels_and_distinct_framing_at_every_dpi() {
    use bevy::window::WindowResolution;
    let room = vec2(48., 25.);
    let mut window = Window::default();
    for (width, height, fill, fit) in [
        (1920, 1080, vec2(25. * 16. / 9., 25.), vec2(48., 27.)),
        (2400, 948, vec2(48., 18.96), vec2(2400. / (948. / 25.), 25.)),
    ] {
        for dpi in [1., 1.25, 2.] {
            window.resolution =
                WindowResolution::new(width, height).with_scale_factor_override(dpi);
            for (mode, expected) in [
                (Zoom::Native, window.physical_size().as_vec2() / TILE),
                (Zoom::Fill, fill),
                (Zoom::Fit, fit),
                (Zoom::Magnified, fit / 1.5),
            ] {
                let view = window.size() / mode.tile(&window, room, false);
                assert!(
                    view.distance(expected) < 0.001,
                    "{mode:?}, {width}x{height} at {dpi}: {view}"
                );
            }
        }
    }
}

#[test]
fn flight_arena_stays_visible_across_load_zoom_and_resize() {
    let field = vec2(144., 75.);
    let mut window = Window::default();
    for (w, h) in [(1280, 720), (2560, 1080), (1280, 1024), (3840, 2160)] {
        window.resolution =
            bevy::window::WindowResolution::new(w, h).with_scale_factor_override(1.5);
        for zoom in [Zoom::Native, Zoom::Fill, Zoom::Fit, Zoom::Magnified] {
            let tile = zoom.tile(&window, field, true);
            let extra = window.size() / tile - field;
            assert!(extra.min_element().abs() < 0.001);
            let mut camera = Tracking::default();
            for feet in [Vec2::ZERO, field] {
                let center = camera.center(feet, None, window.size(), field, tile, 1.);
                assert!(center.distance(field / 2.) < 0.001);
            }
        }
    }
}
