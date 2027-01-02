//! S.A.T.S. target silhouettes use the live atlas, including GPU-only canvases.
use super::screen::{FlashBlend, SpriteSource};
use super::*;
use crate::{creature::view::Picture, play::sats::Sats};
use bevy::{
    asset::{AssetPath, embedded_asset, embedded_path},
    render::render_resource::AsBindGroup,
    shader::ShaderRef,
    sprite::Anchor,
};

/// A separately rendered part of an enemy or fixture (such as the turret head).
#[derive(Component)]
pub(crate) struct TargetPart(pub Entity);

pub(super) struct TargetPlugin;
pub(super) fn material(app: &mut App) {
    embedded_asset!(app, "target.wesl");
    app.add_plugins(UiMaterialPlugin::<Target>::default());
}
impl Plugin for TargetPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            highlight
                .in_set(crate::client::Projected)
                .run_if(show_highlights),
        );
    }
}

#[derive(Asset, TypePath, AsBindGroup, Clone, PartialEq)]
pub(super) struct Target {
    #[texture(0)]
    #[sampler(1)]
    image: Handle<Image>,
    #[uniform(2)]
    frame: Vec4,
    #[uniform(2)]
    size: Vec4,
    #[uniform(2)]
    tint: Vec4,
    #[uniform(2)]
    elite_offset: Vec3,
    #[uniform(2)]
    viewport: Vec4,
}
impl UiMaterial for Target {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path(
            AssetPath::from_path_buf(embedded_path!("target.wesl")).with_source("embedded"),
        )
    }
}

// A UI root, independent of the world camera's post-processing. Linking
// its lifetime to the picture also handles room changes during planning.
#[derive(Component)]
#[relationship(relationship_target = Highlight)]
struct HighlightOf(Entity);

#[derive(Component)]
#[relationship_target(relationship = HighlightOf, linked_spawn)]
struct Highlight(Vec<Entity>);

fn show_highlights(players: Query<&Sats>, active: Query<(), With<HighlightOf>>) -> bool {
    players.iter().any(Sats::planning) || !active.is_empty()
}

type TargetSprite<'a> = (
    Entity,
    Option<&'a Picture>,
    Option<&'a View>,
    Option<&'a TargetPart>,
    SpriteSource,
    &'a Anchor,
    &'a Visibility,
    Option<&'a Highlight>,
);

fn highlight(
    mut commands: Commands,
    players: Query<&Sats>,
    cameras: Query<(Entity, &Camera, &GlobalTransform, &PlayerView)>,
    pictures: Query<TargetSprite<'static>, Or<(With<Picture>, With<View>, With<TargetPart>)>>,
    images: Res<Assets<Image>>,
    flash: Res<Assets<FlashBlend>>,
    mut overlays: Query<
        (&ViewOf, &mut Node, &mut UiTransform, &MaterialNode<Target>),
        With<HighlightOf>,
    >,
    mut materials: ResMut<Assets<Target>>,
) {
    for (id, camera, view, actors) in &cameras {
        let scale = crate::hud::camera_scale(camera);
        let sats = players.get(actors.operator).ok().filter(|s| s.planning());
        let viewport = camera
            .physical_target_size()
            .unwrap_or(UVec2::ONE)
            .as_vec2();
        for (entity, picture, prop, part, art, anchor, visible, active) in &pictures {
            let active = active.and_then(|list| {
                list.0
                    .iter()
                    .copied()
                    .find(|&e| overlays.get(e).is_ok_and(|(v, ..)| v.0 == id))
            });
            let source = picture
                .map(|pic| pic.0)
                .or_else(|| part.map(|part| part.0))
                .or_else(|| prop.filter(|prop| !prop.shadow).map(|prop| prop.source));
            let Some(hover) = source
                .filter(|_| *visible != Visibility::Hidden)
                .and_then(|target| sats?.highlight(target))
            else {
                if let Some(active) = active {
                    commands.entity(active).despawn();
                }
                continue;
            };
            let (sprite, transform) = (art.sprite, art.transform);
            let Some(frame) = sprite.rect.or_else(|| {
                let image = images.get(&sprite.image)?;
                Some(Rect::from_corners(Vec2::ZERO, image.size_f32()))
            }) else {
                continue;
            };
            let size = sprite.custom_size.unwrap_or_else(|| frame.size());
            if size.min_element() <= 0. {
                continue;
            }
            let center = transform.transform_point((-anchor.as_vec() * size).extend(0.));
            let bounds =
                Rect::from_center_size(center.truncate(), size * transform.scale.truncate().abs());
            let project =
                |p: Vec2| camera.world_to_viewport(view, p.extend(transform.translation.z));
            let (Ok(a), Ok(b)) = (project(bounds.min), project(bounds.max)) else {
                continue;
            };
            let screen = Rect::from_corners(a / scale, b / scale);
            let logical = bounds.size() * TILE;
            let span = screen.size() * (Vec2::ONE + Vec2::splat(4.) / logical);
            let origin = screen.center() - span * 0.5;
            let node = Node {
                position_type: PositionType::Absolute,
                left: px(origin.x),
                top: px(origin.y),
                width: px(span.x),
                height: px(span.y),
                ..default()
            };
            let rotation = UiTransform::from_rotation(Rot2::radians(
                -transform.rotation.to_euler(EulerRot::ZYX).0,
            ));
            let mut sample = frame;
            if sprite.flip_x {
                std::mem::swap(&mut sample.min.x, &mut sample.max.x);
            }
            if sprite.flip_y {
                std::mem::swap(&mut sample.min.y, &mut sample.max.y);
            }
            let material = Target {
                image: sprite.image.clone(),
                frame: vec4(sample.min.x, sample.min.y, sample.max.x, sample.max.y),
                size: logical.extend(f32::from(hover)).extend(0.),
                tint: sprite.color.to_linear().to_vec4(),
                elite_offset: art.elite_offset(&flash),
                viewport: viewport.extend(0.).extend(0.),
            };
            if let Some(active) = active {
                if let Ok((_, mut layout, mut pose, handle)) = overlays.get_mut(active) {
                    layout.set_if_neq(node);
                    pose.set_if_neq(rotation);
                    if materials.get(&handle.0) != Some(&material) {
                        *materials.get_mut(&handle.0).unwrap() = material;
                    }
                }
            } else {
                commands.spawn((
                    HighlightOf(entity),
                    ViewOf(id),
                    UiTargetCamera(id),
                    GlobalZIndex(1),
                    node,
                    rotation,
                    MaterialNode(materials.add(material)),
                ));
            }
        }
    }
}
