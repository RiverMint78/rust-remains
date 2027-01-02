//! PipPageInfo map navigation in logical (unscaled) panel pixels.
use super::*;

#[cfg(feature = "coop")]
pub(super) mod party;

pub(super) struct Viewport {
    zoom: i8,
    pan: Vec2,
    drag: Option<Vec2>,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            zoom: 2,
            pan: Vec2::ZERO,
            drag: None,
        }
    }
}

impl Viewport {
    fn scale(&self) -> f32 {
        f32::from(self.zoom)
    }

    // Anchor the same map cell under the pointer across zoom changes.
    fn zoom_at(&mut self, steps: i8, anchor: Vec2) {
        let previous = self.scale();
        self.zoom = (self.zoom + steps).clamp(1, 6);
        self.pan = anchor + (self.pan - anchor) * (self.scale() / previous);
    }

    pub(super) fn motion(&mut self, point: Vec2) {
        if let Some(previous) = self.drag.as_mut().map(|p| std::mem::replace(p, point)) {
            self.pan += point - previous;
        }
    }
}

use crate::{
    play::{Prop, vision::Vision},
    room::{Kind as ObjectKind, RoomKey, Tile},
};
use avian2d::prelude::Position;
use bevy::{
    asset::RenderAssetUsages,
    image::ImageSampler,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};

pub(super) const BUTTONS: [&str; 3] = ["map_in", "map_out", "map_center"];

#[derive(Component)]
pub(super) struct Button {
    pub key: &'static str,
    pub hovered: bool,
}

#[derive(Component)]
pub(super) struct Panel;

#[derive(Component)]
pub(super) struct Terrain {
    player: Vec2,
    size: Vec2,
    min: IVec2,
    cell: IVec2,
}

impl Terrain {
    fn origin(&self, [x, y, _]: RoomKey) -> IVec2 {
        (ivec2(x, y) - self.min) * self.cell
    }

    fn point(&self, at: RoomKey, room: &Room, center: Vec2) -> Vec2 {
        self.origin(at).as_vec2() + vec2(center.x, room.rows as f32 - center.y)
    }
}

#[derive(Component, Clone, Copy)]
pub(super) enum Animation {
    Player,
    Destination,
}

fn area(data: &PipData) -> Rect {
    let [x, y, w, h] = data.layout["map_local"];
    Rect::new(x, y, x + w, y + h)
}

pub(super) fn allowed(room: &Room, at: RoomKey) -> bool {
    !room.sight.map_off && room.trial.is_none() && at[2] == 0
}

impl Menu {
    pub(crate) fn local_map(&self) -> bool {
        self.open && self.showing(Section::Journal) && self.journal.tab == journal::Tab::Local
    }

    pub(super) fn map_wheel(&mut self, data: &PipData, dy: f32) -> bool {
        let panel = area(data);
        if self.local_map()
            && let Some(at) = self.cursor.filter(|p| panel.contains(*p))
        {
            self.journal
                .map
                .zoom_at(dy.signum() as i8, at - panel.center());
            return true;
        }
        false
    }

    pub(super) fn map_drag(&mut self, data: &PipData, down: bool) -> bool {
        if !down {
            return self.journal.map.drag.take().is_some();
        }
        if !self.local_map() {
            return false;
        }
        self.journal.map.drag = self.cursor.filter(|p| area(data).contains(*p));
        self.journal.map.drag.is_some()
    }
}

impl Viewport {
    pub(super) fn release(&mut self) {
        self.drag = None;
    }

    pub(super) fn button(&mut self, key: &str) {
        match key {
            "map_in" => self.zoom_at(1, Vec2::ZERO),
            "map_out" => self.zoom_at(-1, Vec2::ZERO),
            "map_center" => self.pan = Vec2::ZERO,
            _ => {}
        }
    }
}

// Location.drawMap, in order of decreasing priority. The room stores
// bottom-up physics cells while the exploration field is top-down.
fn tint(t: Tile) -> u32 {
    if t.solid {
        if t.door.is_some() {
            6525188
        } else if t.hp <= 0. {
            16777215
        } else if t.hp < 100. {
            104794
        } else {
            65433
        }
    } else if t.ladder != 0 {
        6710886
    } else if t.shelf || t.slope != 0 {
        8079407
    } else if t.water {
        26367
    } else {
        13091
    }
}

