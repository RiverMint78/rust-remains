//! Presentation of a compiled room. No game logic in render frames.
use crate::{
    SimulationPlugin,
    catalog::Catalog,
    content::{Pack, RoomImages, STREAMED},
    inventory::Inventory,
    motor::Player,
    play::{Drop, Focus, Journey, PlayPlugin, PlayerId, Prop},
    room::{Clip, Kind, Language, Object, REFERENCE_HZ, Room, TILE},
    sound::SoundPlugin,
    story::StoryState,
    vector::{
        Artwork,
        actor::{Frames, Motion, PoseSample},
    },
};
use avian2d::prelude::{Position, Rotation};
use bevy::{
    core_pipeline::Core2d,
    prelude::*,
    render::{ExtractSchedule, Render, RenderApp, renderer::RenderGraph},
    window::{MonitorSelection, PrimaryWindow, WindowMode},
};
use std::{error::Error, path::Path};

mod camera;
pub(crate) mod console;
mod diagnostics;
mod glow;
mod hazards;
mod lift;
mod paint;
pub(crate) mod particles;
mod prop_motion;
mod refraction;
mod revisit;
#[cfg(feature = "coop")]
pub(crate) mod scene;
mod scene_filter;
mod screen;
#[cfg(feature = "coop")]
mod seat;
mod signposts;
mod target;
pub(crate) mod title;
mod typography;
pub use crate::profile::Settings;
pub use title::{check_startup, enable_title};
#[cfg_attr(target_arch = "wasm32", path = "client/web.rs")]
mod host;
mod water;
pub use crate::hud::{Observation, ThrowArrow, ThrowTrail};
pub use camera::GuestView;
pub(crate) use camera::{MainCamera, PlayerView, Projected, WorldViews};
pub(crate) use prop_motion::PreviousPose;
#[cfg(feature = "coop")]
pub use scene::{Start, campaign_at, coop_at, split_party};
pub(crate) use screen::{FlashFill, FlashSprites, Screen, ScreenBlend, set_blend};
#[cfg(feature = "coop")]
pub use seat::enter_factory;
pub(crate) use target::TargetPart;
pub(crate) use typography::{InkOutline, UiFont};

// UnitPlayer.chSloy moves the body into cover. Weapon and WClub keep
// their own display layer, including the glow immediately under the weapon.
pub(crate) const WEAPON_Z: f32 = 4.5;
pub(crate) const SWING_TRAIL_Z: f32 = 4.6;
// Even the top of a pile stays behind the back row of actors (2.5).
const LOOT_Z: f32 = 2.2;
const LAUNCHED_PROP_Z: f32 = 2.3;
const CARRIED_PROP_Z: f32 = 2.4;
pub(crate) const TERRAIN_Z: f32 = 7.;
// Grafon.visObjs[3] follows visFront and precedes visVoda.
const FRONT_OBJECT_Z: f32 = 7.25;
// World-space guides sit above all props and water, under the sight mask.
const WATER_Z: f32 = 8.;
const PASSAGE_Z: f32 = 8.125;
pub(crate) const SIGHT_Z: f32 = 8.25;
pub(crate) const CLOAK_OPACITY: f32 = 0.18;

// Bevy sorts transparent sprites by their exact world Z. Use consecutive
// positive float values inside one layer, independent of the render batch.
pub(crate) fn ordered_layer(base: f32, index: usize) -> f32 {
    debug_assert!(base > 0.);
    let z = f32::from_bits(base.to_bits() + 1 + index as u32);
    debug_assert!(z < base + 0.1);
    z
}

// Each actor is drawn as a unit. Reserve a slot on either side of each
// part for filters. A turret can have up to five visible parts.
const PART_STRIDE: usize = 3;
const ACTOR_STRIDE: usize = 16;

pub(crate) fn actor_layer(base: f32, rank: usize, part: usize) -> f32 {
    debug_assert!(part < 5);
    ordered_layer(base, rank * ACTOR_STRIDE + part * PART_STRIDE + 1)
}

pub(crate) fn player_layer(base: f32, id: PlayerId) -> f32 {
    f32::from_bits(base.to_bits() + id.0 * ACTOR_STRIDE as u32)
}

// The teammate's two strips close the same draw group as the weapon trail.
pub(crate) fn player_bar_layer(id: PlayerId, health: bool) -> f32 {
    ordered_layer(player_layer(SWING_TRAIL_Z, id), usize::from(health))
}

// Child transforms use integer part indices. Map a single local Z unit to
// the same spacing as independently positioned parts on the current plane.
pub(crate) fn part_step(z: f32) -> f32 {
    (z.next_up() - z) * PART_STRIDE as f32
}

fn raised_prop_plane(carried: bool, falling: Option<&crate::play::Falling>) -> Option<f32> {
    if carried {
        Some(CARRIED_PROP_Z)
    } else {
        falling
            .is_some_and(|body| body.launched)
            .then_some(LAUNCHED_PROP_Z)
    }
}

fn prop_layer(layer: u8, rank: usize, occupied: bool) -> f32 {
    match layer {
        0 => actor_layer(1., rank, 1),
        // UnitPlayer.lurk also brings the occupied box to the front of its
        // own layer. Neighboring boxes keep their relative release order.
        1 if occupied => 2.15,
        1 => actor_layer(2., rank, 0),
        2 => actor_layer(3., rank, 0),
        _ => actor_layer(FRONT_OBJECT_Z, rank, 0),
    }
}

pub(crate) fn unit_layer(
    rank: usize,
    carried: bool,
    falling: Option<&crate::play::Falling>,
    part: usize,
) -> f32 {
    // A severed turret has a prop body. Keep its barrel and chassis together
    // in the pile, while living targets still lift into the foreground.
    let plane = if falling.is_some() {
        raised_prop_plane(carried, falling).unwrap_or(2.)
    } else if carried {
        6.
    } else {
        3.
    };
    actor_layer(plane, rank, part)
}

/// NPCs keep their equipped weapon immediately above their own body.
/// The offscreen renderer checks both layers against the live sprites.
pub fn npc_layer(behind_units: bool, rank: usize, held: bool) -> f32 {
    actor_layer(
        if behind_units { 2.5 } else { 3.5 },
        rank,
        usize::from(held),
    )
}

#[test]
fn actor_parts_and_filters_do_not_interleave() {
    for base in [
        1.,
        2.,
        LOOT_Z,
        LAUNCHED_PROP_Z,
        CARRIED_PROP_Z,
        2.5,
        3.,
        3.5,
        6.,
        FRONT_OBJECT_Z,
    ] {
        let layers = |rank| {
            (0..5).flat_map(move |part| {
                let z = actor_layer(base, rank, part);
                [z.next_down(), z, z.next_up()]
            })
        };
        assert!(layers(8).chain(layers(9)).is_sorted_by(|a, b| a < b));
        let body = actor_layer(base, 8, 0);
        assert_eq!(body + 4. * part_step(body), actor_layer(base, 8, 4));
    }
}

