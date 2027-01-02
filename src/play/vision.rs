//! Location.lighting and Tile.updVisi. The source samples tile corners in
//! top-down pixel coordinates. Collision and rendering use bottom-up tiles.
use super::{Journey, Player, REFERENCE_HZ, Room, TILE};
use crate::room::RoomKey;
use bevy::prelude::*;
use std::{collections::BTreeMap, sync::Arc};

#[cfg(any(feature = "client", feature = "coop"))]
/// Shared discovery travels with the expedition. Personal samples and saves
/// never read it back into the actor's private exploration history.
#[derive(Default, Clone)]
pub(super) struct Survey {
    rooms: BTreeMap<RoomKey, Arc<[Sample]>>,
}

#[cfg(feature = "client")]
mod view;
#[cfg(all(feature = "client", feature = "coop"))]
pub(crate) use view::Shade;
#[cfg(feature = "client")]
pub(crate) use view::{ExplorationView, material};

#[derive(Default, Clone, Copy)]
struct Sample {
    level: f64,
    target: f64,
}

impl Sample {
    fn advance(&mut self) -> bool {
        let old = self.level;
        self.level = (old + 0.1).min(self.target);
        self.level != old
    }

    fn expose(&mut self, light: f64, fade: bool, entering: bool) -> bool {
        // Fully lit, unobstructed samples in the near field must be visible
        // on entry. Retain the reveal and fade curve in the penumbra.
        if entering && light >= 1. {
            let changed = self.level != 1.;
            self.level = 1.;
            self.target = 1.;
            return changed;
        }
        if light > self.level + 0.01 {
            self.target = light;
        } else if fade && (light < self.level - 0.01 || light == 0. && self.target > 0.) {
            self.target = (self.target - 0.025).max(light);
        } else {
            return false;
        }
        self.advance()
    }
}

/// Active and previously visited rooms share the same exploration history
/// through the current journey. Neither the UI nor the camera owns these values.
#[derive(Component, Default)]
pub struct Vision {
    at: Option<RoomKey>,
    size: IVec2,
    field: Vec<Sample>,
    shared: Option<(Arc<[Sample]>, u64)>,
    history: BTreeMap<RoomKey, Vec<Sample>>,
    phase: f32,
    sampled_feet: Vec2,
    transition: u8,
    revision: u32,
    generation: u64,
    initial: bool,
}

/// One byte per explored light sample. A settled room needs no second
/// plane. Only a reveal or fade in progress has distinct targets.
#[cfg(feature = "client")]
#[derive(Debug, Clone)]
pub(super) struct Exploration {
    light: Vec<u8>,
    pending: Vec<(usize, u8)>,
}

#[cfg(all(feature = "client", feature = "coop"))]
impl Vision {
    pub(crate) fn observe(&self, previous: Option<u64>) -> Option<(u64, Self)> {
        (previous != Some(self.generation)).then(|| {
            (
                self.generation,
                Self {
                    at: self.at,
                    size: self.size,
                    field: if self.shared.is_none() {
                        self.field.clone()
                    } else {
                        default()
                    },
                    shared: self.shared.clone(),
                    history: if previous.is_none() {
                        self.history.clone()
                    } else {
                        default()
                    },
                    generation: self.generation,
                    ..default()
                },
            )
        })
    }

    pub(crate) fn accept(&mut self, mut next: Self) {
        if self.at == next.at {
            next.history = std::mem::take(&mut self.history);
        }
        *self = next;
    }
}

#[cfg(feature = "client")]
impl Vision {
    pub(super) fn rediscover(&mut self, room: &Room, at: RoomKey, actor: &Player) {
        if self.at == Some(at) {
            self.at = None;
        }
        self.history.remove(&at);
        self.enter(room, at, actor);
    }

    pub(super) fn take_for_departure(&mut self) -> Self {
        let old = std::mem::take(self);
        self.generation = old.generation;
        old
    }

    pub(super) fn after_load(mut self, previous: &Self) -> Self {
        // The GPU mask can outlive a load into the very same room.
        debug_assert!(
            self.at.is_some(),
            "enter the destination before publishing its sight"
        );
        self.generation = previous.generation.wrapping_add(1);
        self
    }

    fn personal(&self, at: RoomKey) -> Option<&[Sample]> {
        if self.at == Some(at) {
            Some(&self.field)
        } else {
            self.history.get(&at).map(Vec::as_slice)
        }
    }

