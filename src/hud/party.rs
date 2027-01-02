//! World markers and the PipBuck map share one roster per display frame.
use super::*;
use bevy::{
    asset::RenderAssetUsages,
    image::{ImageSampler, ToExtents},
    render::render_resource::{TextureDimension, TextureFormat},
};

#[derive(Resource, Default)]
pub(crate) struct PartyMarkers(pub Vec<PartyMarker>);

pub(crate) struct PartyMarker {
    pub id: PlayerId,
    pub region: String,
    pub at: crate::room::RoomKey,
    pub center: Vec2,
    pub color: Color,
}

impl PartyMarkers {
    pub(crate) fn refresh(&mut self, sim: &World) {
        self.0.clear();
        crate::play::coop::party_members(sim, |id, player, stats, room, at| {
            let [_, r, g, b] = stats.appearance.colors[1].to_be_bytes();
            self.0.push(PartyMarker {
                id,
                region: room.region.clone(),
                at,
                center: player.center(room),
                color: Color::srgb_u8(r, g, b),
            });
        });
        self.0.sort_unstable_by_key(|p| p.id);
    }
}

pub(crate) fn install(app: &mut App) {
    vitals::install_party(app);
    app.add_systems(
        PostUpdate,
        draw.in_set(crate::client::Projected)
            .after(project_sightline),
    );
}

impl PartyMarker {
    pub(crate) fn room<'a>(&self, here: &'a Room, journey: &'a Journey) -> Option<&'a Room> {
        if self.region != here.region {
            None
        } else if self.at == journey.scene.at {
            Some(here)
        } else {
            journey.land.region.rooms.get(&self.at)
        }
    }

    fn position(&self, here: &Room, journey: &Journey) -> Option<Vec2> {
        let other = self.room(here, journey)?;
        let at = journey.scene.at;
        if self.at == at {
            return Some(self.center);
        }
        // Trial and interior coordinates identify rooms, not compass bearings.
        if at[2] != 0 || self.at[2] != 0 || here.trial.is_some() || other.trial.is_some() {
            return None;
        }
        let dx = self.at[0] - at[0];
        let dy = at[1] - self.at[1];
        let width = if dx < 0 { other.columns } else { here.columns };
        let height = if dy < 0 { other.rows } else { here.rows };
        Some(self.center + ivec2(dx * width, dy * height).as_vec2())
    }
}

#[derive(Component)]
struct Arrow;

fn draw(
    mut commands: Commands,
    party: Res<PartyMarkers>,
    room: Res<Room>,
    journey: Res<Journey>,
    hud: PipDisplay,
    cameras: Query<(Entity, &PlayerView, &Camera, &GlobalTransform, &Sightline)>,
    actors: Query<(&PlayerId, &Vitals, &Player)>,
    mut arrows: Query<(&mut UiTransform, &mut ImageNode, &mut Visibility), With<Arrow>>,
    mut icons: Local<[Option<Handle<Image>>; 4]>,
    mut images: ResMut<Assets<Image>>,
) {
    let Ok((camera_id, view, camera, transform, sight)) = cameras.single() else {
        return;
    };
    let mut pool = arrows.iter_mut();
    let observed = actors
        .get(view.owner)
        .ok()
        .filter(|(_, stats, _)| hud.visible(view.seat, stats));
    // Convert one source pixel to HUD units at the current world zoom.
    let zoom = camera.clip_from_view().x_axis.x * sight.screen.x * 0.5 / crate::room::TILE;
    for member in &party.0 {
        let Some((&id, _, player)) = observed else {
            break;
        };
        if member.id == view.seat || member.id == id {
            continue;
        }
        let Some(at) = member.position(&room, &journey) else {
            continue;
        };
        let Some(ndc) = camera.world_to_ndc(transform, at.extend(0.)) else {
            continue;
        };
        let Some((point, rotation)) = edge(
            sight.screen,
            ndc.truncate(),
            member.at == journey.scene.at,
            zoom,
        ) else {
            continue;
        };
        let rooms = at.distance(player.center(&room)) / room.columns.max(room.rows) as f32;
        let far = ((rooms - 0.5) / 2.5).clamp(0., 1.);
        let scale = zoom * (1. - 0.75 * far);
        let pose = UiTransform {
            translation: Val2::px(point.x, point.y),
            rotation,
            scale: Vec2::splat(scale),
        };
        let hovered = sight
            .cursor
            .is_some_and(|p| inset(rotation.inverse() * (p - point) / scale) >= 0.);
        let alpha = if hovered { 0.2 } else { 1. - 0.67 * far };
        // Keep a one-pixel outline even when the arrow shrinks to a quarter.
        let size = (scale * 4.).round().clamp(1., 4.) as usize;
        let icon = icons[size - 1].get_or_insert_with(|| images.add(triangle(size)));
        if let Some((mut position, mut image, mut visibility)) = pool.next() {
            position.set_if_neq(pose);
            let color = member
                .color
                .with_alpha(image.color.alpha().move_towards(alpha, sight.step));
            if image.color != color {
                image.color = color;
            }
            if image.image != *icon {
                image.image = icon.clone();
            }
            visibility.set_if_neq(Visibility::Inherited);
        } else {
            spawn_readout(
                &mut commands,
                camera_id,
                (
                    Arrow,
                    pose,
                    rect(-10., -6., 20., 12.),
                    ImageNode {
                        color: member.color.with_alpha(alpha),
                        ..ImageNode::new(icon.clone())
                    },
                ),
            );
        }
    }
    for (_, _, mut visibility) in pool {
        visibility.set_if_neq(Visibility::Hidden);
    }
}

