//! GUI.setSats, GUI.setOd and the SatsCel markers. Addresses and fonts come
//! from the compiled game data, dimensions from the current camera and GUI.
use super::*;
use crate::{
    client::{GuestView, PlayerView, UiFont, ViewOf},
    input::Bindings,
    pip_data::Align,
    room::{HudArt, Language},
    story::Content,
};
use bevy::{
    asset::RenderAssetUsages,
    image::{ImageSampler, ToExtents},
    render::render_resource::{TextureDimension, TextureFormat},
    ui::{UiSystems, widget::NodeImageMode},
};

mod stroke;
use stroke::{Stroke, StrokeView};

/// Center and native-to-screen scale of the SWF radius shape, in physical pixels.
#[derive(Component, Default, PartialEq)]
pub(crate) struct BlastPreview(pub(crate) Option<Vec3>);

pub(crate) struct SatsView;
impl Plugin for SatsView {
    fn build(&self, app: &mut App) {
        app.register_required_components::<Camera2d, BlastPreview>()
            .register_required_components::<Camera2d, TracePool>()
            .register_required_components::<Camera2d, Overlay>()
            .add_systems(PreUpdate, setup)
            .add_systems(Update, localize_meter.run_if(resource_changed::<Language>))
            .add_systems(Update, gauge)
            .add_systems(
                PostUpdate,
                paint_meter
                    .in_set(UiSystems::PostLayout)
                    .after(crate::hud::project_sightline),
            )
            .add_systems(
                PostUpdate,
                (
                    overlay,
                    fade_help
                        .after(overlay)
                        .after(crate::hud::project_sightline),
                    trace.after(overlay),
                )
                    .in_set(crate::client::Projected),
            );
    }
}

#[derive(Component, Default)]
struct Overlay {
    projection: Option<(Vec2, f32, f32, f32)>,
    last: Option<(Entity, u64)>,
    hovered: Option<Entity>,
    help_top: Option<f32>,
    panel: Option<Entity>,
    names: Vec<Entity>,
    analysis: Option<Entity>,
    markers: Vec<Entity>,
}

#[derive(Component)]
struct Help(Entity, Rect);

#[derive(Component)]
struct HelpInk(Entity);

fn fade_help(
    sights: Query<&crate::hud::Sightline>,
    mut panels: Query<(&Help, &mut ImageNode)>,
    mut ink: Query<(&HelpInk, &mut TextColor)>,
) {
    for (panel, mut background) in &mut panels {
        let sight = sights.get(panel.0).unwrap();
        let alpha = sight.opacity(panel.1, background.color.alpha());
        if alpha == background.color.alpha() {
            continue;
        }
        background.color.set_alpha(alpha);
        for (text, mut color) in &mut ink {
            if text.0 == panel.0 {
                color.0.set_alpha(alpha);
            }
        }
    }
}

impl input::Analysis {
    fn describe(&self, lang: &Language, max_hp: f32) -> String {
        use std::fmt::Write;
        let label = |key: &str| lang.0[&format!("pip/{key}")].0.as_str();
        let mut out = format!(
            "{}: {}\n{}: {}/{}",
            label("level"),
            self.level.floor() + 1.,
            label("hp"),
            self.hp.ceil(),
            max_hp.ceil()
        );
        if self.skin > 0. {
            write!(out, "\n{}: {}", label("skin"), self.skin.ceil()).unwrap();
        }
        for (key, value) in [("armor", self.armor), ("marmor", self.magic)] {
            if self.chance > 0. && value > 0. {
                write!(
                    out,
                    "\n{}: {} ({}%)",
                    label(key),
                    (value + self.skin).ceil(),
                    (100. * self.chance).round()
                )
                .unwrap();
            }
        }
        out
    }
}

