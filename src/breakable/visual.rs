//! Contact effects, surface damage and debris. No simulation state lives here.
use super::*;
use crate::{
    client::RoomArt,
    content::{
        RoomImages,
        terrain::{SHADOW_OFFSET, SHADOW_RADIUS, shadow},
    },
    play::{Journey, RoomVisit, clear_room_messages},
    room::{REFERENCE_HZ, TILE},
};
use bevy::{
    asset::RenderAssetUsages,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};

const CELL: i32 = TILE as i32;
const DECAL: i32 = 2 * CELL;

#[derive(Message, Clone)]
pub(crate) struct Impact {
    pub(super) decal: u8,
    pub(super) ratio: f32,
    pub(super) soft: bool,
    pub(super) room: String,
    pub(super) retired: bool,
    pub(super) cell: IVec2,
    pub(super) point: Option<Vec2>,
    pub(super) tile: Tile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flash {
    Secret,
    BarrierHit,
    Barrier,
    Burn,
    Melt,
}

impl Impact {
    // Grafon.tileDie checks the authored concealment flag before
    // material, then checks the weapon's decal for ordinary terrain.
    fn flash_kind(&self) -> Option<Flash> {
        let t = self.tile;
        if !t.broken || t.door.is_some() {
            return None;
        }
        match (t.fake, t.mat, self.decal) {
            (true, _, _) => Some(Flash::Secret),
            (_, 7, _) => Some(Flash::Barrier),
            (_, _, 11..=13) => Some(Flash::Burn),
            (_, _, 15..) => Some(Flash::Melt),
            _ => None,
        }
    }

    fn active_in(&self, room: &str) -> bool {
        !self.retired && self.room == room
    }

    pub(crate) fn flash(&self, room: &str) -> Option<(Vec2, Flash)> {
        if !self.active_in(room) {
            return None;
        }
        // An intact field sparks at the contact. Only its collapse
        // emits the full-tile flash and the concealment fragments.
        if !self.tile.broken && self.tile.mat == 7 && self.decal > 0 {
            return Some((self.position(), Flash::BarrierHit));
        }
        Some((self.cell.as_vec2() + Vec2::splat(0.5), self.flash_kind()?))
    }

