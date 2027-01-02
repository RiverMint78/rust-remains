use crate::client::{LocalMotion, PlayerView, PreviousPose, UiFont, ViewOf, ViewParts};
use crate::{
    catalog::Catalog,
    input::{Action, Bindings, rebind::binding},
    inventory::Inventory,
    motor::Player,
    pip::FitLine,
    pip_data::Align,
    play::{CriticalHealth, Drop, Focus, Journey, PlayerId, TargetBody, Vitals},
    room::{HudArt, Kind as ObjectKind, Language, REFERENCE_HZ, Room},
    story::{Content, StoryState},
};
use avian2d::prelude::Position;
use bevy::{prelude::*, text::FontHinting};

mod effects;
pub(crate) mod favorites;
pub(crate) mod info;
mod interaction;
mod numbers;
mod observation;
#[cfg(feature = "coop")]
pub(crate) mod party;
mod pickup;
mod quick;
mod status;
mod tele;
mod vitals;
pub use observation::Observation;
#[cfg(feature = "coop")]
pub(crate) use party::PartyMarkers;
pub(crate) use pickup::{CaptiveSpeech, NpcSpeech, SpeakerLine, item_name};
pub use tele::{ThrowArrow, ThrowTrail};
pub(crate) use vitals::BossFrame;

pub struct HudPlugin;

impl Plugin for HudPlugin {
    fn build(&self, app: &mut App) {
        pickup::install(app);
        favorites::install(app);
        tele::install(app);
        vitals::install(app);
        app.register_required_components::<Camera2d, Sightline>()
            .register_required_components::<Camera2d, info::History>()
            .register_required_components::<Camera2d, numbers::Labels>()
            .add_systems(PostStartup, effects::load_icons)
            .add_systems(PreUpdate, (info::setup, setup))
            .add_systems(
                Update,
                (
                    gauges,
                    effects::update,
                    quick::draw,
                    status::draw
                        .after(favorites::visibility)
                        .after(update)
                        .after(quick::draw),
                    update,
                ),
            )
            .add_systems(
                PostUpdate,
                (
                    project_sightline,
                    (info::update, clear_sightline).after(project_sightline),
                    hover,
                    numbers::draw,
                    observation::update,
                )
                    .in_set(crate::client::Projected),
            );
    }
}

// Store the values the player can actually read. Internal fractions move
// every tick, but a counter should only be formatted on a visible change.
#[derive(Component, PartialEq)]
enum Label {
    Health(Option<[f32; 2]>),
    PetTimer(Option<u32>),
    Status(StatusReading),
}
#[derive(Component)]
struct Gauge {
    key: &'static str,
    width: f32,
    bounds: Rect,
    opacity: f32,
    frames: Box<[Rect]>,
    started: Option<f64>,
}

/// GUI.allOff affects PipBuck readouts independently of the story's HUD
/// switch. World-space labels and prompts remain available during an EMP.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct PipDisplay<'w> {
    menu: Res<'w, crate::pip::Menu>,
    story: Res<'w, StoryState>,
}

impl PipDisplay<'_> {
    pub(crate) fn visible(&self, seat: PlayerId, stats: &Vitals) -> bool {
        !stats.pip_off()
            && !self.menu.covers_for(seat)
            && self.story.for_actor(seat).is_none_or(|story| story.hud)
    }

    pub(crate) fn controls_visible(&self, seat: PlayerId, stats: &Vitals) -> bool {
        self.visible(seat, stats)
            && !self
                .story
                .for_actor(seat)
                .is_some_and(StoryState::input_blocked)
    }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Node {
    Node {
        position_type: PositionType::Absolute,
        left: px(x),
        top: px(y),
        width: px(w),
        height: px(h),
        ..default()
    }
}

/// Above Full HD preserve the 1080p framing for a given aspect ratio.
/// Window dimensions are logical pixels, so Windows DPI is already applied.
pub(crate) fn large_screen_scale(size: Vec2) -> f32 {
    (size / vec2(1920., 1080.)).min_element().max(1.)
}

/// Keep each panel at native size while it fits, up to Full HD.
pub(crate) fn fit_scale(size: Vec2, extent: Vec2) -> f32 {
    (size / extent).min_element().min(large_screen_scale(size))
}

pub(crate) fn scale_factor(size: Vec2) -> f32 {
    if size.min_element() > 0. {
        fit_scale(size, vec2(1280., 720.))
    } else {
        1.
    }
}

pub(crate) fn camera_scale(camera: &Camera) -> f32 {
    camera.logical_target_size().map_or(1., scale_factor)
}

pub(crate) fn scale(window: Single<&Window>, mut ui: ResMut<UiScale>) {
    let ratio = scale_factor(window.size());
    if ui.0 != ratio {
        ui.0 = ratio;
    }
}

#[test]
fn hud_resize_preserves_native_gauges_and_small_window_fit() {
    let mut app = App::new();
    app.init_resource::<UiScale>().add_systems(Update, scale);
    let id = app
        .world_mut()
        .spawn((Window::default(), bevy::window::PrimaryWindow))
        .id();
    for (width, height, expected) in [
        (960., 540., 0.75),
        (1920., 1080., 1.),
        (2560., 1440., 4. / 3.),
        (3440., 1440., 4. / 3.),
        (3840., 2160., 2.),
        (1280., 600., 600. / 720.),
    ] {
        app.world_mut()
            .get_mut::<Window>(id)
            .unwrap()
            .resolution
            .set(width, height);
        app.update();
        assert_eq!(app.world().resource::<UiScale>().0, expected);
    }
}

fn setup(
    mut commands: Commands,
    server: Res<crate::vector::Artwork>,
    art: Res<HudArt>,
    story: Res<Content>,
    font: Res<UiFont>,
    mut fills: ResMut<Assets<crate::client::FlashFill>>,
    cameras: Query<Entity, Added<Camera2d>>,
) {
    for camera in &cameras {
        spawn_gauges(&mut commands, camera, &server, &art);
        vitals::spawn_boss(&mut commands, camera, &server, &art);
        spawn_labels(&mut commands, camera, &art, &font);
        effects::spawn_slots(&mut commands, camera, &art, &font, &server);
        spawn_target(&mut commands, camera, &server, &art, &story, &font);
        tele::setup(&mut commands, camera, &art, &server, &mut fills);
        observation::setup(&mut commands, camera);
    }
}