// Like the auto-sized Sats.mOver field, anchor the measured block itself.
// A fixed-width no-wrap field can place short lines far to one side.
fn analysis_anchor(head: Vec2) -> Node {
    Node {
        position_type: PositionType::Absolute,
        left: px(head.x),
        top: px(head.y - 20.),
        ..default()
    }
}

#[derive(Component)]
struct Bar;

// Keep separators on the physical pixel grid. Only the colors change as AP recovers.
#[derive(PartialEq, Eq, Clone, Copy)]
struct Strip {
    size: UVec2,
    cells: u32,
    available: u32,
    total: u32,
}

impl Strip {
    fn new(size: UVec2, available: f32, total: f32, cap: f32) -> Self {
        let cells = (size.x / 2).clamp(1, 40);
        let count = |v: f32| ((v / cap.max(1.)).clamp(0., 1.) * cells as f32).round() as u32;
        Self {
            size,
            cells,
            available: count(available),
            total: count(total),
        }
    }

    fn image(self) -> Image {
        let UVec2 { x: w, y: h } = self.size;
        let mut pixels = vec![0; (w * h * 4) as usize];
        let gap = (w / (3 * self.cells)).max(1);
        let edge = |i| (i * w + self.cells / 2) / self.cells;
        for i in 0..self.cells {
            let left = w - edge(i + 1) + gap.min(w - 1);
            let right = w - edge(i);
            let (rgb, alpha) = if i < self.available {
                ([0., 255., 162.], 255)
            } else if i < self.total {
                ([255., 197., 2.], 255)
            } else {
                let fade = (self.cells - i) as f32 / (self.cells - self.total) as f32;
                ([4., 87., 59.], (70. + 120. * fade) as u8)
            };
            for y in 0..h {
                let light = 1. - 0.42 * y as f32 / h as f32;
                let [r, g, b] = rgb.map(|v| (v * light) as u8);
                for x in left..right {
                    let offset = ((y * w + x) * 4) as usize;
                    pixels[offset..offset + 4].copy_from_slice(&[r, g, b, alpha]);
                }
            }
        }
        let mut image = Image::new(
            self.size.to_extents(),
            TextureDimension::D2,
            pixels,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        );
        image.sampler = ImageSampler::nearest();
        image
    }
}

#[test]
fn action_points_keep_pixel_gaps_when_spent_or_reserved() {
    for w in [60, 91, 120, 121, 151, 180] {
        let size = uvec2(w, 18);
        let strip = Strip::new(size, 60., 75., 150.);
        let full = Strip::new(size, 75., 75., 75.);
        let row =
            |strip: Strip| strip.image().data.unwrap().as_chunks::<4>().0[..w as usize].to_vec();
        let a = row(strip);
        let b = row(full);
        assert!(a.iter().zip(&b).all(|(x, y)| (x[3] == 0) == (y[3] == 0)));
        assert_eq!(
            a.split(|p| p[3] == 0).filter(|run| !run.is_empty()).count(),
            strip.cells as usize
        );
        if w == 120 {
            assert_eq!((strip.available, strip.total), (16, 20));
            assert_eq!(a[119], [0, 255, 162, 255]);
            assert_eq!(a[71], [255, 197, 2, 255]);
            assert!(a[1][3] < a[59][3] && a[59][3] < 255);
        }
    }
}

#[derive(Component, Default)]
struct Meter(Option<Strip>);

#[derive(bevy::ecs::system::SystemParam)]
struct Layout<'w> {
    hud: Res<'w, HudArt>,
    data: Res<'w, PipData>,
    language: Res<'w, Language>,
    font: Res<'w, UiFont>,
    assets: Res<'w, crate::vector::Artwork>,
}

fn rect(p: Vec2, s: Vec2) -> Node {
    Node {
        position_type: PositionType::Absolute,
        left: px(p.x),
        top: px(p.y),
        width: px(s.x),
        height: px(s.y),
        ..default()
    }
}