#[test]
fn raised_props_clear_the_pile_but_never_cover_actors() {
    let mut body = crate::play::Falling::default();
    let original = unit_layer(8, false, Some(&body), 0);
    assert_eq!(original, prop_layer(1, 8, false));
    body.launched = true;
    let layers = [
        prop_layer(1, 0, true),
        actor_layer(LOOT_Z, 512, 0).next_up(),
        unit_layer(8, false, Some(&body), 0),
        unit_layer(8, false, Some(&body), 4),
        unit_layer(8, true, Some(&body), 0),
        unit_layer(8, true, Some(&body), 4).next_up(),
        npc_layer(true, 0, false),
        unit_layer(0, false, None, 0),
        AvatarLayers::from_cover(None).inhibitor(),
        WEAPON_Z,
    ];
    assert!(layers.is_sorted_by(|a, b| a < b));
    assert!(TERRAIN_Z < prop_layer(3, 0, false));
    assert!(prop_layer(3, 100, false) < WATER_Z);
    body.launched = false;
    assert_eq!(unit_layer(8, false, Some(&body), 0), original);
}

/// Body and attached effects move together into and out of cover.
#[derive(Clone, Copy)]
pub(crate) struct AvatarLayers(f32);

impl AvatarLayers {
    // Above recessed scenery, below the entire furniture layer. A pile of
    // crates can cover the pose even when only one owns the hide gesture.
    pub(crate) fn new(player: &Player, story: &StoryState, id: PlayerId) -> Self {
        let base = Self::from_cover(Self::cover(player, story, id));
        Self(player_layer(base.0, id))
    }

    fn cover(player: &Player, story: &StoryState, id: PlayerId) -> Option<crate::room::CoverKind> {
        player
            .behind_cover()
            .filter(|_| story.for_actor(id).and_then(StoryState::pose).is_none())
    }

    fn from_cover(cover: Option<crate::room::CoverKind>) -> Self {
        use crate::room::CoverKind;
        Self(match cover {
            Some(CoverKind::Recess) => 1.625,
            Some(CoverKind::Edge | CoverKind::Center) => 1.875,
            None => 4.,
        })
    }

    pub(crate) fn inhibitor(self) -> f32 {
        self.0.next_down().next_down()
    }

    fn horn(self) -> f32 {
        ordered_layer(self.0, 1)
    }

    pub(crate) fn shield(self, dark: bool) -> f32 {
        ordered_layer(self.0, if dark { 2 } else { 3 })
    }

    pub(crate) fn fetter(self) -> f32 {
        ordered_layer(self.0, 4)
    }

    pub(crate) fn crystal(self) -> f32 {
        ordered_layer(self.0, 5)
    }
}

#[test]
fn cover_moves_the_body_and_horn_behind_furniture_but_not_the_weapon() {
    use crate::room::CoverKind;
    for cover in [
        None,
        Some(CoverKind::Recess),
        Some(CoverKind::Edge),
        Some(CoverKind::Center),
    ] {
        let player = AvatarLayers::from_cover(cover);
        let layers = [
            player.inhibitor(),
            player.0.next_down(),
            player.0,
            player.0.next_up(),
            player.horn(),
            player.shield(true),
            player.shield(false),
            player.fetter(),
            player.crystal(),
            WEAPON_Z.next_down(),
            WEAPON_Z,
            SWING_TRAIL_Z,
        ];
        assert!(layers.is_sorted_by(|a, b| a < b));
        if cover.is_some() {
            assert!(prop_layer(0, 512, true) < player.inhibitor());
            assert!(player.crystal() < prop_layer(1, 0, false).next_down());
            assert!(prop_layer(1, 512, true) < WEAPON_Z.next_down());
            assert!(npc_layer(true, 0, false) < WEAPON_Z.next_down());
        } else {
            assert!(prop_layer(1, 512, false) < player.inhibitor());
        }
    }
    assert!(prop_layer(1, 512, false) < prop_layer(1, 0, true));
}

#[derive(Component)]
enum Avatar {
    Body,
    Horn,
}

/// Locally predicted feet for presentation only. Gameplay keeps its own pose.
#[derive(Component, Clone, Copy, Default)]
pub(crate) struct LocalMotion {
    pub previous: Vec2,
    pub feet: Vec2,
}

impl LocalMotion {
    pub(crate) fn feet_at(player: &Player, predicted: Option<&Self>, t: f32) -> Vec2 {
        match predicted {
            Some(local) => local.previous.lerp(local.feet, t),
            None => player.previous.lerp(player.feet, t),
        }
    }
}

/// A one-shot drawn in this room. It must not resume when a hidden room
/// becomes visible again, even if its simulation never stopped.
#[derive(Component, Default)]
#[require(crate::play::Terrain)]
pub(crate) struct ViewEffect;

// World-space sprites and camera layers share the lifetime of their
// owner without inheriting its transform.
#[derive(Component)]
#[relationship(relationship_target = ViewParts)]
pub(crate) struct ViewOf(pub Entity);

#[derive(Component)]
#[relationship_target(relationship = ViewOf, linked_spawn)]
pub(crate) struct ViewParts(Vec<Entity>);

#[derive(Component)]
pub(crate) struct AvatarView {
    body: Entity,
    horn: Entity,
    weapon: Entity,
    light: f32,
}

#[derive(Component)]
struct View {
    source: Entity,
    shadow: bool,
}

/// The atlas origin is top-left. The world origin is the authored pivot
/// with positive Y pointing up. A flip moves the offset, never the crop.
pub(crate) struct FramePlacement {
    rect: Rect,
    pub size: Vec2,
    pub offset: Vec2,
}

impl crate::room::Frame {
    pub(crate) fn placement(self, facing: f32) -> FramePlacement {
        let mut frame = self.scaled(Vec2::splat(self.scale / TILE));
        frame.offset.x *= facing;
        frame
    }

    pub(crate) fn scaled(self, scale: Vec2) -> FramePlacement {
        let [x, y, w, h] = self.rect.map(|v| v as f32);
        FramePlacement::new(Rect::new(x, y, x + w, y + h), self.anchor.into(), scale)
    }
}

impl FramePlacement {
    pub(crate) fn new(rect: Rect, anchor: Vec2, scale: Vec2) -> Self {
        let size = rect.size();
        Self {
            rect,
            size: size * scale,
            offset: (size * 0.5 - anchor) * scale * vec2(1., -1.),
        }
    }

    pub(crate) fn body(pose: &crate::vector::actor::Frame, facing: f32, density: u32) -> Self {
        Self {
            rect: Rect::from_corners(Vec2::ZERO, (pose.size * (TILE * density as f32)).round()),
            size: pose.size,
            offset: pose.offset * vec2(facing, 1.),
        }
    }

    pub(crate) fn apply(&self, sprite: &mut Sprite) {
        sprite.rect = Some(self.rect);
        sprite.custom_size = Some(self.size);
    }

    pub(crate) fn update(&self, sprite: &mut Mut<Sprite>) {
        if sprite.rect != Some(self.rect) || sprite.custom_size != Some(self.size) {
            self.apply(sprite);
        }
    }
}