fn overlay(obj: &crate::room::Object) -> Option<u32> {
    match obj.kind {
        // Location.drawMap marks an active loot interaction. An information
        // terminal has one until read, a control terminal never does.
        ObjectKind::Container | ObjectKind::Terminal
            if obj.enabled && obj.interactive && !obj.broken && obj.has_loot() =>
        {
            Some(0xffcc00)
        }
        ObjectKind::Trial => Some(16711799),
        ObjectKind::Checkpoint => Some(16711935),
        ObjectKind::Npc if obj.enabled => Some(5570815),
        _ => None,
    }
}

struct Floor {
    pixels: Vec<u8>,
    stride: usize,
}

impl Floor {
    fn paint(
        &mut self,
        room: &Room,
        at: RoomKey,
        origin: IVec2,
        vision: &Vision,
        journey: &Journey,
        positions: &std::collections::HashMap<usize, Vec2>,
    ) {
        let offset =
            |x: i32, y: i32| ((origin.y + y) as usize * self.stride + (origin.x + x) as usize) * 4;
        for y in 0..room.rows {
            for x in 0..room.columns {
                let alpha =
                    vision.map_light(journey, at, room.columns as usize, x as usize, y as usize);
                if alpha == 0 {
                    continue;
                }
                let i = offset(x, y);
                let [_, r, g, b] = tint(room.tile(x, room.rows - 1 - y)).to_be_bytes();
                self.pixels[i..i + 4].copy_from_slice(&[r, g, b, alpha]);
            }
        }
        for (index, object) in room.objects.iter().enumerate() {
            let Some(color) = overlay(object) else {
                continue;
            };
            let center = positions
                .get(&index)
                .copied()
                .unwrap_or_else(|| object.center.into());
            let half = Vec2::from(object.size) * 0.5;
            let p = vec2(center.x, room.rows as f32 - center.y);
            let lo = (p - half + vec2(0.5, 0.4))
                .floor()
                .as_ivec2()
                .max(IVec2::ZERO);
            let hi = (p + half - Vec2::splat(0.5))
                .floor()
                .as_ivec2()
                .min(ivec2(room.columns - 1, room.rows - 1));
            for y in lo.y..=hi.y {
                for x in lo.x..=hi.x {
                    let i = offset(x, y);
                    // BitmapData.setPixel changes RGB only. Unseen loot
                    // remains transparent even when we know its position.
                    self.pixels[i..i + 3].copy_from_slice(&color.to_be_bytes()[1..]);
                }
            }
        }
    }
}