    fn position(&self) -> Vec2 {
        let min = self.cell.as_vec2();
        self.point
            .filter(|p| p.is_finite())
            .map(|p| p.clamp(min, min + Vec2::ONE))
            .unwrap_or(min + Vec2::splat(0.5))
    }
}

/// Remember source pixel coordinates and the chosen frame across visits.
#[derive(Clone, Copy, PartialEq)]
struct Mark {
    clear_cell: bool,
    cell: IVec2,
    pixel: IVec2,
    stamp: Stamp,
    broken: bool,
}

mod decal;
use decal::Stamp;
mod patches;

#[derive(Resource, Default)]
pub(super) struct View {
    cache: patches::Cache,
    source: Option<AssetId<RoomImages>>,
    room: Option<String>,
    masks: Handle<Image>,
    chips: Handle<Image>,
    marks: HashMap<String, Vec<Mark>>,
    drawn: patches::Drawn,
    dirty: bool,
}

// A new camera can revisit a damaged wall. Only persistent decal data is
// reusable across views. Sprite entities belong to the retired camera.
#[cfg(feature = "coop")]
pub(crate) fn carry_marks(previous: &mut World, next: &mut World) {
    let mut old = previous.resource_mut::<View>();
    let mut view = next.resource_mut::<View>();
    view.marks = std::mem::take(&mut old.marks);
    view.cache = std::mem::take(&mut old.cache);
}

pub(super) fn load(server: Res<crate::vector::Artwork>, mut view: ResMut<View>) {
    view.masks = server.pixels("room/breakage");
    view.chips = server.load("room/debris");
}

pub(super) fn leave(world: &mut World) {
    clear_room_messages::<DoorBreak>(world);
    // A pending hit still leaves its mark in the old room. Flashes and
    // flying chips expire even if the player returns before the next draw.
    if let Some(mut hits) = world.get_resource_mut::<Messages<Impact>>() {
        for hit in hits.get_cursor().read_mut(&mut hits) {
            hit.retired = true;
        }
    }
}

// A new world discards even the persistent marks. Keep the sprite handles
// until effects retires them, then restore holes from the installed room.
pub(crate) fn reset_marks(world: &mut World) {
    clear_room_messages::<Impact>(world);
    if let Some(mut view) = world.get_resource_mut::<View>() {
        view.room = None;
        view.marks.clear();
        view.cache.clear();
    }
}

fn mark(marks: &mut Vec<Mark>, cell: IVec2, impact: Vec2, tile: Tile, stamp: Stamp) -> bool {
    let broken = tile.broken;
    let point = if broken {
        cell.as_vec2() + Vec2::splat(0.5)
    } else {
        impact
    };
    let pixel = (point * TILE).round().as_ivec2();
    if broken {
        marks.retain(|m| m.cell != cell);
    } else if let Some(previous) = marks
        .iter_mut()
        .find(|m| m.cell == cell && m.pixel == pixel)
    {
        // Automatic fire can hit the exact same pixel every tick. Keep
        // the existing random pose unless the weapon changes the mark.
        if previous.stamp.same_print(stamp) || previous.broken {
            return false;
        }
        previous.stamp = stamp;
        return true;
    }
    marks.push(Mark {
        clear_cell: broken && !tile.fake && tile.mat == 7,
        cell,
        pixel,
        stamp,
        broken,
    });
    true
}

#[derive(Component)]
pub(super) struct Fragment {
    origin: Vec2,
    speed: Vec2,
    age: f32,
    lifetime: f32,
}

// Grafon.tileDie emits six material-dependent fragments across the tile.
// A nonfatal Grafon.dyrka emits the three smaller impact chips.
fn tile_fragments(commands: &mut Commands, view: &View, impact: &Impact, tint: Color) {
    let tile = impact.tile;
    let row = match (tile.broken, tile.mat) {
        (true, _) if impact.decal >= 10 || tile.fake => return,
        (false, _) if impact.soft || !(1..10).contains(&impact.decal) => return,
        (true, 1..=6) => tile.mat - 1,
        (false, 2) => 6,
        (false, 3) => 7,
        (false, 4 | 6) => 8,
        _ => return,
    };
    let (center, size, count) = if tile.broken {
        (impact.cell.as_vec2() + Vec2::splat(0.5), Vec2::ONE, 6)
    } else {
        (impact.position(), Vec2::ZERO, 3)
    };
    scatter(commands, view, row, center, size, count, tint);
}

fn scatter(
    commands: &mut Commands,
    view: &View,
    row: u8,
    center: Vec2,
    size: Vec2,
    count: u8,
    tint: Color,
) {
    let spread = if row < 6 { 10. } else { 6. };
    for _ in 0..count {
        let origin = center + (vec2(fastrand::f32(), fastrand::f32()) - Vec2::splat(0.5)) * size;
        let direction = Vec2::from_angle(fastrand::f32() * std::f32::consts::TAU);
        let speed = direction * (2. + fastrand::f32() * spread) + Vec2::Y * 5.;
        let scale = if row == 0 {
            0.6 + fastrand::f32() * 0.4
        } else {
            1.
        };
        let corner = vec2(fastrand::u8(0..5) as f32, f32::from(row)) * 48.;
        commands.spawn((
            Fragment {
                origin,
                speed,
                age: 0.,
                lifetime: fastrand::u8(20..60) as f32,
            },
            Sprite {
                image: view.chips.clone(),
                color: tint,
                rect: Some(Rect::from_corners(corner, corner + Vec2::splat(48.))),
                custom_size: Some(Vec2::splat(48. * scale / TILE)),
                ..default()
            },
            Transform::from_translation(origin.extend(crate::client::particles::WORLD_Z))
                .with_rotation(Quat::from_rotation_z(
                    fastrand::f32() * std::f32::consts::TAU,
                )),
        ));
    }
}

pub(super) fn effects(
    mut commands: Commands,
    visit: Res<RoomVisit>,
    room: Res<Room>,
    journey: Res<Journey>,
    mut view: ResMut<View>,
    (mut hits, mut doors): (MessageReader<Impact>, MessageReader<DoorBreak>),
    old: Query<Entity, With<Fragment>>,
) {
    for impact in hits.read() {
        // A chip from a damaged door must not leave a mark hanging
        // in the foreground when the door opens.
        if let Some(stamp) = impact.stamp() {
            let marks = view.marks.entry(impact.room.clone()).or_default();
            let changed = mark(marks, impact.cell, impact.position(), impact.tile, stamp);
            view.dirty |= changed && impact.room == room.name;
        }
        if impact.active_in(&room.name) {
            tile_fragments(&mut commands, &view, impact, journey.tint());
        }
    }
    if visit.is_changed() {
        for entity in &old {
            commands.entity(entity).despawn();
        }
        if view.room.as_deref() != Some(room.name.as_str()) {
            for (_, entity) in view.drawn.drain() {
                commands.entity(entity).despawn();
            }
            view.room = Some(room.name.clone());
        }
        // A background breach supersedes any earlier surface hits above.
        let marks = view.marks.entry(room.name.clone()).or_default();
        for (i, tile) in room.tiles.iter().enumerate() {
            if tile.broken {
                let cell = ivec2(i as i32 % room.columns, i as i32 / room.columns);
                if !marks.iter().any(|m| m.cell == cell && m.broken) {
                    mark(marks, cell, cell.as_vec2(), *tile, Stamp::hole(*tile, None));
                }
            }
        }
        view.dirty = true;
    }
    // Box.die emits one group over the whole door, independent of the
    // number of solid tiles it occupied. Containers use dieCont instead.
    for door in doors.read() {
        if matches!(door.material, 1 | 2 | 3 | 5) {
            scatter(
                &mut commands,
                &view,
                door.material - 1,
                door.center,
                door.size,
                12,
                journey.tint(),
            );
        }
    }
}

pub(super) fn move_debris(
    mut commands: Commands,
    time: Res<Time<Virtual>>,
    mut pieces: Query<(Entity, &mut Fragment, &mut Sprite, &mut Transform)>,
) {
    for (entity, mut chip, mut sprite, mut transform) in &mut pieces {
        // Part.step updates position before adding gravity. This closed
        // form agrees at each source tick and remains smooth between them.
        chip.age += time.delta_secs() * REFERENCE_HZ;
        let t = chip.age;
        let left = chip.lifetime - t;
        if left <= 0. {
            commands.entity(entity).despawn();
            continue;
        }
        let offset = chip.speed * t - Vec2::Y * (t * (t - 1.) * 0.5);
        transform.translation =
            (chip.origin + offset / TILE).extend(crate::client::particles::WORLD_Z);
        if left < 9. {
            sprite.color.set_alpha(left / 10.);
        }
    }
}

fn draw(
    commands: &mut Commands,
    image: Handle<Image>,
    size: Vec2,
    mut center: Vec2,
    z: f32,
    rect: Option<Rect>,
    room: &Room,
) -> Entity {
    if room.mirrored {
        center.x = room.columns as f32 - center.x;
    }
    commands
        .spawn((
            Sprite {
                image,
                custom_size: Some(size),
                flip_x: room.mirrored,
                rect,
                ..default()
            },
            Transform::from_translation(center.extend(z)),
        ))
        .id()
}

/// Read only the changed region of the composed layer. The exporter emits
/// straight-alpha sRGB in all input textures, including the erase mask.
struct Pixels<'a> {
    size: IVec2,
    data: &'a [u8],
}

