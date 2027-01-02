//! Live dots belong to this window's map, not the cached floor texture.
use super::*;
use crate::hud::PartyMarkers;
use bevy::color::Mix;

#[derive(Component)]
pub(in crate::pip) struct Dot;

pub(in crate::pip) fn show(
    mut commands: Commands,
    menu: Res<Menu>,
    surface: surface::Surface,
    party: Res<PartyMarkers>,
    (room, journey, data): (Res<Room>, Res<Journey>, Res<PipData>),
    time: Res<Time<Real>>,
    visions: Query<&Vision>,
    panels: Query<(Entity, Option<&Terrain>), Or<(With<view::Screen>, With<Terrain>)>>,
    mut dots: Query<(Entity, &mut Node, &mut BackgroundColor), With<Dot>>,
) {
    if !menu.open
        || !menu.showing(Section::Journal)
        || !matches!(menu.journal.tab, journal::Tab::World | journal::Tab::Local)
    {
        return;
    }
    let Some((panel, terrain)) = panels
        .iter()
        .find(|(id, tile)| tile.is_some() == menu.local_map() && surface.owns(&menu, *id))
    else {
        return;
    };
    let members = party.0.iter().filter(|p| p.id != menu.owner);
    let mut existing = dots.iter_mut().filter(|(id, ..)| surface.owns(&menu, *id));
    let flash = 0.32 * (1. + (time.elapsed_secs() * std::f32::consts::TAU).cos());
    let mut dot = |at: Vec2, color: Color| {
        let mut node = menu.stage.rect([-3.5, -3.5, 7., 7.], at);
        node.border = UiRect::all(px(menu.stage.unit));
        let fill = BackgroundColor(color.mix(&Color::WHITE, flash));
        if let Some((_, mut bounds, mut tint)) = existing.next() {
            bounds.set_if_neq(node);
            tint.set_if_neq(fill);
        } else {
            commands.spawn((
                Dot,
                ChildOf(panel),
                node,
                fill,
                BorderColor::all(Color::BLACK),
            ));
        }
    };
    if let Some(terrain) = terrain {
        let Some(vision) = menu.actor(visions) else {
            return;
        };
        for member in members.filter(|p| p.region == room.region) {
            let source = if member.at == journey.scene.at {
                &*room
            } else if let Some(other) = journey.land.region.rooms.get(&member.at) {
                other
            } else {
                continue;
            };
            if !allowed(source, member.at) || !source.contains_point(member.center) {
                continue;
            }
            let x = member.center.x as usize;
            let y = (source.rows - 1) as usize - member.center.y as usize;
            if vision.map_light(&journey, member.at, source.columns as usize, x, y) > 0 {
                let at = terrain.point(member.at, source, member.center);
                dot(at * menu.journal.map.scale(), member.color);
            }
        }
    } else {
        // Only use discovered pins. Leave the current location's gold underline clear.
        for row in &menu.journal.rows {
            let journal::Body::Land {
                index,
                area: [x, y, w, _],
                ..
            } = row.body
            else {
                continue;
            };
            let id = &data.destinations[index].id;
            let here = members
                .clone()
                .filter(|p| journey.at_destination(id, &p.region));
            for (i, member) in here.enumerate() {
                let inset = Vec2::splat(5.) + vec2((i % 6) as f32, (i / 6) as f32) * 6.5;
                dot(vec2(x, y) + inset * (w / 42.), member.color);
            }
        }
    }
    for (unused, ..) in existing {
        commands.entity(unused).despawn();
    }
}