fn spawn_readout<'a>(
    commands: &'a mut Commands,
    camera: Entity,
    bundle: impl Bundle,
) -> bevy::ecs::system::EntityCommands<'a> {
    commands.spawn((ViewOf(camera), UiTargetCamera(camera), bundle))
}

// Floating text keeps its layout box. Snap the projected top-left corner
// to the target window's physical pixels, including the authored offset.
pub(crate) fn place_caption(
    mut label: bevy::ecs::system::EntityCommands,
    camera: &Camera,
    transform: &GlobalTransform,
    point: Vec2,
    offset: Vec2,
    scale: f32,
    hidden: bool,
) {
    let projected = camera.world_to_viewport(transform, point.extend(0.));
    let Some(pos) = projected.ok().filter(|_| !hidden) else {
        label.insert_if_neq(Visibility::Hidden);
        return;
    };
    let density = camera.target_scaling_factor().unwrap_or(1.) * scale;
    let pos = ((pos / scale + offset) * density).round() / density;
    label
        .insert_if_neq(Visibility::Inherited)
        .insert_if_neq(UiTransform::from_translation(Val2::px(pos.x, pos.y)));
}

#[test]
fn floating_text_moves_on_physical_pixels_without_invalidating_layout() {
    let mut camera = Camera::default();
    camera.computed.target_info = Some(bevy::camera::RenderTargetInfo {
        physical_size: UVec2::new(1280, 720),
        scale_factor: 1.5,
    });
    let mut world = World::new();
    let label = world.spawn(rect(0., 0., 80., 20.)).id();
    world.clear_trackers();
    for (y, top) in [(0., 368.), (0.1, 332.)] {
        place_caption(
            world.commands().entity(label),
            &camera,
            &GlobalTransform::IDENTITY,
            vec2(0., y),
            vec2(-12., 7.),
            0.8,
            false,
        );
        world.flush();
        let entity = world.entity(label);
        assert!(!entity.get_ref::<Node>().unwrap().is_changed());
        let shift = entity.get::<UiTransform>().unwrap().translation;
        assert_eq!(shift, Val2::px(626. / 1.2_f32, top / 1.2_f32));
    }
}

fn spawn_gauges(
    commands: &mut Commands,
    camera: Entity,
    server: &crate::vector::Artwork,
    art: &HudArt,
) {
    let layers = [
        "blood",
        "pet_hp",
        "pet_frame",
        "pet_icon",
        "heal_mana",
        "mana",
        "healhp",
        "hp",
        "rad",
        "frame",
        "drad",
        "xp",
        "xp_frame",
    ];

    let hp = gauge_bounds(art, "hp");
    let vitals = hp.union(gauge_bounds(art, "mana"));
    let pet_bounds = gauge_bounds(art, "pet_icon")
        .union(gauge_bounds(art, "pet_frame"))
        .union(gauge_bounds(art, "pet_timer"));
    for (depth, key) in layers.into_iter().enumerate() {
        let source = match key {
            "healhp" => "hp",
            "heal_mana" => "mana",
            _ => key,
        };
        let bounds = gauge_bounds(art, source);
        let canvas = if key == "xp_frame" {
            bounds.inflate(0.5)
        } else {
            bounds
        };
        let opacity = match key {
            "healhp" => 102. / 256.,
            "heal_mana" => 0.18,
            _ => 1.,
        };
        let frames: Box<[Rect]> = (1..)
            .map_while(|i| art.0.get(&format!("{source}/{i}")))
            .map(|&[x, y, w, h]| Rect::new(x, y, x + w, y + h))
            .collect();
        let image = ImageNode {
            color: Color::WHITE.with_alpha(opacity),
            image_mode: bevy::ui::widget::NodeImageMode::Stretch,
            rect: frames.first().copied(),
            ..ImageNode::new(server.load(format!("hud/{source}")))
        };
        spawn_readout(
            commands,
            camera,
            (
                rect(canvas.min.x, canvas.min.y, canvas.width(), canvas.height()),
                ZIndex(depth as i32 - layers.len() as i32),
                image,
                Gauge {
                    key,
                    width: bounds.width(),
                    bounds: match source {
                        "hp" | "mana" | "rad" | "frame" => vitals,
                        _ if key.starts_with("pet_") => pet_bounds,
                        _ => bounds,
                    },
                    opacity,
                    frames,
                    started: None,
                },
            ),
        );
    }
}

fn spawn_labels(commands: &mut Commands, camera: Entity, art: &HudArt, font: &UiFont) {
    let hp = gauge_bounds(art, "hp");
    let mint = TARGET_TEXT;
    let mut label = |role, node: Node, size: f32, color: Color, align| {
        let face = font.text(size);
        let outlined = !matches!(role, Label::Health(_));
        let status = matches!(role, Label::Status(_));
        let mut label = spawn_readout(
            commands,
            camera,
            (
                role,
                node,
                Text::default(),
                TextLayout::default().with_no_wrap(),
                FitLine::new(align),
                UiFont::DENSE,
                face,
                TextColor(color),
            ),
        );
        if outlined {
            label.insert(crate::client::InkOutline);
        }
        if status {
            label.insert(quick::Layout::default());
        }
    };
    let line = 16. * UiFont::LINE;
    label(
        Label::Health(None),
        rect(
            hp.min.x,
            (hp.center().y - line * 0.5).round(),
            hp.width(),
            line,
        ),
        16.,
        mint,
        Align::Center,
    );
    let [x, y, w, h] = art.0["pet_timer"];
    label(
        Label::PetTimer(None),
        rect(x + 2., y + 2., w - 4., h - 4.),
        12.,
        mint,
        Align::Left,
    );
    let [x, y, width, height] = art.0["quick_status"];
    label(
        Label::Status(default()),
        rect(x + 2., y + 2., width - 4., height - 4.),
        16.,
        Color::srgb_u8(153, 153, 255),
        Align::Left,
    );
}