    pub(super) fn snapshot(&self, at: RoomKey) -> Option<Exploration> {
        let field = self.personal(at)?;
        // Ties to even keep 0.1 visible for pointing and 0.3 hidden for
        // unit detection, matching the inclusive and strict comparisons.
        let encode = |v: f64| (v * 255.).round_ties_even() as u8;
        let mut light = Vec::with_capacity(field.len());
        let mut pending = Vec::new();
        for (index, sample) in field.iter().enumerate() {
            let level = encode(sample.level);
            let target = encode(sample.target);
            light.push(level);
            if level != target {
                pending.push((index, target));
            }
        }
        Some(Exploration { light, pending })
    }

    pub(super) fn remember(&mut self, at: RoomKey, room: &Room, saved: Exploration) {
        debug_assert_eq!(saved.light.len(), room.tiles.len());
        let decode = |v: u8| f64::from(v) / 255.;
        let mut field: Vec<_> = saved
            .light
            .into_iter()
            .map(|v| {
                let level = decode(v);
                Sample {
                    level,
                    target: level,
                }
            })
            .collect();
        for (index, target) in saved.pending {
            field[index].target = decode(target);
        }
        self.history.insert(at, field);
    }

    /// Map pixels use the brightest of the same four corner samples as
    /// Location.drawMap. History is read in place, without a save snapshot.
    pub(crate) fn map_light(
        &self,
        journey: &Journey,
        at: RoomKey,
        width: usize,
        x: usize,
        y: usize,
    ) -> u8 {
        let Some(samples) = self.map_field(journey, at) else {
            return 0;
        };
        let mut light = 0_f64;
        for row in y..=y + 1 {
            for column in x..=(x + 1).min(width - 1) {
                if let Some(sample) = samples.get(row * width + column) {
                    light = light.max(sample.level);
                }
            }
        }
        (light * 255.) as u8
    }

    fn map_field<'a>(&'a self, journey: &'a Journey, at: RoomKey) -> Option<&'a [Sample]> {
        if self.shared.is_some()
            && let Some(field) = journey.land.survey.rooms.get(&at)
        {
            return Some(field);
        }
        self.personal(at)
    }
}

impl Vision {
    fn visible(&self) -> &[Sample] {
        self.shared
            .as_ref()
            .map_or(&self.field, |(samples, _)| samples)
    }

    fn level(&self, point: IVec2) -> f64 {
        if point.min_element() < 0 || point.cmpge(self.size).any() {
            return 0.;
        }
        self.visible()[(point.y * self.size.x + point.x) as usize].level
    }

    fn grid_point(&self, position: Vec2) -> Vec2 {
        vec2(position.x, self.size.y as f32 - position.y)
    }

    /// Location.getDist rounds the pointer, while Unit.getTileVisi looks up
    /// the cell containing the center of the creature.
    pub(super) fn can_teleport(&self, cursor: Vec2) -> bool {
        // Opacity comes from f32 map data. Compare at that precision:
        // 1.0 - f64::from(0.2_f32) falls just below the AS window limit.
        self.level(self.grid_point(cursor).floor().as_ivec2()) as f32 >= 0.8
    }

    pub(super) fn can_direct_pet(&self, destination: Vec2) -> bool {
        self.level(self.grid_point(destination).floor().as_ivec2()) >= 0.5
    }

    pub fn can_point(&self, cursor: Vec2) -> bool {
        self.level(self.grid_point(cursor).round().as_ivec2()) >= 0.1
    }

    // The nearest corner can be in shadow even on a lit door panel.
    // Match the visibility texture's bilinear sampling for that door only.
    pub(super) fn visible_door(&self, room: &Room, cursor: Vec2) -> Option<usize> {
        let tile = room.tile(cursor.x.floor() as i32, cursor.y.floor() as i32);
        let index = tile.door_index()?;
        let point = self.grid_point(cursor);
        let base = point.floor().as_ivec2();
        let weight = point.fract().as_dvec2();
        let row = |p| self.level(p).lerp(self.level(p + IVec2::X), weight.x);
        let light = row(base).lerp(row(base + IVec2::Y), weight.y);
        (tile.solid && light >= 0.1).then_some(index)
    }

    pub fn sees_unit(&self, center: Vec2) -> bool {
        self.level(self.grid_point(center).floor().as_ivec2()) > 0.3
    }

