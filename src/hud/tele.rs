//! The direction cue is fixed-size UI. The release effect stays in the
//! world at the original throw position while the object moves away.
use super::{HoverInfo, rect};
use crate::{
    client::{FlashFill, Projected, ViewOf},
    play::{TeleThrow, ThrowAim, throw_aim},
    room::{HudArt, REFERENCE_HZ, TILE},
    vector::Artwork,
};
use bevy::prelude::*;

#[derive(Component)]
struct PortMarker([Handle<FlashFill>; 3]);

#[derive(Component)]
pub struct ThrowArrow([Handle<Image>; 2]);

#[derive(Component)]
#[require(crate::client::ViewEffect)]
pub struct ThrowTrail {
    start: f64,
}

pub(super) fn install(app: &mut App) {
    app.add_systems(PostUpdate, (arrow, port_marker).in_set(Projected))
        .add_systems(FixedPostUpdate, release.run_if(on_message::<TeleThrow>))
        .add_systems(Update, animate.run_if(any_with_component::<ThrowTrail>));
}

pub(super) fn setup(
    commands: &mut Commands,
    camera: Entity,
    hud: &HudArt,
    assets: &Artwork,
    fills: &mut Assets<FlashFill>,
) {
    let [x, y, w, h] = hud.0["port"];
    // GUI.showPortCel selects the original three drawings without a glow.
    // Blend the translucent corners in display space like the title gradients.
    let markers = std::array::from_fn(|i| {
        fills.add(FlashFill {
            image: assets.load(format!("hud/port/{}", i + 1)),
            opacity: 1.,
        })
    });
    commands.spawn((
        ViewOf(camera),
        UiTargetCamera(camera),
        rect(x, y, w, h),
        LayoutConfig {
            use_rounding: false,
        },
        Visibility::Hidden,
        MaterialNode(markers[0].clone()),
        PortMarker(markers),
    ));
    let [x, y, w, h] = hud.0["throw_arrow"];
    let frames = std::array::from_fn(|i| assets.load(format!("hud/throw_arrow/{}", i + 1)));
    commands.spawn((
        ViewOf(camera),
        UiTargetCamera(camera),
        rect(x, y, w, h),
        Visibility::Hidden,
        ImageNode {
            image_mode: bevy::ui::widget::NodeImageMode::Stretch,
            ..ImageNode::new(frames[0].clone())
        },
        ThrowArrow(frames),
    ));
}

fn project(info: &HoverInfo, view: &ViewOf) -> Option<(Vec2, ThrowAim)> {
    let (viewer, camera, transform) = info.viewer(view)?;
    let entity = viewer.focus.carried?;
    let mass = viewer.focus.carried_mass;
    // GUI.tharrow omits loads up to five kilograms.
    if mass <= 0.1 {
        return None;
    }
    let center = if let Ok((_, position)) = info.drops.get(entity) {
        position.0
    } else {
        let body = info.props.get(entity).ok()?;
        body.pose(&info.room.objects[body.prop.0])?.center
    };
    let aim = throw_aim(viewer.actor, viewer.stats, &info.room, center, mass)?;
    let point = camera
        .world_to_viewport(transform, (center + info.motion_offset(entity)).extend(0.))
        .ok()?;
    Some((point / super::camera_scale(camera), aim))
}

fn port_marker(
    info: HoverInfo,
    mut widgets: Query<(
        &ViewOf,
        &PortMarker,
        &mut Visibility,
        &mut UiTransform,
        &mut MaterialNode<FlashFill>,
    )>,
) {
    for (view, frames, mut vis, mut transform, mut image) in &mut widgets {
        let projected = info.viewer(view).and_then(|(player, camera, tr)| {
            let (origin, state) = player.stats.spells.port_marker?;
            let pos = camera.world_to_viewport(tr, origin.extend(0.)).ok()?;
            Some((
                port_transform(
                    pos,
                    super::camera_scale(camera),
                    camera.target_scaling_factor().unwrap_or(1.),
                ),
                state,
            ))
        });
        let Some((placement, state)) = projected else {
            vis.set_if_neq(Visibility::Hidden);
            continue;
        };
        vis.set_if_neq(Visibility::Inherited);
        // Camera.setKoord follows the projected center. Keep the marker at
        // least native size in compact windows, and follow the HUD above HD.
        transform.set_if_neq(placement);
        if image.0 != frames.0[state] {
            image.0.clone_from(&frames.0[state]);
        }
    }
}