fn edge(screen: Vec2, ndc: Vec2, same_room: bool, zoom: f32) -> Option<(Vec2, Rot2)> {
    if same_room && ndc.abs().max_element() <= 1. {
        return None;
    }
    let half = screen * 0.5;
    let ray = ndc * vec2(half.x, -half.y);
    let margin = 2. + 10. * zoom;
    if half.min_element() <= margin || ray == Vec2::ZERO {
        return None;
    }
    let p = half + ray * ((half - margin) / ray.abs()).min_element();
    Some((p, Rot2::radians(ray.to_angle())))
}

// Signed inset of a 20 by 12 triangle pointing right, shared by drawing and hover.
fn inset(p: Vec2) -> f32 {
    (p.x + 10.).min((10. - p.x) * 0.3 - p.y.abs())
}

fn triangle(size: usize) -> Image {
    let (w, h) = (5 * size, 3 * size);
    let scale = size as f32 / 4.;
    let mut pixels = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let p = vec2(x as f32 + 0.5, y as f32 + 0.5) / scale - vec2(10., 6.);
            let d = inset(p) * scale;
            // The passage sign has a solid hairline and a 20/255 fill.
            let alpha = 255. * (d + 0.5).clamp(0., 1.) - 235. * (d - 0.5).clamp(0., 1.);
            pixels.extend([255, 255, 255, alpha.round() as u8]);
        }
    }
    let mut image = Image::new(
        UVec2::new(w as u32, h as u32).to_extents(),
        TextureDimension::D2,
        pixels,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::linear();
    image
}

#[test]
fn offscreen_ally_points_up_even_if_the_next_room_would_fit_in_the_border() {
    let here = Room::test_grid(48, 24);
    let mut map = Journey::default();
    let mut ally = PartyMarker {
        id: PlayerId(1),
        region: here.region.clone(),
        at: [0, -1, 0],
        center: vec2(24., 2.),
        color: Color::WHITE,
    };
    map.land
        .region
        .rooms
        .insert(ally.at, Room::test_grid(48, 24));
    let position = ally.position(&here, &map).unwrap();
    let ndc = (position - vec2(24., 12.)) / vec2(32., 18.);
    let viewport = vec2(1280., 720.);
    assert!(edge(viewport, ndc, true, 1.).is_none());
    let (point, rotation) = edge(viewport, ndc, false, 1.).unwrap();
    assert_eq!(point, vec2(640., 12.));
    assert!(inset(rotation.inverse() * vec2(0., -7.)) > 0.);
    assert!(inset(rotation.inverse() * vec2(4., -7.)) < 0.);
    ally.region.push_str("_other");
    assert!(ally.position(&here, &map).is_none());
}