impl<'a> Pixels<'a> {
    fn get(images: &'a Assets<Image>, handle: &Handle<Image>) -> Option<Self> {
        let image = images.get(handle)?;
        let size = image.size().as_ivec2();
        let data = image.data.as_deref()?;
        (data.len() == (size.x * size.y * 4) as usize).then_some(Self { size, data })
    }

    fn pixel(&self, p: IVec2) -> &[u8] {
        let i = ((p.y * self.size.x + p.x) * 4) as usize;
        &self.data[i..i + 4]
    }

    fn crop(&self, at: IVec2, size: IVec2) -> Vec<u8> {
        let pitch = (size.x * 4) as usize;
        let mut bytes = Vec::with_capacity(pitch * size.y as usize);
        for y in at.y..at.y + size.y {
            let start = ((y * self.size.x + at.x) * 4) as usize;
            bytes.extend_from_slice(&self.data[start..start + pitch]);
        }
        bytes
    }
}

fn texture(size: IVec2, data: Vec<u8>) -> Image {
    Image::new(
        Extent3d {
            width: size.x as u32,
            height: size.y as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}

// Grafon.decal uses erase followed by a hard-light overlay. It saves and
// restores the alpha channel around the overlay, so cracks cannot fill air.
fn overlay(dst: &mut [u8], src: &[u8], hard_light: bool) {
    let alpha = f32::from(src[3]) / 255.;
    for channel in 0..3 {
        let base = f32::from(dst[channel]);
        let ink = f32::from(src[channel]);
        let blend = if !hard_light {
            ink
        } else if ink < 128. {
            2. * base * ink / 255.
        } else {
            255. - 2. * (255. - base) * (255. - ink) / 255.
        };
        dst[channel] = (base + (blend - base) * alpha).round() as u8;
    }
}

struct Art<'a> {
    bounds: &'a decal::Bounds,
    front: Pixels<'a>,
    back: Pixels<'a>,
    light: &'a [[u8; 3]],
    masks: Pixels<'a>,
}

const SHADOW_PAD: i32 = SHADOW_OFFSET + SHADOW_RADIUS;

impl Art<'_> {
    fn patch(&self, at: IVec2, size: IVec2, marks: &[Mark]) -> (Image, Option<Image>) {
        // The blur plus its seven-pixel vertical offset can reach into
        // another section. Sample a halo; upload only the section itself.
        let pad = if marks.iter().any(|m| m.stamp.erase.is_some()) {
            IVec2::splat(SHADOW_PAD)
        } else {
            IVec2::ZERO
        };
        let start = (at - pad).max(IVec2::ZERO);
        let end = (at + size + pad).min(self.front.size);
        let extent = end - start;
        let mut surface = self.front.crop(start, extent);
        let mut first = end;
        let mut last = start;
        for mark in marks {
            let radius = self.bounds.radius(mark, 0);
            let center = ivec2(mark.pixel.x, self.front.size.y - mark.pixel.y);
            let mask = decal::atlas(mark.stamp.ink);
            let erase_mask = mark.stamp.erase.map(decal::atlas);
            let low = (center - IVec2::splat(radius)).max(start);
            let high = (center + IVec2::splat(radius)).min(end);
            for y in low.y..high.y {
                for x in low.x..high.x {
                    let Some(p) = mark.stamp.source(ivec2(x, y) - center) else {
                        continue;
                    };
                    let i = ((y - start.y) * extent.x + x - start.x) as usize;
                    let dst = &mut surface[i * 4..(i + 1) * 4];
                    if dst[3] == 0 {
                        continue;
                    }
                    if let Some(erase_mask) = erase_mask {
                        let erase = if mark.clear_cell {
                            255
                        } else {
                            u32::from(self.masks.pixel(erase_mask + p)[3])
                        };
                        let lost = (u32::from(dst[3]) * erase + 127) / 255;
                        dst[3] -= lost as u8;
                        if lost > 0 {
                            first = first.min(ivec2(x, y));
                            last = last.max(ivec2(x + 1, y + 1));
                        }
                    }
                    if !mark.clear_cell {
                        let src = self.masks.pixel(mask + p);
                        if src[3] > 0 {
                            overlay(dst, src, mark.stamp.hard_light);
                        }
                    }
                }
            }
        }
        if pad == IVec2::ZERO {
            return (texture(size, surface), None);
        }
        let front = Pixels {
            size: extent,
            data: &surface,
        };
        let changed = texture(size, front.crop(at - start, size));
        if first.cmpge(last).any() {
            return (changed, None);
        }
        // Only the lost coverage casts a different shadow. A pinhole
        // should not run six filter passes over the whole section.
        let margin = IVec2::splat(SHADOW_RADIUS);
        let shift = ivec2(0, SHADOW_OFFSET);
        let low = (first - margin).max(start);
        // The shared filter writes the shifted shadow into the input
        // rectangle. Leave space below the blur for its final rows.
        let high = (last + margin + shift).min(end);
        let from = (low + shift).max(at);
        let to = high.min(at + size);
        if from.cmpge(to).any() {
            return (changed, None);
        }
        let span = high - low;
        let mut removed = vec![0; (span.x * span.y) as usize];
        for y in first.y..last.y {
            for x in first.x..last.x {
                let p = ivec2(x, y);
                let lost = self.front.pixel(p)[3] - front.pixel(p - start)[3];
                removed[((y - low.y) * span.x + x - low.x) as usize] = lost;
            }
        }
        let removed = shadow(removed, span.x as usize);
        let mut bg = self.back.crop(at, size);
        for y in from.y - at.y..to.y - at.y {
            for x in from.x - at.x..to.x - at.x {
                let point = at + ivec2(x, y);
                let sample = point - low;
                let opacity = removed[(sample.y * span.x + sample.x) as usize];
                if opacity == 0 {
                    continue;
                }
                let gain = self.light[(point.y * self.back.size.x + point.x) as usize];
                let index = ((y * size.x + x) * 4) as usize;
                for c in 0..3 {
                    let value = &mut bg[index + c];
                    let restored = (u16::from(gain[c]) * u16::from(opacity) + 127) / 255;
                    *value = value.saturating_add(restored as u8);
                }
            }
        }
        (changed, Some(texture(size, bg)))
    }
}