fn spawn_target(
    commands: &mut Commands,
    camera: Entity,
    server: &crate::vector::Artwork,
    art: &HudArt,
    story: &Content,
    font: &UiFont,
) {
    let mint = TARGET_TEXT;
    let [x, y, w, h] = art.0["levit_poss"];
    let marker = commands
        .spawn((
            ViewOf(camera),
            UiTargetCamera(camera),
            LiftMarker(vec2(x, y)),
            GlobalZIndex(18),
            rect(0., 0., w, h),
            Visibility::Hidden,
            ImageNode {
                image_mode: bevy::ui::widget::NodeImageMode::Stretch,
                ..ImageNode::new(server.load("hud/levit_poss"))
            },
        ))
        .id();
    // visualGUI.celObj is the default 240-twip text field, while
    // the HP counter and equipment readouts are 320 twips.
    let face = font.text(12.);
    // Keep the reticle with its own progress strip above the regular
    // gauges and info feed, including at the lower viewport boundary.
    let root = commands
        .spawn((
            ViewOf(camera),
            UiTargetCamera(camera),
            GlobalZIndex(18),
            Visibility::Hidden,
            Node {
                // Layout rounds each centered child to physical pixels.
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Start,
                ..rect(0., 0., 0., 0.)
            },
        ))
        .id();
    // Separate text layouts keep centering and pixel rounding of the
    // name + status independent of the widest interaction line.
    let caption = || {
        (
            Node {
                position_type: PositionType::Absolute,
                ..default()
            },
            Text::default(),
            TextLayout::justify(Justify::Center).with_no_wrap(),
            FontHinting::Enabled,
            UiFont::DENSE,
            face.clone(),
            TextColor(mint),
            crate::client::InkOutline,
        )
    };
    let span = || (TextSpan::default(), face.clone(), TextColor(mint));
    let name = commands.spawn((ChildOf(root), caption())).id();
    let status = commands.spawn((ChildOf(name), span())).id();
    // Action spans already start with a newline, reserving the title row.
    let details = commands.spawn((ChildOf(root), caption())).id();
    let action = commands.spawn((ChildOf(details), span())).id();
    let hints = [
        (name, TargetHint::Perception),
        (details, TargetHint::QualifierDelimiter("\n(")),
        (details, TargetHint::Difficulty),
        (details, TargetHint::QualifierDelimiter(")")),
        (details, TargetHint::PinDelimiter(" {")),
        (details, TargetHint::Pins),
        (details, TargetHint::PinDelimiter("}")),
        (details, TargetHint::RequiredDelimiter("\n(")),
        (details, TargetHint::Required),
        (details, TargetHint::RequiredDelimiter(")")),
        (details, TargetHint::Bypass),
    ]
    .map(|(parent, hint)| (commands.spawn((ChildOf(parent), span())).id(), hint));
    // Both pr_bar children share the object's registration. The
    // transparent outline stays above the scaling gradient.
    let bars = ["work", "work_frame"].map(|key| {
        let bounds = story.rect(key);
        let [x, y, w, h] = bounds;
        commands
            .spawn((
                ChildOf(root),
                WorkBar {
                    bounds,
                    fill: key == "work",
                },
                ZIndex(i32::from(key == "work_frame")),
                rect(x, y, w, h),
                ImageNode {
                    image_mode: bevy::ui::widget::NodeImageMode::Stretch,
                    ..ImageNode::new(server.load(format!("story/{key}")))
                },
                Visibility::Hidden,
            ))
            .id()
    });
    commands.entity(root).insert(Target {
        marker,
        name,
        status,
        action,
        hints,
        bars,
    });
}

pub(crate) fn gauge_bounds(art: &HudArt, key: &str) -> Rect {
    let [x, y, w, h] = art.0[if key == "xp_frame" { "xp" } else { key }];
    if matches!(key, "hp" | "mana" | "rad" | "xp" | "xp_frame") {
        // Snap both endpoints once so the fill and its overlay share the same pixels.
        let [left, _, width, _] = if matches!(key, "mana" | "rad") {
            art.0["hp"]
        } else {
            [x, y, w, h]
        };
        let extension = if key == "mana" { 1. } else { 0. };
        return Rect::new(
            left.round() - extension,
            y.round(),
            (left + width).round() + extension,
            (y + h).round(),
        );
    }
    Rect::new(x, y, x + w, y + h)
}

#[derive(Component)]
struct Target {
    marker: Entity,
    name: Entity,
    status: Entity,
    action: Entity,
    hints: [(Entity, TargetHint); 11],
    bars: [Entity; 2],
}
#[derive(Component)]
struct LiftMarker(Vec2);

type MarkerWidget<'w, 's> = Query<
    'w,
    's,
    (
        &'static LiftMarker,
        &'static mut Node,
        &'static mut Visibility,
    ),
    (Without<Target>, Without<WorkBar>),