pub(super) fn populate(
    mut commands: Commands,
    panels: Query<Entity, Added<Panel>>,
    m: Res<Menu>,
    surface: surface::Surface,
    (room, journey): (Res<Room>, Res<Journey>),
    players: Query<(&Player, &Vision)>,
    props: Query<(&Prop, &Position)>,
    art: Res<crate::vector::Artwork>,
    mut images: ResMut<Assets<Image>>,
) {
    let panel = if m.camera.is_some() {
        panels.iter().find(|&id| surface.owns(&m, id))
    } else {
        panels.single().ok()
    };
    let Some(panel) = panel else { return };
    let Some((player, vision)) = m.actor(players) else {
        return;
    };
    let rooms = || {
        std::iter::once((journey.scene.at, room.as_ref()))
            .chain(journey.land.region.rooms.iter().map(|(at, r)| (*at, r)))
            .filter(|(at, r)| at[2] == 0 && r.trial.is_none())
    };
    let [x, y, _] = journey.scene.at;
    let mut min = ivec2(x, y);
    let mut max = min;
    let mut cell = IVec2::ZERO;
    for ([x, y, _], r) in rooms() {
        min = min.min(ivec2(x, y));
        max = max.max(ivec2(x, y));
        cell = cell.max(ivec2(r.columns, r.rows));
    }
    let size = (max - min + IVec2::ONE) * cell;
    let mut floor = Floor {
        pixels: vec![0; size.x as usize * size.y as usize * 4],
        stride: size.x as usize,
    };
    let live = props.iter().map(|(p, v)| (p.0, v.0)).collect();
    let resting = std::collections::HashMap::new();
    let mut terrain = Terrain {
        player: Vec2::ZERO,
        size: size.as_vec2(),
        min,
        cell,
    };
    terrain.player = terrain.point(journey.scene.at, &room, player.center(&room));
    for (at, r) in rooms() {
        let positions = if at == journey.scene.at {
            &live
        } else {
            &resting
        };
        floor.paint(r, at, terrain.origin(at), vision, &journey, positions);
    }
    let mut texture = Image::new(
        Extent3d {
            width: size.x as u32,
            height: size.y as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        floor.pixels,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    texture.sampler = ImageSampler::nearest();
    commands.entity(panel).with_children(|parent| {
        parent.spawn((
            terrain,
            ImageNode {
                image_mode: bevy::ui::widget::NodeImageMode::Stretch,
                ..ImageNode::new(images.add(texture))
            },
        ));
        parent.spawn((
            Animation::Player,
            ImageNode {
                image_mode: bevy::ui::widget::NodeImageMode::Stretch,
                ..ImageNode::new(art.load("pip/map_player"))
            },
        ));
    });
}

pub(super) fn position(
    m: Res<Menu>,
    surface: surface::Surface,
    data: Res<PipData>,
    time: Res<Time<Real>>,
    mut tiles: Query<(Entity, &Terrain, &mut Node), Without<Animation>>,
    mut icons: Query<(Entity, &Animation, &mut Node, &mut ImageNode)>,
    mut buttons: Query<(Entity, &mut Button, &mut ImageNode), Without<Animation>>,
    art: Res<crate::vector::Artwork>,
) {
    if !m.open || !m.showing(Section::Journal) {
        return;
    }
    let panel = area(&data);
    let map = &m.journal.map;
    let center = panel.size() * 0.5 + map.pan;
    // Replacing the map panel would also rasterize the whole floor again.
    for (id, mut button, mut image) in &mut buttons {
        if !surface.owns(&m, id) {
            continue;
        }
        let hovered = m.hover == Target::MapButton(button.key);
        if hovered != button.hovered {
            button.hovered = hovered;
            let suffix = if hovered { "_over" } else { "" };
            image.image = art.load(format!("pip/{}{suffix}", button.key));
        }
    }
    for (id, tile, mut node) in &mut tiles {
        if !surface.owns(&m, id) {
            continue;
        }
        let size = tile.size * map.scale();
        node.set_if_neq(
            m.stage
                .rect([0., 0., size.x, size.y], center - tile.player * map.scale()),
        );
    }
    let tick = (time.elapsed_secs_f64() * f64::from(crate::room::REFERENCE_HZ)) as usize;
    for (id, icon, mut node, mut image) in &mut icons {
        if !surface.owns(&m, id) {
            continue;
        }
        let (frame, size) = match icon {
            Animation::Destination => (tick % 40, 120.),
            Animation::Player => {
                node.set_if_neq(m.stage.rect([-100., -100., 200., 200.], center));
                (tick % 30, 200.)
            }
        };
        let min = vec2((frame % 2) as f32, (frame / 2) as f32) * size;
        let next = Some(Rect::from_corners(min, min + Vec2::splat(size)));
        if image.rect != next {
            image.rect = next;
        }
    }
}

#[test]
fn map_zoom_anchors_the_pointer_and_clamps_to_six() {
    let mut view = Viewport::default();
    let point = vec2(-132., 57.);
    view.pan = vec2(53., 22.);
    let initial = (point - view.pan) / view.scale();
    for _ in 0..10 {
        view.zoom_at(1, point);
    }
    assert_eq!(view.zoom, 6);
    assert!(((point - view.pan) / view.scale() - initial).length() < 0.001);
    view.button("map_center");
    assert_eq!(view.pan, Vec2::ZERO);

    let mut menu = Menu::default();
    menu.journal.map.drag = Some(point);
    scroll::cancel(&mut menu);
    menu.journal.map.motion(Vec2::ZERO);
    assert_eq!(menu.journal.map.pan, Vec2::ZERO);
}