impl Layout<'_> {
    fn image(&self, key: &str) -> ImageNode {
        ImageNode {
            image_mode: NodeImageMode::Stretch,
            ..ImageNode::new(self.assets.load(format!("sats/{key}")))
        }
    }
    fn graphic(&self, key: &str, point: Vec2, scale: Vec2) -> Node {
        let [x, y, w, h] = self.hud.0[key];
        rect(point + vec2(x, y) * scale, vec2(w, h) * scale)
    }
    // Flash hairlines retain one screen pixel when scaled. The right and
    // bottom strokes lie exactly on the SWF bounds, outside the raster.
    // Reuse the authored top and left strips for both pairs of edges.
    fn brackets(
        &self,
        point: Vec2,
        size: Vec2,
        pixel: f32,
        mut draw: impl FnMut(Node, Option<Rect>),
    ) {
        let [_, _, w, h] = self.hud.0["satsUnCel"];
        let corner = point - size * 0.5;
        for (source, span) in [
            (vec2(w, 1.), vec2(size.x, pixel)),
            (vec2(1., h), vec2(pixel, size.y)),
        ] {
            for pos in [corner, corner + size - span] {
                draw(
                    rect(pos, span),
                    Some(Rect::from_corners(Vec2::ZERO, source)),
                );
            }
        }
    }
    fn label(&self, key: &str, pos: Vec2, value: String) -> impl Bundle {
        let field = &self.data.fields[key];
        let [x, y, w, h] = field.rect;
        let [r, g, b] = field.rgb;
        let mut node = rect(pos + vec2(x, y), vec2(w, h));
        node.height = Val::Auto;
        let align = match field.align {
            Align::Center => Justify::Center,
            Align::Left => Justify::Left,
            Align::Right => Justify::Right,
        };
        (
            node,
            Text::new(value),
            self.font.text(field.size),
            TextColor(Color::srgb_u8(r, g, b)),
            TextLayout::justify(align),
            crate::client::InkOutline,
        )
    }
}

#[derive(Component)]
struct MeterLabel;

fn localize_meter(language: Res<Language>, mut labels: Query<&mut Text, With<MeterLabel>>) {
    for mut label in &mut labels {
        label.0.clone_from(&language.0["pip/ap"].0);
    }
}

fn setup(
    mut commands: Commands,
    layout: Layout,
    mut images: ResMut<Assets<Image>>,
    views: Query<(Entity, Option<&GuestView>), Added<Camera2d>>,
) {
    for (camera, guest) in &views {
        let mut root = commands.spawn((
            Meter::default(),
            ViewOf(camera),
            UiTargetCamera(camera),
            crate::hud::favorites::BottomReadout,
            GlobalZIndex(3),
            Node {
                position_type: PositionType::Absolute,
                right: px(10),
                bottom: px(10),
                align_items: AlignItems::Center,
                column_gap: px(4.),
                ..default()
            },
            Visibility::Hidden,
        ));
        if let Some(guest) = guest {
            root.insert(*guest);
        }
        root.with_children(|parent| {
            let label = layout.language.0["pip/ap"].0.clone();
            let mut caption = parent.spawn(layout.label("satsOdText", Vec2::ZERO, label));
            caption.insert((
                MeterLabel,
                Node {
                    flex_shrink: 0.,
                    ..default()
                },
                TextLayout::justify(Justify::Right).with_no_wrap(),
            ));
            parent.spawn((
                Bar,
                Node {
                    width: px(120.),
                    height: px(18.),
                    flex_shrink: 0.,
                    ..default()
                },
                ImageNode {
                    image_mode: NodeImageMode::Stretch,
                    ..ImageNode::new(images.add(Image::default()))
                },
            ));
        });
    }
}