pub(super) fn foreground(
    mut commands: Commands,
    room: Res<Room>,
    scene: Res<RoomArt>,
    rooms: Res<Assets<RoomImages>>,
    mut view: ResMut<View>,
    mut images: ResMut<Assets<Image>>,
) {
    if !view.dirty && view.source == Some(scene.active.id()) {
        return;
    }
    let Some(layers) = rooms.get(&scene.active) else {
        return;
    };
    let view = &mut *view;
    let marks = &view.marks[&room.name];
    let prepared = if marks.is_empty() {
        None
    } else {
        let Some(pieces) = view
            .cache
            .prepare(&room, layers, &view.masks, marks, &mut images)
        else {
            return;
        };
        Some(pieces)
    };
    patches::display(&mut commands, &room, layers, prepared, &mut view.drawn);
    view.source = Some(scene.active.id());
    view.dirty = false;
}

#[test]
fn rapid_round_trip_restores_background_breaches_without_replaying_chips() {
    let mut world = World::new();
    world.init_resource::<View>();
    world.init_resource::<Journey>();
    world.init_resource::<Messages<Impact>>();
    world.init_resource::<Messages<DoorBreak>>();
    world.insert_resource(super::tests::wall());
    world.init_resource::<RoomVisit>();
    let mut draw = Schedule::default();
    draw.add_systems(effects);
    let shot = |cell| Impact {
        room: "wall".into(),
        retired: false,
        cell,
        point: None,
        tile: Tile {
            mat: 2,
            ..default()
        },
        decal: 1,
        soft: false,
        ratio: 0.1,
    };
    world.write_message(shot(IVec2::X));
    draw.run(&mut world);

    // One more bullet strikes before leaving. While away, the first
    // damaged tile breaks. The renderer never sees the intervening room.
    world.write_message(shot(IVec2::ZERO));
    invalidate(&mut world);
    world.resource_mut::<RoomVisit>().0 += 1;
    world.resource_mut::<Room>().open_breach(1);
    invalidate(&mut world);
    world.resource_mut::<RoomVisit>().0 += 1;
    draw.run(&mut world);
    let marks = &world.resource::<View>().marks["wall"];
    assert_eq!(marks.len(), 2);
    assert!(marks.iter().any(|m| m.cell == IVec2::ZERO && !m.broken));
    assert!(marks.iter().any(|m| m.cell == IVec2::X && m.broken));
    assert_eq!(world.query::<&Fragment>().iter(&world).count(), 0);

    // Loading another world in the same room drops both cached and pending
    // marks, but the first shot in the new world must survive until draw.
    world.write_message(shot(IVec2::Y));
    reset_marks(&mut world);
    invalidate(&mut world);
    world.insert_resource(super::tests::wall());
    world.resource_mut::<RoomVisit>().0 += 1;
    world.write_message(shot(IVec2::ONE));
    draw.run(&mut world);
    let marks = &world.resource::<View>().marks["wall"];
    assert_eq!(marks.len(), 1);
    assert_eq!(marks[0].cell, IVec2::ONE);
    assert_eq!(world.query::<&Fragment>().iter(&world).count(), 3);
}