>;
const TARGET_TEXT: Color = Color::srgb_u8(0, 255, 153);
enum TargetHint {
    QualifierDelimiter(&'static str),
    RequiredDelimiter(&'static str),
    PinDelimiter(&'static str),
    Difficulty,
    Pins,
    Required,
    Bypass,
    Perception,
}
#[derive(Component)]
struct WorkBar {
    bounds: [f32; 4],
    fill: bool,
}
type WorkBars<'w, 's> = Query<
    'w,
    's,
    (
        &'static WorkBar,
        &'static mut Node,
        &'static mut UiTransform,
        &'static mut Visibility,
    ),
    Without<Target>,
>;

#[derive(bevy::ecs::query::QueryData)]
struct Viewer {
    entity: Entity,
    id: &'static PlayerId,
    bag: &'static Inventory,
    stats: &'static Vitals,
    actor: &'static Player,
    motion: Option<&'static LocalMotion>,
    pointer: &'static crate::play::Pointer,
    senses: &'static crate::creature::Senses,
    focus: &'static Focus,
    sats: &'static crate::play::sats::Sats,
}

#[derive(bevy::ecs::system::SystemParam)]
struct HoverInfo<'w, 's> {
    preferences: Res<'w, crate::options::GameOptions>,
    lessons: Res<'w, crate::story::Lessons>,
    dialogue: Res<'w, crate::story::Content>,
    players: Query<'w, 's, Viewer>,
    room: Res<'w, Room>,
    journey: Res<'w, Journey>,
    props: Query<'w, 's, TargetBody>,
    motion: Query<'w, 's, (&'static Position, Option<&'static PreviousPose>)>,
    fixed: Res<'w, Time<Fixed>>,
    birds: Query<'w, 's, &'static crate::play::summon::wild::Wild>,
    species: Res<'w, crate::creature::CreatureData>,
    creatures: Query<'w, 's, &'static crate::creature::Brain>,
    drops: Query<'w, 's, (&'static Drop, &'static Position)>,
    charges: Query<
        'w,
        's,
        (
            &'static crate::play::toss::Toss,
            Option<&'static crate::play::Health>,
            &'static PreviousPose,
        ),
    >,
    cameras: Query<
        'w,
        's,
        (
            &'static Camera,
            &'static GlobalTransform,
            &'static PlayerView,
        ),
    >,
    menu: Res<'w, crate::pip::Menu>,
    story: Res<'w, StoryState>,
    language: Res<'w, Language>,
    keys: Res<'w, Bindings>,
    catalog: Res<'w, Catalog>,
}

impl HoverInfo<'_, '_> {
    // Teammates only supply a caption. Keep them out of interaction and S.A.T.S. selection.
    fn teammate(&self, viewer: &ViewerItem<'_, '_>) -> Option<Entity> {
        let point = viewer.pointer.0?;
        self.players.iter().find_map(|other| {
            if other.id == viewer.id || !other.stats.active() {
                return None;
            }
            let feet =
                LocalMotion::feet_at(other.actor, other.motion, self.fixed.overstep_fraction());
            let size = other.actor.size(&self.room);
            Rect::from_center_size(feet + Vec2::Y * (size.y * 0.5), size)
                .contains(point)
                .then_some(other.entity)
        })
    }

    // Only move the projected labels. Reach and throw strength use the solved pose.
    fn motion_offset(&self, entity: Entity) -> Vec2 {
        let t = self.fixed.overstep_fraction();
        if let Ok((charge, _, prev)) = self.charges.get(entity) {
            let pivot = charge.pose().0;
            return PreviousPose::position(Some(prev), pivot, t) - pivot;
        }
        let Ok((at, previous)) = self.motion.get(entity) else {
            return Vec2::ZERO;
        };
        let brain = self.creatures.get(entity).ok();
        PreviousPose::center(previous, brain, at.0, t) - at.0
    }

    fn key(&self, keys: &Bindings, action: Action) -> String {
        self.dialogue.texts.action_name(keys, action)
    }

    fn viewer(&self, view: &ViewOf) -> Option<(ViewerItem<'_, '_>, &Camera, &GlobalTransform)> {
        let (camera, transform, actors) = self.cameras.get(view.0).ok()?;
        if actors.operator != actors.owner
            || self.menu.open_for(actors.seat)
            || self
                .story
                .for_actor(actors.seat)
                .is_some_and(|s| self.lessons.active() || s.input_blocked())
        {
            return None;
        }
        let player = self.players.get(actors.owner).ok()?;
        (player.stats.active() && !player.sats.planning()).then_some((player, camera, transform))
    }
}

impl crate::room::Object {
    // Both the cursor and S.A.T.S. can select an armed mine. Its name
    // belongs to the corresponding weapon in each language pack.
    pub(crate) fn target_name_key(&self) -> String {
        if self.kind == ObjectKind::Mine {
            format!("weapon/{}", self.id)
        } else {
            format!("unit/{}", self.label)
        }
    }
}

// GUI.setCelObj keeps the work bar and caption on the original subject
// even when the pointer moves away. Loose loot has an overhead caption.
fn hover(
    info: HoverInfo,
    mut roots: Query<(&ViewOf, &Target, &mut Node, &mut Visibility)>,
    mut markers: MarkerWidget,
    mut names: Query<(&mut Text, &mut TextColor)>,
    mut spans: Query<(&mut TextSpan, &mut TextColor), Without<Text>>,
    mut bars: WorkBars,
) {
    for (view, target, mut root, mut visible) in &mut roots {
        let (marker, mut marker_node, mut marker_visibility) =
            markers.get_mut(target.marker).unwrap();
        let mut hide = || {
            visible.set_if_neq(Visibility::Hidden);
            marker_visibility.set_if_neq(Visibility::Hidden);
        };
        let Some((viewer, camera, transform)) = info.viewer(view) else {
            hide();
            continue;
        };
        let focus = viewer.focus;
        let active = focus.carried.or(focus.working.map(|w| w.entity));
        let entity = active.or(focus.selected).or_else(|| info.teammate(&viewer));
        let Some(entity) = entity else {
            hide();
            continue;
        };
        let keys = info.keys.as_ref();
        let tr = |key: &str| translate(&info.language, key, keys);
        let mut drop_top = None;
        let mut warning = false;
        let mut perception = None;
        let mut charge_trap = None;
        let (feet, title, object, verb) = if let Ok(body) = info.props.get(entity) {
            let obj = &info.room.objects[body.prop.0];
            let Some(pose) = body.pose(obj) else {
                hide();
                continue;
            };
            let species = info.species.entries.get(&obj.id).map(|entry| &entry.stats);
            let brain = info.creatures.get(entity).ok();
            let turret = body.turret;
            let provoked = brain.is_some_and(|b| b.hostility.player(*viewer.id))
                || turret.is_some_and(|t| t.hostility.player(*viewer.id));
            warning =
                info.species
                    .target_warning(obj, body.health, viewer.senses.pacifies(provoked));
            if let Some(brain) = brain {
                perception = species
                    .filter(|stats| stats.tracks_targets())
                    .map(|stats| brain.perception(stats));
            } else if let Some(turret) = turret {
                perception = Some(turret.perception());
            }
            (
                pose.feet,
                match obj.kind {
                    ObjectKind::Fixture if obj.is_turret() || obj.device.is_some() => {
                        tr(&obj.target_name_key())
                    }
                    ObjectKind::Captive if obj.opened => tr("unit/cage"),
                    ObjectKind::Captive
                    | ObjectKind::Creature
                    | ObjectKind::Npc
                    | ObjectKind::Training
                    | ObjectKind::Snare
                    | ObjectKind::Mine => tr(&obj.target_name_key()),
                    ObjectKind::Terminal if obj.all_action == "see" => tr(&obj.label),
                    ObjectKind::Trial if matches!(obj.id.as_str(), "doorprob" | "doorboss") => {
                        tr(&format!("map/{}", obj.label))
                    }
                    _ => tr(&format!("obj/{}", obj.label)),
                },
                Some(obj),
                match obj.kind {
                    ObjectKind::Door if obj.opened => "gui/close",
                    _ if obj.kind == ObjectKind::Door || obj.is_loot_container() => "gui/open",
                    ObjectKind::Captive if !obj.opened => "gui/open",
                    ObjectKind::Button if obj.restores_power() => "gui/repair",
                    ObjectKind::Button => "gui/press",
                    ObjectKind::Terminal if obj.all_action == "see" => "gui/see",
                    ObjectKind::Terminal | ObjectKind::Station | ObjectKind::Map => "gui/use",
                    ObjectKind::Passage | ObjectKind::Trial | ObjectKind::StageGate => "gui/comein",
                    ObjectKind::NextStage => "gui/exit",
                    ObjectKind::Backtrack => "gui/return",
                    ObjectKind::Checkpoint
                        if obj.checkpoint_destination(&info.journey).is_some() =>
                    {
                        if obj.main {
                            "gui/returnm"
                        } else {
                            "gui/returnb"
                        }
                    }
                    ObjectKind::Checkpoint if obj.offers_action(&info.journey) => "gui/activate",
                    ObjectKind::Snare if obj.opened => "gui/rearm",
                    ObjectKind::Fixture if obj.device.is_some() => "gui/disarm",
                    ObjectKind::Snare | ObjectKind::Mine => "gui/disarm",
                    ObjectKind::Npc => info.dialogue.npc_action(
                        obj,
                        &info.journey,
                        &viewer.stats.progress,
                        viewer.bag,
                        &info.catalog,
                    ),
                    _ => "",
                },
            )
        } else if let Ok(bird) = info.birds.get(entity) {
            (bird.feet, tr("unit/phoenix"), None, "gui/tame")
        } else if let Ok((charge, hp, _)) = info.charges.get(entity) {
            // Keep the name in flight. Only an available mechanism offers E.
            warning = charge.dangerous(hp);
            charge_trap = charge.mechanism(hp);
            (
                charge.label_anchor(),
                item_name(&info.language, info.catalog.get(charge.gear)),
                None,
                "",
            )
        } else if let Ok((drop, position)) = info.drops.get(entity) {
            // Anchor to the rotated silhouette. Potions and artifacts can have
            // a much larger illuminated canvas around the actual pickup.
            drop_top = Some(position.0 + Vec2::Y * drop.top_offset());
            let title = info
                .catalog
                .find(drop.kind, &drop.id, drop.variant)
                .map_or_else(
                    || tr(&drop.translation_key()),
                    |id| item_name(&info.language, info.catalog.get(id)),
                );
            (drop.feet, title, None, "gui/take")
        } else if let Ok(other) = info.players.get(entity) {
            let stats = other.stats;
            let feet =
                LocalMotion::feet_at(other.actor, other.motion, info.fixed.overstep_fraction());
            let level = stats.progress.level;
            let label = if stats.name.is_empty() {
                format!("P{}({level})", other.id.0 + 1)
            } else {
                format!("{}({level})", stats.name)
            };
            (feet, label, None, "")
        } else {
            hide();
            continue;
        };
        let offset = info.motion_offset(entity);
        let anchor = drop_top.unwrap_or(feet) + offset;
        let Ok(point) = camera.world_to_viewport(transform, anchor.extend(0.)) else {
            hide();
            continue;
        };
        visible.set_if_neq(Visibility::Inherited);
        let scale = camera_scale(camera);
        let pos = point / scale;
        let (mut name, mut name_color) = names.get_mut(target.name).unwrap();
        // GUI.setCelObj retains the warning color while carrying a target.
        // Timed work replaces its normal caption with a plain progress label.
        name_color.set_if_neq(TextColor(if warning && focus.working.is_none() {
            message_color(5)
        } else {
            TARGET_TEXT
        }));
        let place = |node: &mut Mut<Node>, pos: Vec2| {
            if node.left != px(pos.x) || node.top != px(pos.y) {
                node.left = px(pos.x);
                node.top = px(pos.y);
            }
        };
        // Fixed objects grow down from their feet. Loose pickups keep their
        // name above the silhouette and the action rows below the name.
        let y = if drop_top.is_some() {
            let rows = if info.preferences.telekinesis_hints {
                3.
            } else {
                2.
            };
            pos.y - rows * 12. * UiFont::LINE
        } else {
            pos.y
        };
        place(&mut root, vec2(pos.x, y));
        let interaction::Caption {
            state,
            color,
            mut description,
            mut difficulty,
            pins,
            bypass,
            mut required,
        } = interaction::describe(&info, &viewer, charge_trap, object, feet, verb);
        let mut show_marker = Visibility::Hidden;
        if active.is_none() && focus.can_lift {
            if let Ok(at) = camera.world_to_viewport(
                transform,
                (feet + offset + Vec2::Y * (5. / crate::room::TILE)).extend(0.),
            ) {
                place(&mut marker_node, at / scale + marker.0);
                show_marker = Visibility::Inherited;
            }
            if info.preferences.telekinesis_hints {
                description = format!(
                    "\n[{}] - {}{description}",
                    info.key(keys, Action::Telekinesis),
                    tr("gui/tele")
                );
            }
        }
        marker_visibility.set_if_neq(show_marker);
        let (mut text, mut tint) = spans.get_mut(target.status).unwrap();
        name.set_if_neq(Text::new(title));
        if text.0 != state {
            text.0 = state;
        }
        tint.set_if_neq(TextColor(color));
        let (mut action, _) = spans.get_mut(target.action).unwrap();
        if action.0 != description {
            action.0 = description;
        }
        // GUI.dif and GUI.setCelObj color only the words inside the parentheses.
        let qualifier = matches!(difficulty, Some(interaction::Difficulty::Qualifier(..)));
        let show_required = required.is_some();
        for (id, hint) in &target.hints {
            let (mut text, mut tint) = spans.get_mut(*id).unwrap();
            let line = match hint {
                TargetHint::QualifierDelimiter(value) => {
                    qualifier.then(|| (value.to_string(), TARGET_TEXT))
                }
                TargetHint::RequiredDelimiter(value) => {
                    show_required.then(|| (value.to_string(), TARGET_TEXT))
                }
                TargetHint::Difficulty => difficulty.take().map(|part| match part {
                    interaction::Difficulty::Qualifier(value, color)
                    | interaction::Difficulty::Chance(value, color) => (value, color),
                }),
                TargetHint::Required => required.take(),
                TargetHint::PinDelimiter(value) => {
                    (pins > 0).then(|| (value.to_string(), TARGET_TEXT))
                }
                TargetHint::Pins => (pins > 0).then(|| (pins.to_string(), message_color(2))),
                TargetHint::Bypass => bypass.map(|key| {
                    (
                        format!("\n[{}] - {}", info.key(keys, Action::Crack), tr(key)),
                        message_color(3),
                    )
                }),
                // GUI.setCelObj compares the unit's own perception to the
                // player's skill, independent of current noise or detection.
                TargetHint::Perception => (warning
                    && active.is_none()
                    && viewer.senses.indicator().is_some()
                    && perception
                        .is_some_and(|v| v > viewer.stats.bonuses.value("sneak", 0.) + 1.))
                .then(|| (" (ʘ)".into(), message_color(1))),
            };
            let Some((value, color)) = line else {
                if !text.0.is_empty() {
                    text.0.clear();
                }
                continue;
            };
            if text.0 != value {
                text.0 = value;
            }
            tint.set_if_neq(TextColor(color));
        }
        progress(&mut bars, target, focus, scale);
    }
}

fn progress(bars: &mut WorkBars, target: &Target, focus: &Focus, ui: f32) {
    let work = focus
        .working
        .filter(|work| focus.carried.is_none() && work.duration > 0.);
    for &part in &target.bars {
        let (bar, mut bounds, mut transform, mut display) = bars.get_mut(part).unwrap();
        // The AS reticle and work meter are screen-space objects. Keep
        // the outline at least one logical pixel thick in small windows.
        let [x, top, w, h] = bar.bounds.map(|n| n / ui.min(1.));
        if bounds.width != px(w) {
            *bounds = rect(x, top, w, h);
        }
        let Some(work) = work else {
            display.set_if_neq(Visibility::Hidden);
            continue;
        };
        let mut placement = UiTransform::default();
        if bar.fill {
            // Unit.step counts the first frame and displays a full bar
            // before commit. pr.scaleX expands around the center.
            let shown = work.duration - work.remaining + 1. / REFERENCE_HZ;
            placement.scale.x = (shown / work.duration).clamp(0., 1.);
        }
        transform.set_if_neq(placement);
        display.set_if_neq(Visibility::Inherited);
    }
}

fn translate(language: &Language, key: &str, keys: &Bindings) -> String {
    let Some((text, arg)) = language.0.get(key) else {
        return String::new();
    };
    let Some(action) = crate::input::rebind::action_for(arg) else {
        return text.clone();
    };
    text.replace("@1", &binding(keys, action))
}

/// Project once per rendered frame. The gauges, exit arrows and notices
/// use the same cursor and interpolated player as the world camera.
#[derive(Component, Default)]
pub(crate) struct Sightline {
    body: Option<Rect>,
    cursor: Option<Vec2>,
    screen: Vec2,
    step: f32,
}

impl Sightline {
    pub(crate) fn opacity(&self, bounds: Rect, alpha: f32) -> f32 {
        self.group_opacity([bounds], alpha)
    }

    fn group_opacity(&self, areas: impl IntoIterator<Item = Rect>, alpha: f32) -> f32 {
        let mut target = 1.;
        for bounds in areas {
            if self
                .body
                .is_some_and(|body| !bounds.intersect(body).is_empty())
            {
                return 0.2;
            }
            if self.cursor.is_some_and(|p| bounds.contains(p)) {
                target = 0.2;
            }
        }
        alpha.move_towards(target, self.step)
    }
}

pub(crate) fn project_sightline(
    mut cameras: Query<
        (
            &Camera,
            &GlobalTransform,
            &ViewOf,
            &PlayerView,
            &mut Sightline,
        ),
        With<Camera2d>,
    >,
    windows: Query<&Window>,
    players: Query<(&Player, Option<&LocalMotion>)>,
    room: Res<Room>,
    (clock, fixed): (Res<Time<Real>>, Res<Time<Fixed>>),
) {
    for (camera, transform, target, actors, mut sight) in &mut cameras {
        let window = windows.get(target.0).unwrap();
        let Ok((player, motion)) = players.get(actors.owner) else {
            continue;
        };
        let scale = scale_factor(window.size());
        let project = |p: Vec2| {
            camera
                .world_to_viewport(transform, p.extend(0.))
                .ok()
                .map(|v| v / scale)
        };
        let feet = LocalMotion::feet_at(player, motion, fixed.overstep_fraction());
        let size = player.size(&room);
        let half = Vec2::X * size.x * 0.5;
        sight.body = project(feet - half + Vec2::Y * size.y)
            .zip(project(feet + half))
            .map(|(a, b)| Rect::from_corners(a, b));
        sight.cursor = window.cursor_position().map(|v| v / scale);
        sight.screen = window.size() / scale;
        // Two reference frames between normal and obscured, including paused V mode.
        sight.step = clock.delta_secs() * REFERENCE_HZ * 0.4;
    }
}

fn clear_sightline(
    menu: Res<crate::pip::Menu>,
    views: Query<(&ViewParts, &Sightline, &PlayerView)>,
    mut gauges: Query<(&Gauge, &Visibility, &mut ImageNode)>,
    mut slots: Query<(&effects::Slot, &Visibility, &mut ImageNode), Without<Gauge>>,
    mut labels: Query<(&Label, &mut TextColor)>,
    mut timers: Query<&mut TextColor, Without<Label>>,
) {
    for (parts, sight, view) in &views {
        let previous = parts.iter().find_map(|part| {
            let (bar, _, image) = gauges.get(part).ok()?;
            (bar.key == "frame").then_some(image.color.alpha())
        });
        // Each bar's frame represents the full area even when its fill is empty.
        let areas = parts.iter().filter_map(|part| {
            if let Ok((bar, visible, _)) = gauges.get(part) {
                return (*visible != Visibility::Hidden
                    && (matches!(bar.key, "frame" | "pet_frame")
                        || bar.key == "drad" && bar.opacity > 0.))
                    .then_some(bar.bounds);
            }
            let (slot, visible, _) = slots.get(part).ok()?;
            (*visible != Visibility::Hidden).then_some(slot.bounds)
        });
        let alpha = sight.group_opacity(areas, previous.unwrap_or(1.));
        let effect_alpha = if menu.open_for(view.seat) { 0.2 } else { alpha };
        for part in parts.iter() {
            if let Ok((gauge, _, mut image)) = gauges.get_mut(part) {
                if matches!(gauge.key, "blood" | "xp" | "xp_frame") {
                    continue;
                }
                let next = alpha * gauge.opacity;
                if image.color.alpha() != next {
                    image.color.set_alpha(next);
                }
            } else if let Ok((label, mut ink)) = labels.get_mut(part) {
                if matches!(label, Label::Health(_) | Label::PetTimer(_)) && ink.0.alpha() != alpha
                {
                    ink.0.set_alpha(alpha);
                }
            } else if let Ok((slot, visible, mut image)) = slots.get_mut(part)
                && *visible != Visibility::Hidden
                && image.color.alpha() != effect_alpha
            {
                image.color.set_alpha(effect_alpha);
                timers
                    .get_mut(slot.timer)
                    .expect("status timer")
                    .0
                    .set_alpha(effect_alpha);
            }
        }
    }
}

fn gauges(
    mut bars: Query<(
        &mut Gauge,
        &mut Node,
        &mut ImageNode,
        &ComputedNode,
        &mut Visibility,
    )>,
    cameras: Query<(Ref<PlayerView>, &ViewParts)>,
    hud: PipDisplay,
    players: Query<(&PlayerId, &Vitals)>,
    journey: Res<Journey>,
    mut critical: MessageReader<CriticalHealth>,
    clock: Res<Time<Real>>,
) {
    let now = clock.elapsed_secs_f64();
    let elapsed = |start: f64| ((now - start) * f64::from(REFERENCE_HZ)) as usize;
    let restart = critical
        .read()
        .map(|event| event.0)
        .collect::<smallvec::SmallVec<[_; 2]>>();
    for (view, parts) in &cameras {
        let Ok((id, stats)) = players.get(view.owner) else {
            continue;
        };
        let pet = stats.pets.selected;
        let enabled = hud.visible(view.seat, stats);
        let blood_hit = restart.contains(id);
        for part in parts.iter() {
            let Ok((mut bar, mut node, mut image, layout, mut visible)) = bars.get_mut(part) else {
                continue;
            };
            // The camera survives a change of spectator target.
            if view.is_changed() && bar.started.is_some() {
                bar.started = None;
            }
            let show = enabled
                && match bar.key {
                    "pet_icon" => pet.is_some() && stats.pets.recovery <= 0.,
                    "pet_hp" => pet.is_some_and(|kind| stats.pets.fraction(kind) > 0.),
                    "pet_frame" => pet.is_some(),
                    _ => true,
                };
            visible.set_if_neq(if show {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            });
            let ratio = match bar.key {
                "blood" => {
                    if blood_hit {
                        bar.started = Some(now);
                    }
                    if let Some(frame) =
                        bar.started.and_then(|start| bar.frames.get(elapsed(start)))
                    {
                        if node.display == Display::None {
                            node.display = Display::Flex;
                        }
                        if image.rect != Some(*frame) {
                            image.rect = Some(*frame);
                        }
                    } else if node.display != Display::None {
                        node.display = Display::None;
                        bar.started = None;
                    }
                    continue;
                }
                "hp" => {
                    let fraction = stats.health / stats.max_health;
                    let index = if fraction > 0.
                        && fraction < Vitals::CRITICAL_FRACTION
                        && bar.frames.len() > 1
                    {
                        let start = *bar.started.get_or_insert(now);
                        1 + elapsed(start) % (bar.frames.len() - 1)
                    } else {
                        bar.started = None;
                        0
                    };
                    let frame = bar.frames.get(index).copied();
                    if image.rect != frame {
                        image.rect = frame;
                    }
                    fraction
                }
                "healhp" if stats.health > 0. => (stats.health + stats.healing) / stats.max_health,
                "healhp" => 0.,
                "rad" => stats.radiation / stats.max_health,
                "xp" => stats.progress.fraction(),
                "heal_mana" => {
                    let target = stats.magic_recovery_target(journey.in_combat(*id));
                    if target > stats.magic_health {
                        target / stats.max_magic_health
                    } else {
                        0.
                    }
                }
                "mana" => stats.magic_health / stats.max_magic_health,
                "drad" => {
                    let opacity = stats.exposure.clamp(0., 1.);
                    if bar.opacity != opacity {
                        bar.opacity = opacity;
                    }
                    continue;
                }
                "pet_hp" => pet.map_or(0., |kind| stats.pets.fraction(kind)),
                _ => continue,
            };
            let mut width = bar.width * ratio.clamp(0., 1.);
            if bar.key == "rad" && width > 0. {
                // Keep the first dose visible through the outline.
                width = width
                    .max(bar.width * 0.005 + layout.inverse_scale_factor())
                    .min(bar.width);
            }
            if node.width != px(width) {
                node.width = px(width);
                if bar.key == "rad" {
                    node.left = px(bar.bounds.max.x - width);
                }
            }
        }
    }
}

#[test]
fn second_screen_tracks_its_own_health_magic_and_critical_flash() {
    let mut world = World::new();
    world.init_resource::<crate::pip::Menu>();
    world.init_resource::<StoryState>();
    world.init_resource::<Journey>();
    world.init_resource::<Time<Real>>();
    world.init_resource::<Messages<CriticalHealth>>();
    let guest = PlayerId(1);
    let players = [PlayerId::HOST, guest].map(|owner| {
        let mut stats = Vitals::new(default());
        stats.health = if owner == guest { 10. } else { 75. };
        stats.max_health = 100.;
        stats.magic_health = 100. - stats.health;
        stats.max_magic_health = 100.;
        world.spawn((owner, stats)).id()
    });
    let [(_, first), (camera, second)] = players.map(|owner| {
        let seat = *world.get::<PlayerId>(owner).unwrap();
        let camera = world
            .spawn(PlayerView {
                seat,
                operator: owner,
                owner,
            })
            .id();
        let bars = ["hp", "mana", "blood"].map(|key| {
            world
                .spawn((
                    ViewOf(camera),
                    Gauge {
                        key,
                        width: 100.,
                        bounds: default(),
                        opacity: 1.,
                        frames: Box::new([Rect::default()]),
                        started: None,
                    },
                    Node::default(),
                    ImageNode::default(),
                ))
                .id()
        });
        (camera, bars)
    });
    world.write_message(CriticalHealth(guest));
    let mut schedule = Schedule::default();
    schedule.add_systems(gauges);
    schedule.run(&mut world);
    let read = |world: &World, [hp, mana, flash]: [Entity; 3]| {
        let node = |e| world.get::<Node>(e).unwrap();
        (node(hp).width, node(mana).width, node(flash).display)
    };
    assert_eq!(read(&world, first), (px(75.), px(25.), Display::None));
    schedule.run(&mut world);
    assert_eq!(read(&world, second), (px(10.), px(90.), Display::Flex));
    world.get_mut::<PlayerView>(camera).unwrap().owner = players[0];
    schedule.run(&mut world);
    assert_eq!(read(&world, second), read(&world, first));
}

#[derive(Default, PartialEq)]
struct StatusReading {
    magic: Option<u8>,
    cooling: bool,
    carried_kg: Option<f32>,
    heavy: bool,
    breath: Option<u8>,
    stamina: Option<u8>,
    armor: Option<u8>,
}

impl StatusReading {
    // GUI.setMana distinguishes exhaustion before it rounds percentages.
    fn percent(percent: f32) -> u8 {
        if percent < 1. {
            0
        } else {
            percent.round() as u8
        }
    }

    fn magic(mana: f32, cooling: bool) -> Option<u8> {
        let percent = mana * 100. / Vitals::MAX_MANA;
        (percent < 99.5 || cooling).then(|| Self::percent(percent))
    }

    fn read(stats: &Vitals, bag: &Inventory, player: &Player, focus: &Focus) -> Self {
        let cooling = stats.spells.cooling_down(bag.spell());
        let warning = |value: f32| (value < 500.).then(|| Self::percent(value / 10.));
        Self {
            magic: Self::magic(stats.mana, cooling),
            cooling,
            carried_kg: (focus.carried.is_some() && focus.carried_mass > 0.1)
                .then(|| (focus.carried_mass * 50.).round()),
            // Rising can trip this warning without a carried object.
            heavy: stats.lift_drain(focus.grip_mass, player.hovering()) > 5.,
            breath: warning(stats.breath),
            stamina: warning(player.stamina),
            armor: stats.armor_charge_percent(),
        }
    }

    fn display(&self, tr: impl Fn(&str) -> String) -> String {
        let mut line = Vec::new();
        match self.magic {
            Some(0) => line.push(tr("gui/magiaover")),
            Some(percent) => line.push(format!("{} {percent}%", tr("gui/magia"))),
            None => {}
        }
        if let Some(kg) = self.carried_kg {
            line.push(format!("{kg}kg"));
        }
        if self.heavy {
            line.push(format!("({})", tr("gui/heavy")));
        }
        let mut lines = Vec::new();
        if !line.is_empty() {
            lines.push(line.join(" "));
        }
        match self.breath {
            Some(0) => lines.push(tr("gui/h2over")),
            Some(percent) => lines.push(format!("{} {percent}%", tr("gui/h2o"))),
            None => {}
        }
        if let Some(percent) = self.stamina {
            lines.push(format!("{} {percent}%", tr("gui/stam")));
        }
        if let Some(percent) = self.armor {
            lines.push(format!("{} {percent}%", tr("gui/armormana")));
        }
        lines.join("\n")
    }
}

#[test]
fn mana_readout_matches_gui_rounding_and_exhaustion() {
    let status = |mana, cooling| {
        StatusReading {
            magic: StatusReading::magic(mana, cooling),
            cooling,
            ..default()
        }
        .display(str::to_owned)
    };
    assert_eq!(status(9., false), "gui/magiaover");
    assert_eq!(status(10., false), "gui/magia 1%");
    assert_eq!(status(994., false), "gui/magia 99%");
    assert_eq!(status(995., false), "");
    assert_eq!(status(1000., true), "gui/magia 100%");
    let full = StatusReading {
        carried_kg: Some(23.),
        heavy: true,
        breath: Some(0),
        stamina: Some(0),
        armor: Some(40),
        ..default()
    };
    assert_eq!(
        full.display(str::to_owned),
        "23kg (gui/heavy)\ngui/h2over\ngui/stam 0%\ngui/armormana 40%"
    );
}

fn update(
    mut labels: Query<(
        &mut Label,
        &mut Text,
        &mut TextColor,
        &mut Visibility,
        &ViewOf,
    )>,
    hud: PipDisplay,
    cameras: Query<&PlayerView>,
    players: Query<(&Vitals, &Inventory, &Player, &Focus)>,
    language: Res<Language>,
    keys: Res<Bindings>,
) {
    for (mut label, mut text, mut color, mut visible, view) in &mut labels {
        let actors = cameras.get(view.0).unwrap();
        let Ok((stats, bag, player, focus)) = players.get(actors.owner) else {
            continue;
        };
        let next = match *label {
            Label::Health(_) => Label::Health(
                (stats.health > 0.).then(|| [stats.health.ceil(), stats.max_health.ceil()]),
            ),
            Label::PetTimer(_) => Label::PetTimer(
                (stats.pets.selected.is_some() && stats.pets.recovery > 0.)
                    .then(|| (stats.pets.recovery / REFERENCE_HZ).floor() as u32),
            ),
            Label::Status(_) => Label::Status(StatusReading::read(stats, bag, player, focus)),
        };
        let show = hud.visible(actors.seat, stats) && !matches!(next, Label::PetTimer(None));
        visible.set_if_neq(if show {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
        if !label.set_if_neq(next)
            && !label.is_added()
            && !language.is_changed()
            && !keys.is_changed()
        {
            continue;
        }
        let value = match &*label {
            Label::Health(Some([hp, max])) => format!("{hp}/{max}"),
            Label::PetTimer(Some(seconds)) => seconds.to_string(),
            Label::Health(None) | Label::PetTimer(None) => String::new(),
            Label::Status(reading) => {
                let alpha = if reading.cooling { 0.6 } else { 1. };
                if color.0.alpha() != alpha {
                    color.0.set_alpha(alpha);
                }
                reading.display(|key| translate(&language, key, &keys))
            }
        };
        text.set_if_neq(Text::new(value));
    }
}

// GUI.style color indices are shared by infoText and the pickup emitter.
pub(super) fn message_color(index: u8) -> Color {
    let [r, g, b] = match index {
        0 => [0x99, 0x99, 0x99],
        1 => [0x00, 0xff, 0xff],
        2 => [0xff, 0xff, 0x00],
        3 => [0xff, 0x99, 0x00],
        4 => [0xfc, 0x7f, 0xed],
        5 => [0xff, 0x33, 0x33],
        6 => [0xbb, 0x99, 0xff],
        7 => [0xc4, 0x92, 0x6c],
        8 => [0x98, 0xbd, 0x34],
        9 => [0x77, 0x77, 0xff],
        _ => [0x00, 0xff, 0x99],
    };
    Color::srgb_u8(r, g, b)
}
