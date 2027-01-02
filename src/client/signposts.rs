//! Passage guides use room coordinates, never the camera's visible edges.
use super::{PlayerView, ViewOf};
use crate::{
    hud::Sightline,
    motor::{CROUCH_RATIO, Player},
    play::{Boundary, Journey},
    room::{Room, TILE},
};
use bevy::prelude::*;

pub(super) struct Signposts;
impl Plugin for Signposts {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, draw).add_systems(
            PostUpdate,
            fade.in_set(super::Projected)
                .after(crate::hud::project_sightline),
        );
    }
}

#[derive(Component)]
struct Marker;

// One marker per contiguous passable opening, including authored entrances.
fn openings(room: &Room, journey: &Journey, actor: &Player, mut mark: impl FnMut(Vec2, Vec2)) {
    if room.open_sky || room.trial.is_some() || journey.room_locked() || actor.fetter.is_some() {
        return;
    }
    let size = actor.standing_size(room) * vec2(1., CROUCH_RATIO);
    let [x, y, z] = journey.scene.at;
    for dir in [Vec2::X, Vec2::NEG_X, Vec2::Y, Vec2::NEG_Y] {
        if !journey
            .land
            .region
            .rooms
            .contains_key(&[x + dir.x as i32, y - dir.y as i32, z])
        {
            continue;
        }
        let side = dir.x != 0.;
        // Probe the middle of both even and odd width shafts. A 50px-wide
        // player fits a two-tile gap only between its two tile centres.
        let count = if side {
            room.rows
        } else {
            room.columns * 2 - 1
        };
        let edge = vec2(room.columns as f32, room.rows as f32) * dir.max(Vec2::ZERO);
        let mut first = None;
        for i in 0..=count {
            let feet = if side {
                edge + vec2(-dir.x * size.x * 0.5, i as f32)
            } else {
                edge + vec2((i + 1) as f32 * 0.5, -size.y * dir.y.max(0.))
            };
            if i < count
                && room.clear_for(feet, size)
                && matches!(
                    journey.boundary(room, feet, size, dir),
                    Some(Boundary::Passage(..))
                )
            {
                first.get_or_insert(i);
            } else if let Some(start) = first.take() {
                let offset = if side {
                    Vec2::Y * (start as f32 + if i - start == 1 { 0.5 } else { 1. })
                } else {
                    Vec2::X * ((start + i + 1) as f32 * 0.25)
                };
                mark(edge + offset, dir);
            }
        }
    }
}

fn fade(
    cameras: Query<(&Camera, &GlobalTransform, &Sightline), With<Camera2d>>,
    mut markers: Query<(&ViewOf, &GlobalTransform, &Visibility, &mut Sprite), With<Marker>>,
) {
    for (owner, pose, visible, mut sprite) in &mut markers {
        if *visible == Visibility::Hidden {
            continue;
        }
        let Ok((camera, view, sight)) = cameras.get(owner.0) else {
            continue;
        };
        let screen = |x, y| {
            camera
                .world_to_viewport(view, pose.transform_point(vec3(x / TILE, y / TILE, 0.)))
                .ok()
                .map(|p| p / crate::hud::camera_scale(camera))
        };
        // The pivot is on the boundary. The visible arrows are all inside it.
        if let (Some(a), Some(b)) = (screen(-27., -11.), screen(0., 11.)) {
            let alpha = sight.opacity(
                Rect::from_corners(a.min(b) - Vec2::splat(12.), a.max(b) + Vec2::splat(12.)),
                sprite.color.alpha(),
            );
            if sprite.color.alpha() != alpha {
                sprite.color.set_alpha(alpha);
            }
        }
    }
}