#[test]
fn contact_marks_keep_distinct_positions_until_the_tile_breaks() {
    let cell = ivec2(3, 6);
    let mut marks = Vec::new();
    let mut hit = Impact {
        decal: 4,
        soft: false,
        ratio: 1.,
        room: String::new(),
        retired: false,
        cell,
        point: Some(vec2(3., 6.75)),
        tile: Tile {
            mat: 2,
            ..default()
        },
    };
    mark(
        &mut marks,
        cell,
        hit.position(),
        hit.tile,
        hit.stamp().unwrap(),
    );
    assert_eq!(marks[0].pixel, ivec2(120, 270));
    hit.point = Some(vec2(3.75, 6.25));
    for _ in 0..2 {
        mark(
            &mut marks,
            cell,
            hit.position(),
            hit.tile,
            hit.stamp().unwrap(),
        );
    }
    assert_eq!(marks.len(), 2);
    assert_eq!(marks[1].pixel, ivec2(150, 250));
    hit.tile.mat = 7;
    assert_eq!(hit.flash(""), Some((vec2(3.75, 6.25), Flash::BarrierHit)));
    hit.decal = 0;
    assert_eq!(hit.flash(""), None);
    hit.tile.mat = 2;
    hit.decal = 4;
    hit.tile.broken = true;
    mark(
        &mut marks,
        cell,
        hit.position(),
        hit.tile,
        hit.stamp().unwrap(),
    );
    assert_eq!(marks.len(), 1);
    assert_eq!(marks[0].pixel, ivec2(140, 260));
    hit.point = None;
    assert_eq!(hit.position(), vec2(3.5, 6.5));
    assert_eq!(hit.flash(""), None);
    hit.decal = 12;
    assert_eq!(hit.flash_kind(), Some(Flash::Burn));
    hit.decal = 15;
    mark(
        &mut marks,
        cell,
        hit.position(),
        hit.tile,
        hit.stamp().unwrap(),
    );
    assert_eq!(marks[0].stamp.ink, decal::MELT_RIM);
    hit.tile.mat = 7;
    assert_eq!(hit.flash_kind(), Some(Flash::Barrier));
    hit.tile.fake = true;
    assert_eq!(hit.flash(""), Some((vec2(3.5, 6.5), Flash::Secret)));
    assert_eq!(hit.flash("elsewhere"), None);
    mark(
        &mut marks,
        cell,
        hit.position(),
        hit.tile,
        hit.stamp().unwrap(),
    );
    assert_eq!(marks[0].stamp.ink, decal::BURN);
    assert!(!marks[0].clear_cell);
}