#[test]
fn frame_projection_keeps_the_anchor_and_skips_unchanged_sprites() {
    let frame = crate::room::Frame {
        page: 0,
        rect: [4, 8, 24, 36],
        anchor: [10., 12.],
        scale: TILE * 0.5,
    };
    let left = frame.placement(-1.);
    assert_eq!(left.rect, Rect::new(4., 8., 28., 44.));
    assert_eq!(left.size, vec2(12., 18.));
    assert_eq!(left.offset, vec2(-1., -3.));
    let mut world = World::new();
    let id = world.spawn(Sprite::default()).id();
    left.update(&mut world.get_mut::<Sprite>(id).unwrap());
    world.clear_trackers();
    let mut sprite = world.get_mut::<Sprite>(id).unwrap();
    frame.placement(1.).update(&mut sprite);
    assert!(!sprite.is_changed());
    frame.scaled(vec2(0.5, 1.)).update(&mut sprite);
    assert!(sprite.is_changed());
    assert_eq!(sprite.custom_size, Some(vec2(12., 36.)));
}

enum PropArt {
    Separate,
    Hazard,
    Sheets,
}

fn prop_art(obj: &Object) -> PropArt {
    if obj.is_turret()
        || matches!(
            obj.kind,
            Kind::Creature | Kind::Checkpoint | Kind::Npc | Kind::Captive
        )
    {
        PropArt::Separate
    } else if matches!(obj.kind, Kind::Spikes | Kind::Snare | Kind::Bonus)
        || obj.device.is_some() && obj.terrain.is_none()
    {
        PropArt::Hazard
    } else {
        PropArt::Sheets
    }
}

fn prop_layers(obj: &Object) -> impl Iterator<Item = bool> {
    (obj.shadow_offset != 0.)
        .then_some(true)
        .into_iter()
        .chain([false])
}

fn prop_path(obj: &Object, shadow: bool, state: &str) -> String {
    let suffix = if shadow { "-shadow" } else { "" };
    format!("room/{}-{state}{suffix}", obj.id)
}

#[derive(Component)]
struct PropImages {
    shutter: Option<Entity>,
    closed: Handle<Image>,
    open: Option<Handle<Image>>,
    broken: Option<Handle<Image>>,
    active: Option<Handle<Image>>,
    entering: Option<Handle<Image>>,
}

impl PropImages {
    fn pose(&self, obj: &Object) -> &Handle<Image> {
        obj.prop_frame(
            &self.closed,
            self.open.as_ref(),
            self.active.as_ref(),
            self.broken.as_ref(),
        )
    }

    fn entrance_frame(
        &self,
        start: Option<&crate::play::Entering>,
        now: std::time::Duration,
        assets: &Assets<Image>,
    ) -> Option<(&Handle<Image>, Rect)> {
        let start = start?.0;
        let strip = self.entering.as_ref()?;
        let sheet = assets.get(strip)?;
        let size = assets.get(&self.closed)?.size_f32();
        let frame = (now.saturating_sub(start).as_secs_f32() * REFERENCE_HZ).floor();
        let offset = Vec2::X * frame * size.x;
        (offset.x < sheet.width() as f32)
            .then(|| (strip, Rect::from_corners(offset, offset + size)))
    }
}

pub fn application_at(
    root: &Path,
    lang: &str,
    visible: bool,
    start: Option<[i32; 2]>,
) -> Result<App, Box<dyn Error>> {
    let mut app = build(root, lang, visible, start, None)?;
    app.add_plugins((
        SoundPlugin,
        crate::pip::PipPlugin {
            watch_focus: visible,
        },
        camera::CameraPlugin,
    ));
    prop_motion::install(&mut app);
    console::install(&mut app);
    install_view(&mut app);
    app.add_systems(Update, crate::hud::scale);
    // A committed destination takes priority over exit predictions.
    // A paused frame goes straight to backdrop.
    app.add_systems(
        FixedFirst,
        revisit::prepare_land
            .after(crate::breakable::enter)
            .run_if(on_message::<crate::play::save::Loaded>),
    );
    Ok(app)
}

fn build(
    root: &Path,
    lang: &str,
    visible: bool,
    start: Option<[i32; 2]>,
    mut simulation: Option<&mut App>,
) -> Result<App, Box<dyn Error>> {
    let mut app = App::new();
    app.add_plugins(host::HostPlugin);
    let game = Pack::game(root)?;
    let language = Pack::language(root, lang)?;
    let region = crate::play::save::install(simulation.as_deref_mut().unwrap_or(&mut app), &game)?;
    let creatures: crate::creature::CreatureData = game.decode("creatures")?;
    let pulses: crate::pulse::PulseData = game.decode("pulse")?;
    let room_loader = crate::content::mount(&mut app, root)?;
    let text: Language = language.decode("ui")?;
    let items = Catalog::decode(&game.read("inventory")?)?;
    let pip: crate::pip_data::PipData = game.decode("pip")?;
    for (_, item) in items.entries() {
        if let Some((_, symbol)) = pip.ranged_emitter(item)
            && pulses.emit(symbol).is_none()
        {
            return Err(format!("missing emission point for {} ({symbol})", item.name).into());
        }
    }
    for obj in region.rooms.values().flat_map(|r| &r.objects) {
        for loot in &obj.contents {
            let id = &loot.id;
            items
                .find(loot.kind, id, loot.variant)
                .ok_or_else(|| format!("unknown loot {id}"))?;
        }
    }
    let (journey, room) = Journey::enter(region, start.map(|[x, y]| [x, y, 0]))?;
    let music: String = game.decode("music")?;
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<bevy::audio::AudioPlugin>()
            .set(crate::frame_tasks())
            .set(bevy::log::LogPlugin {
                custom_layer: diagnostics::capture,
                ..default()
            })
            .set(AssetPlugin {
                meta_check: bevy::asset::AssetMetaCheck::Never,
                ..default()
            })
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: "Remains".into(),
                    visible,
                    resolution: (1280, 720).into(),
                    canvas: Some("#game".into()),
                    fit_canvas_to_parent: true,
                    ..default()
                }),
                ..default()
            }),
    )
    .register_asset_loader(crate::content::BitmapLoader)
    .init_asset::<RoomImages>()
    .register_asset_loader(room_loader)
    .insert_resource(game.decode::<crate::room::HudArt>("hud")?)
    .insert_resource(game.decode::<crate::room::HazardArt>("hazards")?)
    .insert_resource(text)
    .insert_resource(ClearColor(Color::BLACK))
    .add_plugins((
        screen::ScreenPlugin,
        refraction::RefractionPlugin,
        scene_filter::FilterPlugin,
    ))
    // Glyphs, vector canvases and the AP bar write textures at their final size.
    .configure_sets(
        PostUpdate,
        bevy::ui::UiSystems::PostLayout.before(bevy::asset::AssetEventSystems),
    )
    .add_systems(
        PostUpdate,
        frame_rate.run_if(resource_changed::<crate::options::GameOptions>),
    )
    .add_systems(
        PreUpdate,
        |options: Res<crate::options::GameOptions>, mut lang: ResMut<Language>| {
            if options.is_changed() || lang.is_changed() {
                lang.set_filter(options.filter_language);
            }
        },
    );
    app.sub_app_mut(RenderApp)
        .edit_schedule(First, crate::serial_executor)
        .edit_schedule(ExtractSchedule, |schedule| {
            crate::serial_executor(schedule);
            // Bevy applies extraction commands at the start of Render.
            schedule.set_apply_final_deferred(false);
        })
        .edit_schedule(Render, crate::serial_executor)
        .edit_schedule(RenderGraph, crate::serial_executor)
        .edit_schedule(Core2d, crate::serial_executor);
    UiFont::install(&mut app)?;
    let graphics = app
        .world()
        .resource::<crate::content::Media>()
        .graphics
        .clone();
    crate::vector::install(&mut app, &graphics)?;
    app.insert_resource(crate::sound::Music(music));
    glow::materials(&mut app);
    target::material(&mut app);
    crate::play::vision::material(&mut app);
    app.init_resource::<BodyMaterials>();
    // Initialize the render app's task pools before a detached simulation.
    #[cfg(feature = "coop")]
    if let Some(sim) = simulation.as_deref_mut() {
        sim.add_plugins((MinimalPlugins, bevy::input::InputPlugin, TransformPlugin));
    }
    let sim = simulation.unwrap_or(&mut app);
    sim.insert_resource(game.decode::<crate::room::picking::Silhouettes>("picking")?)
        .insert_resource(pip)
        .insert_resource(room)
        .insert_resource(journey)
        .insert_resource(creatures)
        .insert_resource(pulses)
        .insert_resource(items)
        .add_plugins((
            SimulationPlugin,
            PlayPlugin,
            crate::creature::CreaturePlugin,
        ));
    crate::story::load(sim, &game, &language)?;
    Ok(app)
}