fn draw(
    mut commands: Commands,
    room: Res<Room>,
    journey: Res<Journey>,
    cameras: Query<(Entity, &PlayerView)>,
    players: Query<&Player>,
    server: Res<crate::vector::Artwork>,
    mut markers: Query<(&ViewOf, &mut Transform, &mut Visibility, &mut Sprite), With<Marker>>,
) {
    let tint = journey.tint().to_srgba();
    let color = Color::srgb(tint.red * 0.9, tint.green * 0.9, tint.blue * 0.9);
    for (camera, view) in &cameras {
        let mut pool = markers.iter_mut().filter(|(owner, ..)| owner.0 == camera);
        if let Ok(actor) = players.get(view.owner) {
            openings(&room, &journey, actor, |at, dir| {
                let pose = Transform::from_translation(at.extend(super::PASSAGE_Z))
                    .with_rotation(Quat::from_rotation_z(dir.to_angle()));
                if let Some((_, mut transform, mut visibility, mut sprite)) = pool.next() {
                    let next = color.with_alpha(sprite.color.alpha());
                    if sprite.color != next {
                        sprite.color = next;
                    }
                    transform.set_if_neq(pose);
                    visibility.set_if_neq(Visibility::Inherited);
                } else {
                    commands.spawn((
                        Marker,
                        ViewOf(camera),
                        Sprite {
                            color,
                            custom_size: Some(vec2(54., 22.) / TILE),
                            ..Sprite::from_image(server.load("hud/signpost/1"))
                        },
                        pose,
                    ));
                }
            });
        }
        for (_, _, mut visibility, _) in pool {
            visibility.set_if_neq(Visibility::Hidden);
        }
    }
}

#[test]
fn vertical_passage_signs_use_each_viewers_body_width() {
    let mut room = crate::creature::tests::arena();
    room.player.width = 50. / TILE;
    for (i, tile) in room.tiles.iter_mut().enumerate() {
        tile.solid = !(3..5).contains(&(i % room.columns as usize));
    }
    let mut journey = Journey::default();
    for y in [-1, 1] {
        journey.land.region.rooms.insert([0, y, 0], room.clone());
    }
    let mut exits = Vec::new();
    let actor = Player::new(Vec2::ZERO);
    openings(&room, &journey, &actor, |p, d| exits.push((p, d)));
    assert_eq!(
        exits,
        [
            (vec2(4., room.rows as f32), Vec2::Y),
            (vec2(4., 0.), Vec2::NEG_Y)
        ]
    );
    // Closing one column leaves a shaft only the rat can enter.
    for (i, tile) in room.tiles.iter_mut().enumerate() {
        tile.solid = i % room.columns as usize != 3;
    }
    let mut rat = actor.clone();
    rat.reshape(Vec2::ZERO, true);
    exits.clear();
    openings(&room, &journey, &rat, |p, d| exits.push((p, d)));
    assert_eq!(
        exits,
        [
            (vec2(3.5, room.rows as f32), Vec2::Y),
            (vec2(3.5, 0.), Vec2::NEG_Y)
        ]
    );
    openings(&room, &journey, &actor, |_, _| panic!("rat-only shaft"));
}

#[test]
fn signs_follow_the_actual_passage_and_ignore_ordinary_battle() {
    let mut room = crate::creature::tests::arena();
    room.tiles.fill(default());
    let mut journey = Journey::default();
    journey.land.region.rooms.insert([1, 0, 0], room.clone());
    journey.scene.engage(crate::play::PlayerId::HOST, None);
    let mut exits = Vec::new();
    let actor = Player::new(Vec2::ZERO);
    openings(&room, &journey, &actor, |p, d| exits.push((p, d)));
    assert_eq!(exits, [(vec2(room.columns as f32, 1.), Vec2::X)]);
    room.open_sky = true;
    openings(&room, &journey, &actor, |_, _| panic!("script-only exit"));
    room.open_sky = false;
    for tile in &mut journey.land.region.rooms.get_mut(&[1, 0, 0]).unwrap().tiles {
        tile.solid = true;
    }
    openings(&room, &journey, &actor, |_, _| panic!("sealed exit"));
}