fn port_transform(center: Vec2, ui_scale: f32, dpi: f32) -> UiTransform {
    // The 1.04 paths sit at ±35, with a one-pixel stroke. Align the two
    // outer edges to device pixels to avoid splitting it across dim rows.
    let width = (71. * ui_scale.max(1.) * dpi).round();
    let half = Vec2::splat(width * 0.5);
    let pos = ((center * dpi - half).round() + half) / (dpi * ui_scale);
    UiTransform {
        translation: Val2::px(pos.x, pos.y),
        scale: Vec2::splat(width / (71. * dpi * ui_scale)),
        ..default()
    }
}

#[test]
fn port_marker_keeps_the_stage_size_and_projected_center() {
    let center = vec2(138.5, 72.25);
    let canvas = Vec2::splat(74.);
    for (ui_scale, dpi) in [(0.625, 1.), (0.75, 1.), (1., 1.), (4. / 3., 1.), (1., 1.5)] {
        let layout_size = canvas * ui_scale;
        let transform = port_transform(center, ui_scale, dpi).compute_affine(
            ui_scale,
            layout_size,
            vec2(960., 540.),
            Default::default(),
            Default::default(),
        );
        assert!((transform.translation - center).abs().max_element() * dpi <= 0.5001);
        let half = transform.transform_vector2(layout_size * (35.5 / 74.));
        for edge in [transform.translation - half, transform.translation + half] {
            let pixel = edge * dpi;
            assert!((pixel - pixel.round()).abs().max_element() < 0.0001);
        }
        assert!((half * 2. - 71. * ui_scale.max(1.)).abs().max_element() * dpi <= 0.5001);
    }
}

fn arrow(
    info: HoverInfo,
    mut widgets: Query<(
        &ViewOf,
        &ThrowArrow,
        &mut Visibility,
        &mut UiTransform,
        &mut ImageNode,
    )>,
) {
    for (view, frames, mut visibility, mut transform, mut image) in &mut widgets {
        let Some((point, aim)) = project(&info, view) else {
            visibility.set_if_neq(Visibility::Hidden);
            continue;
        };
        visibility.set_if_neq(Visibility::Inherited);
        transform.set_if_neq(UiTransform {
            translation: Val2::px(point.x, point.y),
            rotation: Rot2::radians(-aim.direction.to_angle()),
            ..default()
        });
        let frame = &frames.0[usize::from(aim.ratio < 0.99)];
        if image.image != *frame {
            image.image.clone_from(frame);
        }
        if image.color.alpha() != aim.ratio {
            image.color.set_alpha(aim.ratio);
        }
    }
}

fn release(
    mut commands: Commands,
    mut events: MessageReader<TeleThrow>,
    clock: Res<Time<Fixed>>,
    hud: Res<HudArt>,
) {
    let [_, _, w, h] = hud.0["throw"];
    for event in events.read() {
        commands.spawn((
            ThrowTrail {
                start: clock.elapsed_secs_f64(),
            },
            Sprite {
                custom_size: Some(vec2(w, h) / TILE),
                ..default()
            },
            Transform::from_translation(event.center.extend(4.7))
                .with_rotation(Quat::from_rotation_z(event.velocity.to_angle())),
        ));
    }
}

fn animate(
    mut commands: Commands,
    clock: Res<Time<Fixed>>,
    assets: Res<Artwork>,
    mut frames: Local<Option<[Handle<Image>; 5]>>,
    mut trails: Query<(Entity, &ThrowTrail, &mut Sprite)>,
) {
    // visualThrow already animates its own displacement, scale and opacity.
    let frames = frames
        .get_or_insert_with(|| std::array::from_fn(|i| assets.load(format!("fx/throw/{}", i + 1))));
    for (entity, trail, mut sprite) in &mut trails {
        let frame = ((clock.elapsed_secs_f64() - trail.start) * f64::from(REFERENCE_HZ)) as usize;
        if let Some(image) = frames.get(frame) {
            if sprite.image != *image {
                sprite.image.clone_from(image);
            }
        } else {
            commands.entity(entity).despawn();
        }
    }
}