fn install_view(app: &mut App) {
    crate::breakable::install_view(app);
    crate::play::install_view(app);
    crate::creature::install_view(app);
    refraction::install(app);
    scene_filter::install(app);
    app.init_resource::<RoomArt>()
        .add_plugins((
            crate::story::StoryView,
            crate::checkpoint::CheckpointPlugin,
            crate::hud::HudPlugin,
            crate::cursor::CursorPlugin,
            crate::held::HeldPlugin,
            crate::equipped::EquippedPlugin,
            crate::pulse::PulsePlugin,
            crate::play::sats::SatsView,
            crate::play::vision::ExplorationView,
            glow::GlowPlugin,
        ))
        .add_plugins((
            target::TargetPlugin,
            lift::LiftPlugin,
            paint::PaintPlugin,
            signposts::Signposts,
        ))
        .add_observer(spawn_avatar)
        .add_systems(Startup, hazards::preload)
        .add_systems(
            Last,
            (
                (|art: Res<Artwork>| art.release_unused()).run_if(after_land_change()),
                revisit::remember_attachments.run_if(
                    resource_added::<title::Title>
                        .or_eager(resource_exists_and_changed::<crate::play::RoomVisit>),
                ),
            ),
        )
        .add_systems(FixedLast, horn_light)
        .add_systems(
            RunFixedMainLoop,
            // The initial simulation room is a placeholder until the title
            // commits a new game or save. Don't upload its planes behind the menu.
            (backdrop, revisit::predict)
                .chain_ignore_deferred()
                .in_set(RunFixedMainLoopSystems::AfterFixedMainLoop)
                .run_if(not(resource_exists::<title::Title>)),
        )
        .add_systems(
            Update,
            (
                (show_props, move_props, hazards::animate).chain(),
                hazards::heal_bonuses.run_if(any_with_component::<crate::play::HealBonus>),
                (
                    show_loot,
                    animate_loot_shine.run_if(any_with_component::<LootShine>),
                )
                    .chain(),
                signs,
            ),
        );
}

// Despawning an outgoing sprite drops the material handle in Update. Its
// image stays alive until Bevy retires the material in the next PreUpdate.
fn after_land_change() -> impl SystemCondition<()> {
    condition_changed_to(false, on_message::<crate::play::save::Loaded>)
}

#[test]
fn land_change_trims_once_after_outgoing_sprite_materials_retire() {
    use crate::play::save::Loaded;
    use bevy::sprite_render::SpriteMeshMaterial;

    #[derive(Resource, Default)]
    struct MaterialsAtTrim(Vec<usize>);

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<SpriteMeshMaterial>()
        .add_message::<Loaded>()
        .init_resource::<MaterialsAtTrim>()
        .add_systems(
            Last,
            (|assets: Res<Assets<SpriteMeshMaterial>>, mut log: ResMut<MaterialsAtTrim>| {
                log.0.push(assets.len());
            })
            .run_if(after_land_change()),
        );
    app.update();
    let world = app.world_mut();
    let material = world
        .resource_mut::<Assets<SpriteMeshMaterial>>()
        .add(SpriteMeshMaterial::default());
    world.write_message(Loaded::Campaign);
    drop(material);
    world.run_schedule(Last);
    app.update();
    app.update();
    assert_eq!(app.world().resource::<MaterialsAtTrim>().0, [0]);
}

/// Both room layers and damage patches depend on the same undamaged terrain.
#[derive(Default)]
pub(crate) struct ArtKey {
    template: String,
    mirrored: bool,
    apertures: Box<[[i32; 2]]>,
}

impl ArtKey {
    pub(crate) fn new(room: &Room) -> Self {
        Self {
            template: room.artwork().to_owned(),
            mirrored: room.mirrored,
            apertures: room.apertures.as_slice().into(),
        }
    }

    pub(crate) fn matches(&self, room: &Room) -> bool {
        self.mirrored == room.mirrored
            && self.template == room.artwork()
            && self.apertures.as_ref() == room.apertures.as_slice()
    }

    fn load(&self, server: &AssetServer, alternate_mural: bool) -> Handle<RoomImages> {
        let template = if alternate_mural && self.template == Room::STOREROOM {
            &format!("{}@mural", self.template)
        } else {
            &self.template
        };
        RoomImages::load(server, template, self.mirrored, &self.apertures)
    }
}

#[derive(Component)]
struct WaitingPanel;

pub(crate) fn show_together(panel: &mut ChildSpawnerCommands) {
    if STREAMED {
        let root = panel.target_entity();
        panel.commands().entity(root).insert(WaitingPanel);
    }
}

/// Active between the last simulation step and all presentation systems.
/// Keeping the roots alive also keeps the generated sub-assets available.
#[derive(Resource, Default)]
pub(crate) struct RoomArt {
    name: String,
    alternate_mural: bool,
    artwork: ArtKey,
    pub(crate) active: Handle<RoomImages>,
    recent: revisit::Recent,
    pending: bool,
    entering: bool,
    water: water::Strips,
}

// Separate material handles keep cached animation poses reusable across
// status changes. Both reference the same textures and fragment pipeline.
#[derive(Resource, Clone)]
struct BodyMaterials {
    normal: Handle<glow::Dash>,
    frozen: Handle<glow::Dash>,
}

impl FromWorld for BodyMaterials {
    fn from_world(world: &mut World) -> Self {
        let mut materials = world.resource_mut::<Assets<glow::Dash>>();
        Self {
            normal: materials.add(glow::Dash { frost: 0 }),
            frozen: materials.add(glow::Dash { frost: 1 }),
        }
    }
}

fn spawn_avatar(event: On<Add<Player>>, commands: Commands, materials: Res<BodyMaterials>) {
    attach_avatar(event.entity, commands, materials.normal.clone());
}