    pub(super) fn enter(&mut self, room: &Room, at: RoomKey, actor: &Player) {
        let spawn = self.at.is_none() && !self.history.contains_key(&at);
        if let Some(from) = self.at.replace(at) {
            self.history.insert(from, std::mem::take(&mut self.field));
        }
        self.shared = None;
        self.size = ivec2(room.columns, room.rows);
        self.field = self.history.remove(&at).unwrap_or_else(|| {
            let level = if room.sight.clear { 1. } else { 0. };
            vec![
                Sample {
                    level,
                    target: level
                };
                (room.columns * room.rows) as usize
            ]
        });
        self.generation = self.generation.wrapping_add(1);
        self.phase = 0.;
        self.sampled_feet = actor.feet;
        self.revision = room.sight.revision;
        self.initial = spawn;
        self.transition = 0;
        if room.sight.clear {
            return;
        }
        // Land.ativateLoc calls lightAll on objects, not decorative lamps.
        for obj in room.objects.iter().filter(|o| o.light && !o.broken) {
            let center = self.grid_point(obj.center.into()) * TILE;
            for dx in [-10., 0., 10.] {
                self.reveal(room, (center + Vec2::X * dx).as_ivec2(), true);
            }
        }
        if spawn {
            let origin = self.grid_point(actor.feet) * TILE - Vec2::Y * 75.;
            self.reveal(room, origin.as_ivec2(), true);
        } else {
            self.look(room, actor, true);
        }
    }

    // Scripted sources call Location.lighting once, then lighting2
    // finishes the transition even when the player remains stationary.
    pub(crate) fn illuminate(&mut self, room: &Room, source: Vec2) {
        if !room.sight.clear && self.at.is_some() {
            let origin = self.grid_point(source) * TILE;
            self.reveal(room, origin.as_ivec2(), false);
        }
    }

    fn eye(room: &Room, actor: &Player) -> Vec2 {
        actor.feet
            + vec2(
                12. * f32::from(actor.facing) / TILE,
                actor.height(room) - actor.standing_size(room).y * 0.247,
            )
    }

    // Exploration and stationary lamps can illuminate areas the player
    // cannot see now. Only a current, unobstructed sighting can be shared.
    pub(super) fn observes(&self, room: &Room, actor: &Player, center: Vec2) -> bool {
        let eye = Self::eye(room, actor);
        self.sees_unit(center)
            && (room.sight.clear
                || eye.distance_squared(center) < (1000. * room.sight.range / TILE).powi(2))
            && room.line_open(eye, center)
    }

    fn look(&mut self, room: &Room, actor: &Player, entering: bool) {
        let eye = self.grid_point(Self::eye(room, actor)) * TILE;
        self.reveal(room, eye.as_ivec2(), entering);
        self.revision = room.sight.revision;
        self.initial = false;
    }