fn gauge(
    players: Query<(&Sats, &Vitals)>,
    views: Query<&PlayerView>,
    room: Res<Room>,
    display: crate::hud::PipDisplay,
    mut meters: Query<(&ViewOf, &mut Visibility), With<Meter>>,
) {
    for (view, mut meter) in &mut meters {
        let actors = views.get(view.0).unwrap();
        let visible = players.get(actors.owner).is_ok_and(|(sats, stats)| {
            sats.gear.is_some() && display.visible(actors.seat, stats) && permitted(&room, stats)
        });
        meter.set_if_neq(if visible {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
}

fn meter_bounds(node: &ComputedNode, transform: &UiGlobalTransform) -> Rect {
    // Layout uses physical pixels; Sightline uses window pixels before DPI and UiScale.
    let scale = node.inverse_scale_factor();
    Rect::from_center_size(transform.translation * scale, node.size() * scale)
}

#[test]
fn meter_sightline_uses_the_laid_out_label_and_strip_bounds() {
    let node = ComputedNode {
        size: vec2(320., 36.),
        inverse_scale_factor: 0.5,
        ..default()
    };
    let transform = UiGlobalTransform::from_xy(1740., 1042.);
    assert_eq!(
        meter_bounds(&node, &transform),
        Rect::new(790., 512., 950., 530.)
    );
}

fn paint_meter(
    players: Query<(&Sats, &Vitals)>,
    views: Query<(&PlayerView, &crate::hud::Sightline)>,
    mut meters: Query<(
        &ViewOf,
        &mut Meter,
        &Visibility,
        &ComputedNode,
        &UiGlobalTransform,
        &Children,
    )>,
    mut bars: Query<(&ComputedNode, &mut ImageNode), With<Bar>>,
    mut labels: Query<&mut TextColor, With<MeterLabel>>,
    mut images: ResMut<Assets<Image>>,
) {
    for (view, mut last, visibility, root, transform, children) in &mut meters {
        if *visibility == Visibility::Hidden {
            continue;
        }
        let (actors, sight) = views.get(view.0).unwrap();
        let Ok((sats, stats)) = players.get(actors.owner) else {
            continue;
        };
        let (node, mut image) = bars.get_mut(children[1]).unwrap();
        let size = node.size().round().as_uvec2();
        if size.min_element() == 0 {
            continue;
        }
        let alpha = sight.opacity(meter_bounds(root, transform), image.color.alpha());
        if alpha != image.color.alpha() {
            image.color.set_alpha(alpha);
            labels.get_mut(children[0]).unwrap().0.set_alpha(alpha);
        }
        let strip = Strip::new(
            size,
            sats.available(),
            sats.points(),
            stats.bonuses.value("maxOd", SATS_MAX_OD),
        );
        if last.0 != Some(strip) {
            *images.get_mut(&image.image).unwrap() = strip.image();
            last.0 = Some(strip);
        }
    }
}

struct Canvas<'a> {
    id: Entity,
    scale: f32,
    camera: &'a Camera,
    transform: &'a GlobalTransform,
}

impl Canvas<'_> {
    fn point(&self, point: Vec2) -> Option<Vec2> {
        self.camera
            .world_to_viewport(self.transform, point.extend(0.))
            .ok()
            .map(|p| p / self.scale)
    }
    fn tile_size(&self) -> Option<f32> {
        Some(self.point(Vec2::X)?.x - self.point(Vec2::ZERO)?.x)
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct Labels<'w> {
    keys: Res<'w, Bindings>,
    story: Res<'w, Content>,
    room: Res<'w, Room>,
}

fn help_top(art: &HudArt, boss: Visibility) -> Option<f32> {
    (boss == Visibility::Hidden).then(|| {
        let bottom = crate::hud::gauge_bounds(art, "xp").max.y;
        art.0["satsTop"][1].max(bottom + 1.)
    })
}

#[test]
fn sats_help_clears_xp_and_disappears_with_boss_bar() {
    let art = HudArt(
        [
            ("xp".into(), [3.8, 1., 460., 4.0001]),
            ("satsTop".into(), [274., 4.5, 361., 74.]),
        ]
        .into(),
    );
    assert_eq!(help_top(&art, Visibility::Hidden), Some(6.));
    assert_eq!(help_top(&art, Visibility::Inherited), None);
    assert_eq!(help_top(&art, Visibility::Visible), None);
}

fn panel(
    commands: &mut Commands,
    id: Entity,
    top: Option<f32>,
    layout: &Layout,
    story: &Content,
    keys: &Bindings,
) -> Entity {
    commands
        .spawn((
            ViewOf(id),
            UiTargetCamera(id),
            GlobalZIndex(2),
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                ..default()
            },
        ))
        .with_children(|root| {
            if let Some(top) = top {
                let field = &layout.data.fields["satsTopText"];
                let [r, g, b] = field.rgb;
                let caption = story.formatted(
                    &layout.language,
                    "gui/infosats",
                    keys,
                    (Color::srgb_u8(r, g, b), crate::pip::YELLOW),
                    true,
                );
                let [x, y, w, h] = layout.hud.0["satsTop"];
                let shift = Vec2::Y * (top - y);
                let help = Rect::from_corners(vec2(x, y) + shift, vec2(x + w, y + h) + shift);
                root.spawn((
                    Help(id, help),
                    layout.graphic("satsTop", shift, Vec2::ONE),
                    layout.image("satsTop"),
                ));
                let font = layout.font.text(field.size);
                let mut tip = root.spawn((
                    HelpInk(id),
                    layout.label("satsTopText", shift, String::new()),
                ));
                for (text, color) in caption {
                    tip.with_child((
                        HelpInk(id),
                        TextSpan::new(text),
                        font.clone(),
                        TextColor(color),
                    ));
                }
            }
        })
        .id()
}

fn overlay(
    mut commands: Commands,
    players: Query<&Sats>,
    labels: Labels,
    layout: Layout,
    mut views: Query<(Entity, &Camera, &GlobalTransform, &PlayerView, &mut Overlay)>,
    bosses: Query<(&Visibility, &ChildOf), With<crate::hud::BossFrame>>,
    roots: Query<&ViewOf>,
    mut images: Query<(&mut Node, &mut ImageNode)>,
) {
    for (id, camera, transform, actors, mut overlay) in &mut views {
        let canvas = Canvas {
            id,
            camera,
            transform,
            scale: crate::hud::camera_scale(camera),
        };
        let planning = players
            .get(actors.operator)
            .ok()
            .filter(|sats| sats.planning());
        let Some((sats, origin, tile)) = planning
            .and_then(|actor| Some((actor, canvas.point(Vec2::ZERO)?, canvas.tile_size()?)))
        else {
            if let Some(root) = overlay.panel.take() {
                commands.entity(root).despawn();
                *overlay = default();
            }
            continue;
        };
        let screen = &sats.screen;
        let boss = bosses
            .iter()
            .find(|(_, parent)| roots.get(parent.parent()).is_ok_and(|v| v.0 == id))
            .map_or(Visibility::Hidden, |(v, _)| *v);
        let top = help_top(&layout.hud, boss);
        let keys = labels.keys.as_ref();
        if top != overlay.help_top || labels.keys.is_changed() || layout.language.is_changed() {
            if let Some(root) = overlay.panel {
                commands.entity(root).despawn();
            }
            *overlay = Overlay {
                help_top: top,
                ..default()
            };
        }
        let hover = screen
            .hovered()
            .and_then(|unit| Some((unit, unit.analysis.as_ref()?)));
        let hovered = hover.map(|(unit, _)| unit.entity);
        let state = Some((actors.operator, sats.revision));
        let projection = Some((
            origin,
            tile,
            canvas.scale,
            camera.target_scaling_factor().unwrap_or(1.),
        ));
        let refresh = overlay.last != state;
        let reposition = refresh || overlay.projection != projection;
        let inspect = overlay.hovered != hovered;
        if !reposition && !inspect {
            continue;
        }
        let overlay = &mut *overlay;
        overlay.hovered = hovered;
        overlay.last = state;
        overlay.projection = projection;
        let parent = *overlay
            .panel
            .get_or_insert_with(|| panel(&mut commands, id, top, &layout, &labels.story, keys));

        if let Some((unit, info)) = hover
            && let Some(head) = canvas.point(vec2(unit.bounds.center().x, unit.bounds.max.y))
        {
            let entity = *overlay.analysis.get_or_insert_with(|| {
                commands
                    .spawn((
                        ChildOf(parent),
                        ZIndex(1),
                        layout.label("satsInfo", Vec2::ZERO, String::new()),
                        UiTransform::from_translation(Val2::percent(-50., -100.)),
                        UiFont::DENSE,
                    ))
                    .insert(TextLayout::justify(Justify::Center).with_no_wrap())
                    .id()
            });
            let mut label = commands.entity(entity);
            label.insert_if_neq(analysis_anchor(head));
            if refresh || inspect {
                let hp = labels.room.objects[unit.index].full_health();
                label.insert_if_neq(Text::new(info.describe(&layout.language, hp)));
            }
        } else if let Some(entity) = overlay.analysis.take() {
            commands.entity(entity).despawn();
        }

        if !reposition {
            continue;
        }
        // Snap the field offset and world position together, once.
        let [x, y, ..] = layout.data.fields["satsUnit"].rect;
        let offset = vec2(x, y);
        // Reuse slots in draw order. Moving the camera or a target must not
        // recreate the help text, reset its fade or invalidate every glyph.
        for (i, unit) in screen.candidates.iter().enumerate() {
            let mut nameplate = if let Some(&entity) = overlay.names.get(i) {
                commands.entity(entity)
            } else {
                let label = commands.spawn((
                    ChildOf(parent),
                    layout.label("satsUnit", -offset, String::new()),
                ));
                overlay.names.push(label.id());
                label
            };
            let feet = unit.center - Vec2::Y * unit.size.y * 0.5;
            crate::hud::place_caption(
                nameplate.reborrow(),
                camera,
                transform,
                feet,
                offset,
                canvas.scale,
                false,
            );
            if !refresh {
                continue;
            }
            let object = &labels.room.objects[unit.index];
            let mut name = layout
                .language
                .0
                .get(&object.target_name_key())
                .map(|(text, _)| text.clone())
                .unwrap_or_default();
            if let Some(chance) = unit.chance {
                if !name.is_empty() {
                    name.push('\n');
                }
                name.push_str(&format!("{}%", (100. * chance).round()));
            }
            nameplate.insert_if_neq(Text::new(name));
        }
        for entity in overlay.names.drain(screen.candidates.len()..) {
            commands.entity(entity).despawn();
        }

        let mut drawn = 0;
        let mut draw = |node: Node, source: Option<Rect>| {
            let key = if source.is_some() {
                "satsUnCel"
            } else {
                "satsCel"
            };
            let image = || ImageNode {
                rect: source,
                ..layout.image(key)
            };
            if let Some(&entity) = overlay.markers.get(drawn) {
                let (mut pos, mut art) = images.get_mut(entity).unwrap();
                pos.set_if_neq(node);
                if art.rect != source {
                    *art = image();
                }
            } else {
                overlay.markers.push(
                    commands
                        .spawn((ChildOf(parent), ZIndex(2), node, image()))
                        .id(),
                );
            }
            drawn += 1;
        };
        let scale = tile / TILE;
        for (i, order) in sats.orders.iter().enumerate() {
            let Some(point) = canvas.point(order.point) else {
                continue;
            };
            if let Some(target) = order.target
                && let Some(unit) = screen.candidates.iter().find(|u| u.entity == target)
            {
                let count = sats
                    .orders
                    .iter()
                    .take(i + 1)
                    .filter(|o| o.target == Some(target))
                    .count();
                let size = unit.size * TILE + Vec2::splat(10. * count as f32);
                layout.brackets(point, size * scale, canvas.scale.recip(), &mut draw);
            } else {
                draw(layout.graphic("satsCel", point, Vec2::splat(scale)), None);
            }
        }
        for entity in overlay.markers.drain(drawn..) {
            commands.entity(entity).despawn();
        }
    }
}

const STEP: f32 = REFERENCE_HZ / crate::SIMULATION_HZ as f32;

// Trace the nominal shot without rolling spread or muzzle-speed variation.
fn projectile_path(room: &Room, screen: &input::Preview, to: Vec2, points: &mut Vec<Vec2>) {
    use ranged::trajectory::{ballistic_step, sample_arc};
    let mut from = screen.origin;
    let dir = (to - from).normalize_or_zero();
    let mut velocity = dir * screen.speed;
    let accel = dir * screen.acceleration - Vec2::Y * screen.gravity;
    for _ in 0..(100. / STEP).ceil() as usize {
        let end = from + ballistic_step(&mut velocity, accel, STEP);
        let steps = swing::samples(from, end);
        for i in 1..=steps {
            let p = sample_arc(from, end, accel, STEP, i as f32 / steps as f32);
            if !room.contains_point(p) || room.ray_blocker(p).is_some() {
                points.push(p);
                return;
            }
        }
        if screen.gravity != 0. {
            points.push(end);
        }
        from = end;
    }
    if screen.gravity == 0. {
        points.push(from);
    }
}

#[derive(Component, Default)]
struct TracePool {
    points: Vec<Vec2>,
    stroke: Stroke,
}

fn trace(
    players: Query<&Sats>,
    room: Res<Room>,
    mut views: Query<(
        Entity,
        &Camera,
        &GlobalTransform,
        &PlayerView,
        &mut TracePool,
        &mut BlastPreview,
    )>,
    mut view: StrokeView,
) {
    for (id, camera, transform, actors, mut pool, mut blast) in &mut views {
        let Some(sats) = players.get(actors.operator).ok().filter(|s| s.planning()) else {
            if blast.0.is_some() {
                view.hide(&pool.stroke);
                blast.0 = None;
            }
            continue;
        };
        let canvas = Canvas {
            id,
            camera,
            transform,
            scale: crate::hud::camera_scale(camera),
        };
        let pool = &mut *pool;
        let screen = &sats.screen.preview;
        let mut center = None;
        let tile = canvas.tile_size();
        if let (Some(cursor), Some(tile)) = (sats.screen.cursor.filter(|_| !screen.melee), tile) {
            pool.points.clear();
            pool.points.push(screen.origin);
            let mut escaped = false;
            if let Some(arc) = screen.arc {
                let mut path = arc.launch(screen.origin, cursor, 0.);
                while path.left > 0. {
                    let before = path.pos;
                    if path.step(&room, None, STEP).is_none() {
                        pool.points.push(path.pos);
                        escaped = true;
                        break;
                    }
                    if before == path.pos && path.resting() {
                        break;
                    }
                    pool.points.push(path.pos);
                }
            } else {
                projectile_path(&room, screen, cursor, &mut pool.points);
            }
            if screen.radius > 0. && !escaped {
                center = pool.points.last().and_then(|&p| canvas.point(p));
            }
            view.draw(&mut pool.stroke, &canvas, &pool.points, 5. * tile / TILE);
        } else {
            view.hide(&pool.stroke);
            if screen.melee && screen.radius > 0. {
                center = canvas.point(screen.origin);
            }
        }

        let pixels = canvas.scale * camera.target_scaling_factor().unwrap_or(1.);
        let shape = center.zip(tile).map_or(Vec3::ZERO, |(p, tile)| {
            (p * pixels).extend(tile * pixels * screen.radius / 100.)
        });
        blast.set_if_neq(BlastPreview(Some(shape)));
    }
}