fn attach_avatar(owner: Entity, mut commands: Commands, material: Handle<glow::Dash>) {
    let body = commands
        .spawn((
            ViewOf(owner),
            Sprite::default(),
            Avatar::Body,
            SpriteMaterial(material),
        ))
        .id();
    let horn = commands
        .spawn((ViewOf(owner), Sprite::default(), Avatar::Horn))
        .id();
    let weapon = crate::held::spawn(&mut commands, owner);
    commands.entity(owner).insert(AvatarView {
        body,
        horn,
        weapon,
        light: 0.,
    });
}

#[cfg(feature = "coop")]
#[test]
fn replacing_one_player_retires_only_their_sprites_and_weapon() {
    use bevy::ecs::system::RunSystemOnce;
    let mut world = World::new();
    world.init_resource::<Assets<glow::Dash>>();
    world.init_resource::<BodyMaterials>();
    world.init_resource::<Time<Fixed>>();
    world.init_resource::<StoryState>();
    world.resource_mut::<StoryState>().defeat = 80.;
    world.add_observer(spawn_avatar);
    let [host, guest] = [PlayerId::HOST, PlayerId(1)].map(|id| {
        let mut stats = crate::play::Vitals::new(default());
        stats.spells.glow = 1.;
        world.spawn((id, Player::new(Vec2::ZERO), stats)).id()
    });
    world.flush();
    world.run_system_once(horn_light).unwrap();
    let guest_view = world.get::<AvatarView>(guest).unwrap();
    assert_eq!(guest_view.light, 1.);
    assert_eq!(world.get::<AvatarView>(host).unwrap().light, 0.);
    let weapon = guest_view.weapon;
    world.despawn(guest);
    assert!(!world.entities().contains(weapon));
    assert!(world.get::<AvatarView>(host).is_some());
    let guest = world.spawn((PlayerId(1), Player::new(Vec2::ZERO))).id();
    world.flush();
    let weapon = world.get::<AvatarView>(guest).unwrap().weapon;
    world.despawn(host);
    assert_eq!(world.get::<ViewOf>(weapon).unwrap().0, guest);
    assert!(
        world
            .query::<&ViewOf>()
            .iter(&world)
            .all(|part| part.0 == guest)
    );
}

fn backdrop(
    mut commands: Commands,
    room: Res<Room>,
    (server, images): (Res<AssetServer>, Res<Assets<RoomImages>>),
    mut loaded: MessageReader<crate::play::save::Loaded>,
    mut art: ResMut<RoomArt>,
    visit: revisit::Visit,
) {
    let loaded = loaded.read().last().copied();
    if loaded.is_some() || art.name != room.name {
        art.water.clear(&mut commands);
        visit.enter(&mut art, &room, &server, loaded);
        art.name.clone_from(&room.name);
        art.pending = true;
    } else if !art.artwork.matches(&room) {
        // Same geometry. Existing sprites retain their image handles while
        // the loader composites the new lighting in the background.
        art.artwork = ArtKey::new(&room);
        art.active = art.artwork.load(&server, art.alternate_mural);
        art.pending = true;
    }
    if (art.pending || art.water.revision != room.sight.revision)
        && let Some(ready) = images.get(&art.active)
    {
        art.water.update(&mut commands, &room, &ready.water);
        art.pending = false;
    }
}

pub(crate) fn display_shortcut(
    event: &bevy::window::WindowEvent,
    windowed: bool,
    keys: &crate::input::Bindings,
) -> bool {
    use crate::input::{Action, InputButton};
    let Some((button, state)) = InputButton::event(event) else {
        return false;
    };
    state.is_pressed()
        && match button {
            InputButton::Key(KeyCode::F11) => true,
            _ if windowed => keys.0.get(&button) == Some(&Action::Fullscreen),
            _ => button == InputButton::Key(KeyCode::Escape),
        }
}

// Winit waits until the next frame deadline. Input still queues, but a busy
// mouse must not trigger additional updates between deadlines.
fn frame_rate(
    prefs: Res<crate::options::GameOptions>,
    mut windows: Query<&mut Window>,
    mut settings: ResMut<bevy::winit::WinitSettings>,
) {
    use crate::options::FrameRate;
    use bevy::{window::PresentMode, winit::UpdateMode};
    let rate = prefs.frame_rate;
    let present = if rate == FrameRate::VSync {
        PresentMode::Fifo
    } else {
        PresentMode::AutoNoVsync
    };
    for mut window in &mut windows {
        if window.present_mode != present {
            window.present_mode = present;
        }
    }
    settings.focused_mode = match rate.limit() {
        None => UpdateMode::Continuous,
        Some(hz) => UpdateMode::Reactive {
            wait: std::time::Duration::from_secs_f64(1. / f64::from(hz)),
            react_to_device_events: false,
            react_to_user_events: false,
            react_to_window_events: false,
        },
    };
}

pub(crate) fn toggle_fullscreen(mut window: Single<&mut Window, With<PrimaryWindow>>) {
    toggle_window(&mut window);
}

fn toggle_window(window: &mut Window) {
    window.mode = match window.mode {
        WindowMode::Windowed => WindowMode::BorderlessFullscreen(MonitorSelection::Current),
        _ => WindowMode::Windowed,
    };
}