    fn reveal(&mut self, room: &Room, origin: IVec2, entering: bool) {
        let inner = (300. * room.sight.range) as i32;
        let outer = (1000. * room.sight.range) as i32;
        let mut changed = false;
        let w = room.columns as usize;
        for y in 1..room.rows {
            for x in 1..room.columns {
                let s = &mut self.field[y as usize * w + x as usize];
                if !room.sight.fade && s.level >= 1. {
                    continue;
                }
                let delta = ivec2(x, y) * TILE as i32 - origin;
                let squared = delta.length_squared();
                let light = if squared >= outer * outer {
                    0.
                } else {
                    let intensity = if squared <= inner * inner {
                        1.
                    } else {
                        (f64::from(outer) - f64::from(squared).sqrt()) / f64::from(outer - inner)
                    };
                    transmit(room, origin, delta, intensity)
                };
                changed |= s.expose(light, room.sight.fade, entering);
            }
        }
        self.transition = 10;
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    fn settle(&mut self) {
        self.transition -= 1;
        let mut changed = false;
        for s in &mut self.field {
            if s.level != s.target {
                changed |= s.advance();
            }
        }
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    fn step(&mut self, room: &Room, actor: &Player, dt: f32) {
        if room.sight.clear {
            return;
        }
        self.phase += dt * REFERENCE_HZ;
        let changed = self.revision != room.sight.revision;
        if self.phase < 1. && !changed {
            return;
        }
        if self.phase >= 1. {
            self.phase -= 1.;
        }
        // Location.step includes osndx/osndy from the support. A lift can
        // carry stationary feet without changing the player's own velocity.
        let moving = (actor.feet - self.sampled_feet).abs().max_element() > 0.5 / TILE;
        self.sampled_feet = actor.feet;
        if moving || changed || self.initial {
            self.look(room, actor, false);
        } else if self.transition != 0 {
            self.settle();
        }
    }
}

// March one full tile on the dominant axis. AS biases exact diagonals by
// one pixel, then truncates the arguments of getAbsTile before indexing.
fn transmit(room: &Room, origin: IVec2, mut delta: IVec2, mut light: f64) -> f64 {
    if delta.x.abs() == delta.y.abs() {
        delta.y += 1;
    }
    let length = delta.abs().max_element();
    let steps = length / TILE as i32;
    let step = delta.as_dvec2() / f64::from(length) * f64::from(TILE);
    for i in 1..=steps {
        let pixel = (origin.as_dvec2() + step * f64::from(i)).as_ivec2();
        let column = pixel.x / TILE as i32;
        let row = room.rows - 1 - pixel.y / TILE as i32;
        let tile = room.tile(column, row);
        let opacity = if tile.water {
            tile.opacity.max(room.sight.water)
        } else {
            tile.opacity
        };
        light -= f64::from(opacity);
        if light <= 0. {
            return 0.;
        }
    }
    light
}

pub(super) fn start(
    room: Res<Room>,
    journey: Res<Journey>,
    mut players: Query<(&Player, &mut Vision)>,
) {
    for (actor, mut vision) in &mut players {
        if vision.at != Some(journey.scene.at) {
            vision.enter(&room, journey.scene.at, actor);
        }
    }
}

pub(super) fn update(
    room: Res<Room>,
    journey: Res<Journey>,
    mut players: Query<(&Player, &mut Vision)>,
    time: Res<Time<Fixed>>,
) {
    let at = journey.scene.at;
    for (actor, mut vision) in &mut players {
        if vision.at != Some(at) {
            vision.enter(&room, at, actor);
        } else {
            vision.step(&room, actor, time.delta_secs());
        }
    }
}

// Merge only after transfers have settled. Each room owns its observer count,
// while the journey carries earlier discoveries across rooms.
#[cfg(feature = "coop")]
pub(super) fn share(
    room: Res<Room>,
    mut journey: ResMut<Journey>,
    rules: Res<super::PartyRules>,
    mut players: Query<&mut Vision, With<Player>>,
    mut observers: Local<usize>,
) {
    if !rules.shared_sight {
        for mut vision in &mut players {
            if vision.shared.take().is_some() {
                vision.generation = vision.generation.wrapping_add(1);
            }
        }
        return;
    }
    let count = players.iter().len();
    if *observers == count
        && players.iter().all(|vision| {
            vision
                .shared
                .as_ref()
                .is_some_and(|(_, stamp)| *stamp == vision.generation)
        })
    {
        return;
    }
    *observers = count;
    // Drop the room's references before updating its mask in place.
    for mut vision in &mut players {
        vision.shared = None;
    }
    let at = journey.scene.at;
    let field = journey
        .land
        .survey
        .rooms
        .entry(at)
        .or_insert_with(|| Arc::from(vec![Sample::default(); room.tiles.len()]));
    let samples = Arc::make_mut(field);
    // Fading rooms show only current sight. Elsewhere the team keeps its map.
    if room.sight.fade {
        samples.fill(default());
    }
    for vision in &players {
        for (combined, personal) in samples.iter_mut().zip(&vision.field) {
            combined.level = combined.level.max(personal.level);
        }
    }
    for mut vision in &mut players {
        vision.generation = vision.generation.wrapping_add(1);
        vision.shared = Some((field.clone(), vision.generation));
    }
}

#[cfg(feature = "coop")]
#[test]
fn team_sight_can_be_switched_off_without_rewriting_personal_exploration() {
    use super::{PartyRules, PlayerId};

    let mut world = World::new();
    let mut step = Schedule::default();
    step.add_systems((update, share).chain());
    world.insert_resource(Room::test_grid(48, 25));
    world.init_resource::<Journey>();
    world.init_resource::<PartyRules>();
    world.init_resource::<Time<Fixed>>();
    let host = world
        .spawn((PlayerId::HOST, Player::new(vec2(4., 4.))))
        .id();
    let guest = world.spawn((PlayerId(1), Player::new(vec2(44., 4.)))).id();
    let far = vec2(44., 6.);
    step.run(&mut world);
    assert!(!world.get::<Vision>(host).unwrap().sees_unit(far));
    world.resource_mut::<PartyRules>().shared_sight = true;
    step.run(&mut world);
    assert!(world.get::<Vision>(host).unwrap().sees_unit(far));

    world.despawn(guest);
    world.resource_mut::<Journey>().scene.at = [1, 0, 0];
    step.run(&mut world);
    assert!(!world.get::<Vision>(host).unwrap().sees_unit(far));
    #[cfg(feature = "client")]
    let old_room = |world: &World| {
        world.get::<Vision>(host).unwrap().map_light(
            world.resource::<Journey>(),
            [0; 3],
            48,
            44,
            19,
        )
    };
    #[cfg(feature = "client")]
    {
        assert_eq!(old_room(&world), 255);
        let saved = world.get::<Vision>(host).unwrap().snapshot([0; 3]).unwrap();
        assert_eq!(saved.light[19 * 48 + 44], 0);
    }
    world.resource_mut::<PartyRules>().shared_sight = false;
    step.run(&mut world);
    #[cfg(feature = "client")]
    assert_eq!(old_room(&world), 0);
    world.resource_mut::<Journey>().scene.at = [0; 3];
    step.run(&mut world);
    assert!(!world.get::<Vision>(host).unwrap().sees_unit(far));
}

#[test]
fn a_partly_lit_door_is_selectable_on_its_visible_pixels_in_both_orientations() {
    let mut room = Room::test_grid(4, 4);
    room.tiles[5].door = std::num::NonZeroU16::new(1);
    room.tiles[5].solid = true;
    let center = Vec2::splat(1.5);
    for dark in [Vec2::X, Vec2::Y, Vec2::NEG_Y] {
        let mut vision = Vision {
            size: IVec2::splat(4),
            field: vec![Sample::default(); 16],
            ..default()
        };
        for (i, sample) in vision.field.iter_mut().enumerate() {
            let p = vec2((i % 4) as f32, 4. - (i / 4) as f32);
            if (p - center).dot(dark) < 0. {
                sample.level = 1.;
            }
        }
        // The iron hatch artwork is centered one pixel above the grid midline.
        let cursor = center + dark / TILE;
        assert!(!vision.can_point(cursor));
        assert_eq!(vision.visible_door(&room, cursor), Some(0));
        assert_eq!(vision.visible_door(&room, center + dark * 0.45), None);
    }
}

#[test]
fn a_single_clear_window_is_exactly_at_the_blink_threshold() {
    let mut room = crate::creature::tests::arena();
    room.sight.range = 1.;
    for (opacity, allowed) in [(0.2, true), (0.3, false), (1., false)] {
        for row in 0..room.rows {
            let tile = &mut room.tiles[(row * room.columns + 3) as usize];
            tile.solid = true;
            tile.opacity = opacity;
        }
        let actor = Player::new(vec2(1.5, 1.));
        let mut vision = Vision::default();
        vision.enter(&room, [0; 3], &actor);
        for _ in 0..10 {
            vision.step(&room, &actor, 1. / REFERENCE_HZ);
        }
        assert_eq!(
            vision.can_teleport(vec2(5.5, 2.5)),
            allowed,
            "opacity {opacity}"
        );
    }
}

#[test]
fn stationary_rider_samples_new_ground_and_scripted_light_settles() {
    let mut room = crate::creature::tests::arena();
    room.sight.range = 0.08;
    let mut actor = Player::new(vec2(1., 2.));
    let mut vision = Vision::default();
    vision.enter(&room, [0; 3], &actor);
    let dt = 1. / REFERENCE_HZ;
    vision.step(&room, &actor, dt);
    let destination = vec2(4., 3.);
    assert!(!vision.can_point(destination));
    actor.feet.x = 4.;
    vision.step(&room, &actor, dt);
    assert!(vision.can_point(destination));
    assert!(!vision.can_teleport(destination));

    let spectre = vec2(7., 3.);
    assert!(!vision.can_point(spectre));
    vision.illuminate(&room, spectre);
    assert!(vision.can_point(spectre));
    assert!(!vision.can_teleport(spectre));
    for _ in 0..9 {
        vision.step(&room, &actor, dt);
    }
    assert!(vision.can_teleport(spectre));
    assert!(vision.can_teleport(destination));
}