// UnitPlayer.actions raises aMC by five percentage points per source frame.
// A throw changes the sprite alpha, but the horn stays lit until detach.
fn horn_light(
    time: Res<Time<Fixed>>,
    story: Res<StoryState>,
    mut players: Query<(
        Ref<Player>,
        &PlayerId,
        &crate::play::Vitals,
        &Focus,
        &mut AvatarView,
    )>,
    held: Query<&crate::held::Held>,
) {
    for (player, &id, stats, focus, mut view) in &mut players {
        let script = story.for_actor(id);
        let equipped =
            script.is_none_or(|s| s.control) && held.get(view.weapon).unwrap().levitating();
        let target = if stats.downed.is_some()
            || script.and_then(StoryState::pose).is_some()
            || stats.rat_form()
        {
            0.
        } else if stats.spells.glow > 0.
            || stats.spells.crystal > 0.
            || player.hovering().is_some()
            || focus.carried.is_some() && focus.carried_mass >= 1.
        {
            1.
        } else if focus.carried.is_some() || equipped {
            0.5
        } else {
            0.
        };
        view.light = if player.is_added() {
            target
        } else {
            view.light
                .move_towards(target, 0.05 * time.delta_secs() * REFERENCE_HZ)
        };
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct AvatarArt<'w, 's> {
    materials: Res<'w, BodyMaterials>,
    body: Query<'w, 's, &'static mut SpriteMaterial<glow::Dash>>,
    catalog: Res<'w, Catalog>,
    motion: Res<'w, Motion>,
    cache: Frames<'w, 's, 256>,
    screens: WorldViews<'w, 's>,
}

fn animate(
    time: Res<Time<Fixed>>,
    state: (Res<StoryState>, Res<Journey>),
    players: Query<(
        &Player,
        &Inventory,
        Option<&crate::creature::Senses>,
        &crate::play::Vitals,
        &PlayerId,
        &AvatarView,
    )>,
    mut art: AvatarArt,
    title: Option<Res<title::Title>>,
    mut views: Query<(&Avatar, &mut Sprite, &mut Transform, &mut Visibility)>,
) {
    if title.is_some() {
        art.cache.clear();
        return;
    }
    let AvatarArt {
        materials,
        mut body,
        catalog,
        motion,
        mut cache,
        screens,
    } = art;
    let density = screens.density(2);
    let (story, journey) = state;
    let t = time.overstep_fraction();
    for (player, bag, senses, stats, &owner, avatar) in &players {
        let script = story.for_actor(owner);
        let timeline = stats
            .downed
            .map(|d| d.pose(t))
            .or_else(|| script.and_then(|s| s.pose_at(t)));
        let cloaked = senses.is_some_and(crate::creature::Senses::cloaked);
        let mut body = body.get_mut(avatar.body).unwrap();
        let material = if stats.effects.iter().any(|e| e.id == "freezing") {
            &materials.frozen
        } else {
            &materials.normal
        };
        if body.0 != *material {
            body.0.clone_from(material);
        }
        let rat = stats.rat_form();
        let outfit = if bag.alicorn() {
            Some("ali")
        } else {
            bag.worn().map(|id| catalog.get(id).name.as_ref())
        };
        let wings = if outfit == Some("ali") {
            let speed = player.velocity.x.abs() * TILE / REFERENCE_HZ;
            (10 + speed.round().min(40.) as u8, 0)
        } else {
            let frame = player.wing_frame();
            if frame < 2. {
                (frame as u8, 0)
            } else {
                let phase = crate::motion::control_phase(frame - 2., t).max(0.);
                let step = (phase * 4.).round() as u32 % 32;
                (2 + step as u8 / 4, step as u8 % 4)
            }
        };
        let feet = player.previous.lerp(player.feet, t);
        let left = player.facing < 0;
        let clip = timeline.map_or(player.pose.clip, |t| t.0);
        let eye = if timeline.is_some() {
            1
        } else {
            player.pose.eye()
        };
        let (frames, horns) = motion.tracks(clip, left, eye);
        let timeline = timeline.map(|(_, frame)| frame);
        let outfit = cache.outfit(outfit);
        let (index, next, fraction) = timeline.map_or_else(
            || {
                player
                    .pose
                    .display_frames(player.velocity, player.facing, frames.len(), t)
            },
            |frame| (frame as usize, frame.ceil() as usize, frame.fract()),
        );
        let pitch = if clip == Clip::CrouchPunch {
            let pitch = |i| f32::from(crate::vector::scene::crouch_pitch(i));
            pitch(index).lerp(pitch(next), fraction).round() as i8
        } else if timeline.is_none() {
            player.pose.display_pitch(t)
        } else {
            0
        };
        let layers = AvatarLayers::new(player, &story, owner);
        let rotation = if !rat && timeline.is_none() && clip == Clip::Punch {
            Quat::from_rotation_z(player.strike.map_or(0., |s| s.pitch()))
        } else if !rat && clip == Clip::Swim {
            Quat::from_rotation_z((player.velocity.y * TILE / REFERENCE_HZ * 1.5).to_radians())
        } else {
            Quat::IDENTITY
        };
        let opacity = stats
            .downed
            .or_else(|| script.and_then(StoryState::defeat_clock))
            .map_or(1., crate::play::Downed::opacity);
        let alpha = opacity * if cloaked { CLOAK_OPACITY } else { 1. };
        for (view, mut sprite, mut transform, mut visible) in
            views.get_many_mut([avatar.body, avatar.horn]).unwrap()
        {
            let horn = matches!(view, Avatar::Horn);
            if horn {
                if rat || timeline.is_some() || avatar.light <= 0. {
                    visible.set_if_neq(Visibility::Hidden);
                    continue;
                }
                visible.set_if_neq(Visibility::Inherited);
            }
            let frame = if rat {
                cache.frame(motion.rat, density)
            } else {
                let track = if horn { horns } else { frames };
                cache.animated(
                    PoseSample::new(track[index], track[next], fraction),
                    density,
                    crate::vector::scene::ActorStyle {
                        appearance: stats.appearance,
                        iris_shift: if horn || timeline.is_some() {
                            [0; 2]
                        } else {
                            player.pose.iris_shift
                        },
                        pitch,
                        outfit: if horn { 0 } else { outfit },
                        wings: if horn { (0, 0) } else { wings },
                        face: stats.bonuses.value("mordaN", 1.).clamp(1., 3.) as u8,
                        view: default(),
                    },
                )
            };
            let offset = frame.offset * vec2(f32::from(player.facing), 1.);
            let center = feet.extend(0.) + rotation * offset.extend(0.);
            let color = match view {
                // UnitPlayer.setFilters stacks the hidden-source black shadow
                // (alpha .5) and stealth opacity (.5) on the body silhouette.
                Avatar::Body if stats.shadow_form() => Color::srgba(0., 0., 0., opacity * 0.25),
                Avatar::Horn => Color::srgba(1., 1., 1., avatar.light * alpha),
                _ => journey.tint().with_alpha(alpha),
            };
            let mut next = Sprite {
                image: frame.image.clone(),
                color,
                flip_x: left,
                custom_size: Some(frame.size),
                ..default()
            };
            if !horn {
                let width = if !rat && timeline.is_none() {
                    player.dash_blur()
                } else {
                    0.
                };
                glow::Dash::size(&mut next, frame.size, density, width, cloaked);
            }
            sprite.set_if_neq(next);
            let layer = if horn { layers.horn() } else { layers.0 };
            transform.set_if_neq(
                Transform::from_translation(center.with_z(layer)).with_rotation(rotation),
            );
        }
    }
}

fn show_props(
    mut commands: Commands,
    media: Res<crate::content::Media>,
    server: Res<Artwork>,
    room: Res<Room>,
    hazards: Res<crate::room::HazardArt>,
    (catalog, data): (Res<Catalog>, Res<crate::pip_data::PipData>),
    props: Query<(Entity, &Prop), Added<Prop>>,
) {
    for (source, prop) in &props {
        let obj = &room.objects[prop.0];
        match prop_art(obj) {
            PropArt::Separate => continue,
            PropArt::Hazard => {
                hazards::spawn(
                    &mut commands,
                    &server,
                    &hazards,
                    (&catalog, &data),
                    source,
                    obj,
                );
                continue;
            }
            PropArt::Sheets => {}
        }
        // Room::reflect already mirrors placement. Only the training
        // target and its seam follow the actor's facing.
        let mirrored = obj.mirrored_prop();
        for shadow in prop_layers(obj) {
            let path = |state: &str| prop_path(obj, shadow, state);
            // Box.setVisState only switches frames within the object's own clip.
            let active = if obj.alarm_panel() || obj.all_action == "robocell" {
                server.optional(&media, &path("active"))
            } else {
                None
            };
            let mut images = PropImages {
                shutter: None,
                closed: server.load(path("closed")),
                broken: (obj.kind == Kind::Door).then(|| server.load(path("die"))),
                active,
                entering: if obj.all_action == "comein" {
                    server.optional(&media, &path("enter"))
                } else {
                    None
                },
                open: server.optional(&media, &path("open")),
            };
            let mut sprite = Sprite::from_image(images.pose(obj).clone());
            sprite.flip_x = mirrored;
            let view = commands.spawn((View { source, shadow }, sprite)).id();
            if !shadow && obj.kind == Kind::Training && !obj.body {
                // A low welded seam under the hoof span, in double-resolution pixels.
                let foot = obj.body_bounds(Rotation::IDENTITY).min.y * TILE * 2.;
                let x = if mirrored { 15. } else { -15. };
                for (i, (width, height, y, rgb)) in [
                    (90., 6., 1., [37, 34, 32]),
                    (84., 3., 3.5, [102, 98, 91]),
                    (76., 1.5, 5.75, [153, 144, 128]),
                ]
                .into_iter()
                .enumerate()
                {
                    let [r, g, b] = rgb;
                    commands.spawn((
                        ChildOf(view),
                        Sprite::from_color(Color::srgb_u8(r, g, b), vec2(width, height)),
                        Transform::from_xyz(x, foot + y, (i + 1) as f32),
                    ));
                }
            }
            // Keep doorout's frame. Only the metal leaf below the Exit sign is shared.
            images.shutter =
                (!shadow && room.trial.is_some() && obj.kind == Kind::Backtrack).then(|| {
                    commands
                        .spawn((
                            ChildOf(view),
                            Sprite {
                                rect: Some(Rect::new(22., 38., 138., 240.)),
                                ..Sprite::from_image(server.load("room/exit-closed"))
                            },
                            Transform::from_xyz(0., -19., 1.),
                            Visibility::Hidden,
                        ))
                        .id()
                });
            commands.entity(view).insert(images);
        }
    }
}

type PropPose = (
    &'static Prop,
    &'static Position,
    Option<&'static Rotation>,
    Option<&'static PreviousPose>,
    Option<&'static crate::play::Entering>,
    Option<&'static crate::play::Depth>,
    Option<&'static crate::play::Falling>,
    Option<&'static crate::play::hazards::Clock>,
);

fn move_props(
    mut commands: Commands,
    props: Query<PropPose>,
    (room, time, assets): (Res<Room>, Res<Time<Fixed>>, Res<Assets<Image>>),
    actors: Query<(&Player, &Focus)>,
    journey: Res<Journey>,
    mut shutters: Query<(&mut Sprite, &mut Visibility), Without<View>>,
    mut views: Query<(
        Entity,
        &View,
        &PropImages,
        &mut Sprite,
        &mut Transform,
        &mut Visibility,
    )>,
) {
    let held = Focus::held_entities(actors.iter().map(|(_, focus)| focus));
    let covers: smallvec::SmallVec<[_; 2]> = actors
        .iter()
        .filter(|(actor, _)| actor.behind_cover().is_some())
        .filter_map(|(actor, _)| actor.cover_prop())
        .collect();
    let tint = journey.tint();
    for (entity, view, images, mut sprite, mut transform, mut visibility) in &mut views {
        let Ok((prop, pos, rotation, previous, entering, depth, falling, clock)) =
            props.get(view.source)
        else {
            commands.entity(entity).despawn();
            continue;
        };
        let obj = &room.objects[prop.0];
        if let Some(shutter) = images.shutter
            && let Ok((mut panel, mut visible)) = shutters.get_mut(shutter)
        {
            visible.set_if_neq(if obj.enabled {
                Visibility::Hidden
            } else {
                Visibility::Inherited
            });
            if panel.color != tint {
                panel.color = tint;
            }
        }
        if obj.kind == Kind::Mine || obj.device.is_some() || !obj.condition.is_empty() {
            visibility.set_if_neq(if obj.enabled {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            });
        }
        if matches!(obj.kind, Kind::Fixture | Kind::Mine) && obj.broken {
            commands.entity(entity).despawn();
            continue;
        }
        let carried = held.contains(&view.source);
        let (image, rect) = if obj.kind == Kind::Mine
            && obj.opened
            && let (Some(strip), Some(clock)) = (&images.open, clock)
            && let (Some(sheet), Some(still)) = (assets.get(strip), assets.get(&images.closed))
        {
            let count = (sheet.width() / still.width()).max(1);
            let offset = Vec2::X * ((clock.animation_frame() % count) * still.width()) as f32;
            (
                strip,
                Some(Rect::from_corners(offset, offset + still.size_f32())),
            )
        } else if let Some((strip, frame)) =
            images.entrance_frame(entering, time.elapsed(), &assets)
        {
            (strip, Some(frame))
        } else {
            (images.pose(obj), None)
        };
        if sprite.image != *image {
            sprite.image = image.clone();
        }
        if sprite.rect != rect {
            sprite.rect = rect;
        }
        let color = if carried { Color::WHITE } else { tint };
        if !view.shadow && sprite.color != color {
            sprite.color = color;
        }
        // The sprite and its shadow rotate together. The shadow's downward
        // displacement is in world space and does not rotate with the box.
        let (at, angle) = PreviousPose::sample(
            previous,
            pos.0,
            rotation.copied().unwrap_or_default(),
            time.overstep_fraction(),
        );
        let rotation = Quat::from(angle);
        let mut translation = if view.shadow {
            // Box.addVisual appends every shadow on layer zero immediately
            // before adding its owner to the owner's own layer.
            (at - Vec2::Y * obj.shadow_offset / TILE).extend(actor_layer(1., prop.0, 0))
        } else {
            let (layer, rank) = prop.draw_order(&room, depth);
            at.extend(if let Some(plane) = raised_prop_plane(carried, falling) {
                actor_layer(plane, rank, 0)
            } else {
                prop_layer(layer, rank, covers.contains(&view.source))
            })
        };
        if obj.kind == Kind::Mine {
            // vector_art.fixtures centered the canvas on the AS hit box,
            // with the registration point ten source pixels below center.
            let offset = crate::play::toss::shell(&obj.id).origin + Vec2::Y * (10. / TILE);
            translation += rotation * offset.extend(0.);
        }
        transform.set_if_neq(Transform {
            translation,
            rotation,
            scale: Vec2::splat(0.5 / TILE).extend(part_step(translation.z)),
        });
    }
}

#[derive(Default)]
struct FloorViews {
    order: Vec<(u64, Entity, bool)>,
    // Artwork keeps handles for vector canvases. Native bitmap handles
    // otherwise disappear with the last sprite on leaving a room.
    bitmaps: std::collections::HashMap<String, Handle<Image>>,
}

fn show_loot(
    mut commands: Commands,
    (server, data): (Res<Artwork>, Res<crate::pip_data::PipData>),
    flash: Res<FlashSprites>,
    (actors, journey): (Query<&Focus>, Res<Journey>),
    time: Res<Time<Fixed>>,
    drops: Query<(Entity, &Drop, &Position, &Rotation, &PreviousPose)>,
    added: Query<(), Added<Drop>>,
    mut cache: Local<FloorViews>,
    mut views: Query<(&mut Transform, &mut Sprite), With<Drop>>,
) {
    let FloorViews { order, bitmaps } = &mut *cache;
    if order.len() != drops.iter().len() || !added.is_empty() {
        order.clear();
        order.extend(drops.iter().map(|(entity, drop, ..)| {
            // Loot.addVisual keeps artifacts luminous in dark rooms.
            let artifact = data
                .entries
                .get(&drop.kind)
                .and_then(|items| items.get(&drop.id))
                .is_some_and(|item| item.category == "art");
            (drop.stack, entity, artifact)
        }));
        order.sort_unstable_by_key(|&(stack, ..)| stack);
    }
    let held = Focus::held_entities(actors);
    let tint = journey.tint();
    for (index, &(_, entity, artifact)) in order.iter().enumerate() {
        let (_, drop, position, rotation, previous) = drops.get(entity).unwrap();
        let carried = held.contains(&entity);
        let color = if carried || artifact {
            Color::WHITE
        } else {
            tint
        };
        let plane = if carried { CARRIED_PROP_Z } else { LOOT_Z };
        let z = actor_layer(plane, index, 0);
        // Avian already has the drawing origin. Reprojecting the complete
        // pickup outline from its saved bottom repeats the physics work.
        let (at, angle) = PreviousPose::sample(
            Some(previous),
            position.0,
            *rotation,
            time.overstep_fraction(),
        );
        let pose = Transform {
            translation: at.extend(z),
            rotation: angle.into(),
            scale: Vec2::ONE.extend(part_step(z)),
        };
        if let Ok((mut transform, mut sprite)) = views.get_mut(entity) {
            if sprite.color != color {
                sprite.color = color;
            }
            transform.set_if_neq(pose);
            continue;
        }
        let path = format!("room/loot/{}", drop.art_name());
        let (image, canvas) = match server.canvas_size(&path) {
            Some(px) => (server.load(path), px * (0.5 / TILE)),
            None => {
                let image = bitmaps
                    .entry(path)
                    .or_insert_with_key(|key| server.load(key));
                (image.clone(), drop.size)
            }
        };
        commands.entity(entity).insert((
            Sprite {
                custom_size: Some(canvas),
                color,
                ..Sprite::from_image(image)
            },
            pose,
        ));
        if let Some(y) = LootShine::pivot(drop.kind, drop.variant, canvas.y) {
            for (pass, material) in flash.hard_light.iter().enumerate() {
                commands.spawn((
                    LootShine,
                    ChildOf(entity),
                    Sprite::default(),
                    SpriteMaterial(material.clone()),
                    Transform::from_xyz(0., y, (pass + 1) as f32),
                    Visibility::Hidden,
                ));
            }
        }
    }
}

#[derive(Component)]
struct LootShine;

impl LootShine {
    fn pivot(kind: crate::catalog::Kind, variant: u8, height: f32) -> Option<f32> {
        // Loot places the bottom of the weapon 10 px below the shine pivot.
        (kind == crate::catalog::Kind::Weapon && variant > 0).then_some(10. / TILE - height / 2.)
    }
}

struct ShineCanvas {
    frames: Vec<u32>,
    image: Handle<Image>,
    drawn: Option<PoseSample>,
}

/// All visible variants share one animated canvas.
fn animate_loot_shine(
    server: Res<Artwork>,
    time: Res<Time>,
    owners: Query<&Sprite, With<Drop>>,
    mut passes: Query<(&ChildOf, &mut Sprite, &mut Visibility), (With<LootShine>, Without<Drop>)>,
    mut animation: Local<Option<ShineCanvas>>,
) {
    const SIZE: UVec2 = UVec2::splat(160);
    let shine = animation.get_or_insert_with(|| ShineCanvas {
        frames: server.track("loot-shine/"),
        image: server.animation_canvas(SIZE),
        drawn: None,
    });
    if shine.frames.is_empty() || !server.canvas_ready(&shine.image) {
        return;
    }
    let tick = time.elapsed_secs_f64() * f64::from(REFERENCE_HZ);
    let i = tick as usize % shine.frames.len();
    let sample = server.cycle_sample(
        shine.frames[i],
        shine.frames[(i + 1) % shine.frames.len()],
        tick.fract() as f32,
    );
    let stage = SIZE.as_vec2() * 0.5;
    if shine.drawn.replace(sample) != Some(sample) {
        server.draw_frame(&shine.image, sample, SIZE, stage);
    }
    for (parent, mut sprite, mut visibility) in &mut passes {
        let Ok(owner) = owners.get(parent.parent()) else {
            continue;
        };
        if sprite.image != shine.image {
            sprite.image.clone_from(&shine.image);
            sprite.custom_size = Some(stage / TILE);
            *visibility = Visibility::Inherited;
        }
        if sprite.color != owner.color {
            sprite.color = owner.color;
        }
    }
}

#[derive(Component)]
#[relationship(relationship_target = Hint)]
struct SignOf(Entity);

#[derive(Component)]
#[relationship_target(relationship = SignOf, linked_spawn)]
struct Hint(Entity);

#[derive(Component)]
struct Sign(f32);

fn signs(
    mut commands: Commands,
    time: Res<Time<Virtual>>,
    fixed: Res<Time<Fixed>>,
    server: Res<Artwork>,
    (room, options): (Res<Room>, Res<crate::options::GameOptions>),
    art: Res<crate::room::HudArt>,
    props: Query<(&Prop, &Position, Option<&PreviousPose>)>,
    unmarked: Query<(Entity, &Prop), (With<Position>, Without<Hint>)>,
    mut visible: Query<(
        Entity,
        &SignOf,
        &mut Sign,
        &mut Sprite,
        &mut Transform,
        &mut Visibility,
    )>,
) {
    // Interact only gates the emitted sign. Keep the scripted marker on
    // the object so that enabling hints can reveal it again.
    if !options.training {
        for (view, ..) in &visible {
            commands.entity(view).despawn();
        }
        return;
    }
    for (view, owner, mut sign, mut sprite, mut transform, mut visibility) in &mut visible {
        let Ok((prop, pos, previous)) = props.get(owner.0) else {
            commands.entity(view).despawn();
            continue;
        };
        if !room.objects[prop.0].sign {
            commands.entity(view).despawn();
            continue;
        }
        sign.0 = (sign.0 + time.delta_secs() * REFERENCE_HZ) % 30.;
        let i = sign.0.floor() as u32;
        if i >= 20 {
            visibility.set_if_neq(Visibility::Hidden);
            continue;
        }
        visibility.set_if_neq(Visibility::Visible);
        let [x, y, w, h] = art.0["sign"];
        let size = vec2(w, h);
        let corner = vec2((i % 5) as f32, (i / 5) as f32) * size * 2.;
        let rect = Rect::from_corners(corner, corner + size * 2.);
        let frame = FramePlacement::new(rect, Vec2::ZERO, Vec2::splat(0.5 / TILE));
        frame.update(&mut sprite);
        let at = PreviousPose::position(previous, pos.0, fixed.overstep_fraction());
        let center = at + vec2(x, -y) / TILE + frame.offset;
        transform.set_if_neq(Transform::from_translation(center.extend(8.5)));
    }
    for (entity, prop) in &unmarked {
        if room.objects[prop.0].sign {
            commands.spawn((
                SignOf(entity),
                Sign(0.),
                Sprite::from_image(server.load("hud/sign")),
                Visibility::Hidden,
            ));
        }
    }
}
