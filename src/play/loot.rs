//! Floor pickups share a center and orientation with their rigid body.
//! The save, room and pickup logic use the projected bottom as the origin.
use super::*;
use bevy::ecs::query::ReleaseStateQueryData;
mod autotake;
#[cfg(feature = "coop")]
mod party;
#[cfg(feature = "coop")]
pub(super) use party::{HostPickup, install};
mod physics;
mod pools;
#[cfg(feature = "client")]
pub(super) use pools::detected_metal;
mod shape;
use crate::catalog::{Id, Role};
use crate::pip_data::PipData;
use crate::room::{LootOrigin, LootSpec, Quantity, RoomKey, loot_art_name};
pub(super) use physics::{body, finish, finish_free, pit_receipts, prepare, prepare_free};
use pools::{Destination, Search};
pub(super) use shape::Profiles;
use std::collections::BTreeMap;
#[cfg(feature = "client")]
mod save;
#[cfg(feature = "client")]
pub(super) use save::DropSave;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum PickupPolicy {
    Manual,
    Automatic,
    Display,
}

enum PickupAction {
    Take,
    Attract(Vec2),
}

#[derive(Component, Clone)]
pub struct Drop {
    pub kind: GoodKind,
    pub id: String,
    pub variant: u8,
    pub count: u32,
    pub(super) origin: LootOrigin,
    pub(super) prize: bool,
    pub condition: f32,
    condition_mult: f32,
    pub feet: Vec2,
    pub(crate) size: Vec2,
    shape: Option<std::sync::Arc<shape::Profile>>,
    pub(super) mass: f32,
    pub(super) velocity: Vec2,
    pub(crate) rotation: Rotation,
    pub(crate) angular_velocity: f32,
    fall_sound: String,
    wait: f32,
    requests: Vec<PlayerId>,
    // Ejected and reloaded items need clearance against the new terrain.
    ejected: bool,
    policy: PickupPolicy,
    attraction: f32,
    pub(crate) grounded: bool,
    pub(crate) stack: u64,
}

pub(super) type FloorItems<'w, 's> = Query<'w, 's, (Entity, &'static mut Drop)>;

impl Drop {
    /// Called only at the point of no return, immediately before despawning
    /// the old room. Move the owned data once, including the collision hull.
    pub(super) fn retire(&mut self, held: bool, live: bool) -> Self {
        if !live {
            // Stop attraction immediately but retain the claimant for a fall
            // before the room is entered again.
            self.attraction = 0.;
        }
        if held {
            self.angular_velocity = 0.;
            self.grounded = false;
        }
        Self {
            id: std::mem::take(&mut self.id),
            origin: std::mem::take(&mut self.origin),
            shape: self.shape.take(),
            fall_sound: std::mem::take(&mut self.fall_sound),
            requests: std::mem::take(&mut self.requests),
            ..*self
        }
    }

    pub(super) fn rest_pose(&self) -> boxes::rest::Pose {
        boxes::rest::Pose(Position(self.center()), self.rotation)
    }
}

/// Batch consecutive pickups that need the same components. A newly
/// ejected object must not make every resting collider reattach separately.
/// Keep the authored order for both selection and rendering.
pub(super) fn restore_floor(commands: &mut Commands, floor: Vec<Drop>) {
    if floor.is_empty() {
        return;
    }
    commands.queue(move |world: &mut World| {
        let mut items = floor.into_iter();
        let state = |item: &Drop| (item.stack != 0).then(|| item.in_motion());
        while let Some(first) = items.as_slice().first() {
            let kind = state(first);
            let n = items
                .as_slice()
                .iter()
                .take_while(|d| state(d) == kind)
                .count();
            let batch = items.by_ref().take(n);
            match kind {
                None => {
                    world.spawn_batch(batch);
                }
                Some(true) => {
                    world.spawn_batch(batch.map(|item| (physics::body(&item), item)));
                }
                Some(false) => {
                    world.spawn_batch(
                        batch.map(|item| (physics::body(&item), item.rest_pose(), item)),
                    );
                }
            }
        }
    });
}

// A sprite, glow or other component can move a drop to another ECS archetype.
// Give it one stable insertion order for both picking and drawing.
pub(super) fn stack_drop(
    event: On<Add<Drop>>,
    mut next: Local<u64>,
    data: Option<Res<PipData>>,
    room: Option<Res<Room>>,
    mut profiles: Local<shape::Profiles>,
    mut drops: Query<(&mut Drop, Has<RigidBody>)>,
    mut commands: Commands,
) {
    *next += 1;
    let (mut drop, attached) = drops.get_mut(event.entity).unwrap();
    drop.stack = *next;
    if attached {
        return;
    }
    // Returning floor items already share their compiled profile. New and
    // deserialized items still resolve it on their first visit.
    drop.prepare_body(&mut profiles, data.as_deref(), room.as_deref());
    commands.entity(event.entity).insert(physics::body(&drop));
}

impl LootSpec {
    #[cfg(test)]
    pub(super) fn test_item(id: &str, size: [f32; 2]) -> Self {
        Self {
            origin: LootOrigin::Ordinary,
            kind: GoodKind::Item,
            id: id.into(),
            variant: 0,
            quantity: Quantity::Fixed(1),
            size,
            fall_sound: String::new(),
        }
    }

    pub(super) fn item(data: &PipData, id: &str, count: u32) -> Self {
        Self::try_item(data, id, count).expect("validated floor item")
    }

    pub(super) fn try_item(data: &PipData, id: &str, count: u32) -> Option<Self> {
        Some(Self {
            origin: LootOrigin::Ordinary,
            kind: GoodKind::Item,
            variant: 0,
            id: id.to_owned(),
            size: *data.floor.get(id)?,
            fall_sound: data.entries.get(&GoodKind::Item)?.get(id)?.fall.clone(),
            quantity: Quantity::Fixed(count),
        })
    }
}

impl Drop {
    pub(super) fn prepare_body(
        &mut self,
        profiles: &mut Profiles,
        data: Option<&PipData>,
        room: Option<&Room>,
    ) {
        if self.shape.is_none() {
            self.shape = profiles.bind(self, data);
        }
        self.resolve_mass(data);
        if let Some(room) = room {
            self.place_ejection(room);
        }
    }

    fn resolve_mass(&mut self, data: Option<&PipData>) {
        if self.kind == GoodKind::Weapon
            && let Some(entry) = data.and_then(|d| d.entries.get(&self.kind)?.get(&self.id))
        {
            let mass = entry.weapon_mass_for(self.variant);
            if mass > 0. {
                self.mass = mass;
            }
        }
    }

    pub fn art_name(&self) -> String {
        loot_art_name(&self.id, self.variant)
    }

    // An enemy equips a throwing weapon. On the floor it represents one
    // consumable, which also unlocks the weapon when added to the inventory.
    fn resolve_throwable(&mut self, data: &PipData) {
        if self.kind == GoodKind::Weapon
            && self.variant == 0
            && data.toss.contains_key(&self.id)
            && let Some(item) = data
                .entries
                .get(&GoodKind::Item)
                .and_then(|rows| rows.get(&self.id))
        {
            self.kind = GoodKind::Item;
            self.condition = 1.;
            self.condition_mult = 1.;
            self.fall_sound.clone_from(&item.fall);
        }
    }

    #[cfg(feature = "client")]
    pub(crate) fn translation_key(&self) -> String {
        let group = match self.kind {
            GoodKind::Item => "item",
            GoodKind::Weapon => "weapon",
            GoodKind::Armor => "armor",
        };
        format!("{group}/{}", self.art_name())
    }

    /// Authored rewards and random drops share the same generation rules.
    /// Already owned or saved items bypass fortune and breakage.
    fn reward(
        spec: LootSpec,
        feet: Vec2,
        rng: &mut fastrand::Rng,
        stats: &Vitals,
        data: &PipData,
        multiplier: f32,
        broken: bool,
    ) -> Option<Self> {
        let mut drop = Self::spill(spec, feet, rng).with_fortune(stats)?;
        drop.condition_mult = multiplier;
        drop.resolve_throwable(data);
        if broken {
            if drop.kind != GoodKind::Item {
                drop.condition_mult *= 0.4;
            } else if matches!(drop.id.as_str(), "money" | "bit") {
                drop.count /= 2;
            } else if matches!(
                data.entries[&drop.kind][&drop.id].category.as_str(),
                "a" | "e"
            ) && rng.bool()
            {
                return None;
            }
        }
        (drop.count > 0).then_some(drop)
    }

    fn with_fortune(mut self, stats: &Vitals) -> Option<Self> {
        if self.kind == GoodKind::Item {
            let key = match self.id.as_str() {
                "money" => "capsMult",
                "bit" => "bitsMult",
                _ => return Some(self),
            };
            let difficulty = if stats.difficulty == 4 { 0.5 } else { 1. };
            self.count = (self.count as f32 * stats.bonuses.value(key, 1.) * difficulty) as u32;
        }
        (self.count > 0).then_some(self)
    }

    fn rolled(spec: LootSpec, feet: Vec2, rng: &mut fastrand::Rng) -> Self {
        let (count, condition) = match spec.quantity {
            Quantity::Fixed(k) if spec.kind == GoodKind::Item => (k, 1.),
            // Item.as interprets kol as a condition tier for a single piece
            // of equipment. Accessories ignore the tier when picked up.
            Quantity::Fixed(tier) => {
                let condition = match tier {
                    0 => 0.05 + rng.f32() * 0.15,
                    1 => 0.6 + rng.f32() * 0.25,
                    _ => 1.,
                };
                (1, condition)
            }
            Quantity::Pristine => (1, 1.),
        };
        let mut drop = Self::placed(spec, feet, PickupPolicy::Automatic);
        drop.count = count;
        drop.condition = condition;
        drop
    }

    pub(super) fn spill(spec: LootSpec, feet: Vec2, rng: &mut fastrand::Rng) -> Self {
        let mut drop = Self::rolled(spec, feet, rng);
        drop.ejected = true;
        drop.velocity = vec2(rng.f32() * 10. - 5., 10. - rng.f32() * 5.) * SPEED_UNIT;
        // A sideways kick to the base spins a small object faster.
        drop.angular_velocity = -drop.velocity.x / drop.size.max_element();
        drop.wait = 30. / REFERENCE_HZ;
        drop
    }

    fn placed(spec: LootSpec, feet: Vec2, policy: PickupPolicy) -> Self {
        Self {
            kind: spec.kind,
            id: spec.id,
            variant: spec.variant,
            count: 1,
            prize: matches!(spec.origin, LootOrigin::TrialDelivery),
            origin: spec.origin,
            condition: 1.,
            condition_mult: 1.,
            feet,
            size: spec.size.into(),
            shape: None,
            mass: 0.01, // 500 g per pickup without phis.massa, regardless of count.
            velocity: Vec2::ZERO,
            rotation: Rotation::default(),
            angular_velocity: 0.,
            fall_sound: spec.fall_sound,
            wait: 0.,
            requests: Vec::new(),
            ejected: false,
            policy,
            attraction: 0.,
            grounded: false,
            stack: 0,
        }
    }

    /// Location.createSur places one loose item just above the final
    /// (possibly reflected) table. It never jumps or attracts automatically.
    pub(super) fn on_surface(
        obj: &crate::room::Object,
        procedural: bool,
        base: bool,
        rng: &mut fastrand::Rng,
    ) -> Option<Self> {
        let spec = obj.surface_pickup.as_deref()?;
        if procedural && rng.f32() >= 0.25 {
            return None;
        }
        let feet = Vec2::from(obj.center) + Vec2::Y * (obj.size[1] * 0.5);
        let policy = if base {
            PickupPolicy::Display
        } else {
            PickupPolicy::Manual
        };
        let mut item = Self::placed(spec.clone(), feet, policy);
        item.grounded = true;
        Some(item)
    }

    /// Invent.drop uses the same bounce as container loot but disables
    /// automatic attraction so the item stays where the player put it.
    pub fn discarded(spec: LootSpec, feet: Vec2, rng: &mut fastrand::Rng) -> Self {
        let mut item = Self::spill(spec, feet, rng);
        item.policy = PickupPolicy::Manual;
        item.wait = 0.;
        item
    }

    pub fn radius(&self) -> f32 {
        -self.limits().min.y
    }

    pub(crate) fn center(&self) -> Vec2 {
        self.feet + Vec2::Y * self.radius()
    }

    #[cfg(feature = "client")]
    pub(crate) fn top_offset(&self) -> f32 {
        self.limits().max.y
    }

    pub(super) fn limits(&self) -> Rect {
        self.shape.as_ref().map_or_else(
            || {
                Rect::from_center_size(
                    Vec2::ZERO,
                    crate::physics::rotated_size(self.size, Some(&self.rotation)),
                )
            },
            |s| s.project(self.rotation),
        )
    }

    // The drawing origin can be offset from the collision hull's center.
    pub(super) fn center_limits(hull: Rect, room: Vec2) -> Rect {
        let min = -hull.min;
        Rect {
            min,
            max: (room - hull.max).max(min),
        }
    }

    fn place_ejection(&mut self, room: &Room) {
        if !std::mem::take(&mut self.ejected) {
            return;
        }
        let (feet, clear) = shape::clear_spawn(room, self.feet, self.limits());
        if !clear {
            // A long weapon can fit down a shaft but not across it. Try
            // its narrow side locally before handing it to the solver.
            let original = self.rotation;
            let turn = std::f32::consts::FRAC_PI_2.copysign(self.angular_velocity);
            for angle in [turn, -turn] {
                self.rotation = Rotation::radians(original.as_radians() + angle);
                if let (at, true) = shape::clear_spawn(room, self.feet, self.limits()) {
                    self.feet = at;
                    return;
                }
            }
            self.rotation = original;
        }
        self.feet = feet;
    }

    pub(crate) fn selectable(&self) -> bool {
        self.policy != PickupPolicy::Display
    }

    pub(super) fn available_for_lift(&self) -> bool {
        self.selectable() && self.attraction == 0. && self.requests.is_empty()
    }

    pub(super) fn requested(&self, player: PlayerId) -> bool {
        self.requests.contains(&player)
    }

    pub(super) fn take(&mut self, player: PlayerId) {
        if !self.requested(player) {
            self.requests.push(player);
        }
        self.wait = 0.;
    }

    // Feet are on the projected bottom. Even after rotation, the whole
    // drawing and its collision hull fit within one width + height of it.
    pub(super) fn near(&self, point: Vec2, reach: f32) -> bool {
        (point - self.feet).abs().max_element() <= reach + self.size.element_sum()
    }

    fn pickup_action(
        &self,
        torso: Vec2,
        time: f32,
        rat: bool,
        manual: bool,
        forced: bool,
    ) -> Option<PickupAction> {
        if !manual && self.policy != PickupPolicy::Automatic {
            return None;
        }
        if forced {
            return Some(PickupAction::Take);
        }
        if rat || self.wait > 0. || (!manual && time < 1. / REFERENCE_HZ) {
            return None;
        }
        let radius = if manual { 250. } else { 50. } / TILE;
        if !self.near(torso, radius) {
            return None;
        }
        let delta = self.pickup_delta(torso);
        let distance = delta.abs().max_element();
        if distance < 20. / TILE {
            return Some(PickupAction::Take);
        }
        ((manual || time >= 20. / REFERENCE_HZ)
            && distance < radius
            && self.attraction < 45. / REFERENCE_HZ)
            .then_some(PickupAction::Attract(delta))
    }

    pub(super) fn cancel_pickup(&mut self) {
        self.attraction = 0.;
        self.requests.clear();
    }

    pub(super) fn needs_offscreen_step(&self) -> bool {
        self.wait > 0. || self.in_motion()
    }

    pub(super) fn advance_pickup_wait(&mut self, dt: f32) {
        if self.wait > 0. {
            self.wait = (self.wait - dt).max(0.);
        }
    }

    pub(super) fn landing_sound(&self, speed: f32) -> Option<(&str, f32)> {
        (speed > 5. && !self.fall_sound.is_empty()).then_some((&self.fall_sound, speed / 15.))
    }

    pub(super) fn land(&self, speed: f32, sounds: &mut MessageWriter<SpatialCue>) {
        if let Some((key, gain)) = self.landing_sound(speed) {
            sound_at(sounds, self.feet, key, gain);
        }
    }

    pub(super) fn splash(&self, speed: f32, sounds: &mut MessageWriter<SpatialCue>) -> MotionEvent {
        sound_at(sounds, self.feet, "fall_item_water", speed / 10.);
        MotionEvent::Splash {
            position: self.feet,
            width: 0.,
            speed,
            count: 5,
        }
    }

    // The nearest edge can reach the player even when a long item's
    // center cannot rise any further beneath a low ceiling.
    fn pickup_delta(&self, torso: Vec2) -> Vec2 {
        if let Some(shape) = &self.shape {
            let (nearest, _) =
                shape
                    .collider
                    .project_point(self.center(), self.rotation, torso, true);
            return torso - nearest;
        }
        let local = self.rotation.inverse() * (torso - self.center());
        let half = self.size * 0.5;
        self.rotation * (local - local.clamp(-half, half))
    }
}

/// The room owns the loot stream and script callbacks. Each actor receives
/// the result of their own interaction.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct LootContext<'w> {
    pub(super) data: Res<'w, crate::pip_data::PipData>,
    pub(super) rolls: ResMut<'w, LootRolls>,
    pub(super) spatial: MessageWriter<'w, SpatialCue>,
    pub(super) triggers: MessageWriter<'w, Trigger>,
}

impl Journey {
    /// Use the same row scale as the room's locks and encounters. A level-up
    /// cannot reroll the difficulty of an existing expedition.
    pub(crate) fn room_difficulty(&self, room: &Room, data: &PipData) -> f32 {
        self.difficulty_at(room, self.scene.at, data)
    }

    pub(super) fn difficulty_at(
        &self,
        room: &Room,
        key: crate::room::RoomKey,
        data: &PipData,
    ) -> f32 {
        self.campaign
            .read()
            .loot_difficulty(&self.land.region, room, key, data)
    }
}

impl journey::LandState {
    pub(super) fn loot_limit(&self) -> f32 {
        self.loot_level as f32 + 3.
    }
}

impl journey::CampaignState {
    pub(super) fn loot_difficulty(
        &self,
        region: &crate::room::Region,
        room: &Room,
        key: crate::room::RoomKey,
        data: &PipData,
    ) -> f32 {
        self.run_difficulty(room, key, region.difficulty_per_row)
            .unwrap_or_else(|| {
                region.scaled_level.map_or_else(
                    || data.loot_pools[room.loot_region()].difficulty,
                    |level| level as f32,
                )
            })
    }
}

impl<'a, 'w, 's> Search<'a, 'w, 's> {
    fn new(
        rng: &'a mut fastrand::Rng,
        (source, center): (usize, Vec2),
        (difficulty, limit): (f32, f32),
        limits: &'a mut BTreeMap<String, u32>,
        data: &'a PipData,
        stats: &'a Vitals,
        destination: Destination<'a, 'w, 's>,
    ) -> Self {
        Self {
            data,
            difficulty,
            limit,
            source,
            rng,
            center,
            stats,
            destination,
            prize: false,
            broken: false,
            limits,
            generated: 0,
            #[cfg(feature = "client")]
            remark: None,
        }
    }
}

impl LootRolls {
    pub(crate) fn actor(
        &mut self,
        commands: &mut Commands,
        (room, data): (&Room, &PipData),
        source: usize,
        center: Vec2,
        stats: &Vitals,
        journey: &mut Journey,
    ) {
        Search::new(
            &mut self.rng(),
            (source, center),
            (
                journey.room_difficulty(room, data),
                journey.land.loot_limit(),
            ),
            &mut journey.campaign.write().book_drops,
            data,
            stats,
            Destination::Current(commands),
        )
        .actor(room);
    }

    /// Probation.out opens only remaining reward boxes. Read without
    /// consuming them so the same operation can project a save copy.
    pub(super) fn unopened_prizes(
        &mut self,
        room: &Room,
        scale: (f32, f32),
        limits: &mut BTreeMap<String, u32>,
        data: &PipData,
        opener: Opener,
        items: &mut Vec<Drop>,
    ) -> u32 {
        let mut rng = self.rng();
        let mut xp = 0;
        for (index, obj) in room.objects.iter().enumerate() {
            if !obj.is_loot_container() || !obj.has_loot() {
                continue;
            }
            let center = obj.center.into();
            if obj.prize {
                xp += obj.opening_xp(center).map_or(0, |xp| xp.amount);
                Search::new(
                    &mut rng,
                    (index, center),
                    scale,
                    limits,
                    data,
                    opener.stats,
                    Destination::Previous(items, &mut None),
                )
                .contents(room, opener, obj.contents.clone(), obj.pool);
            } else {
                // Protect the unique delivery, never the rest of a side chest.
                for spec in &obj.contents {
                    if matches!(spec.origin, LootOrigin::TrialDelivery) {
                        items.push(Drop::spill(spec.clone(), center, &mut rng));
                    }
                }
            }
        }
        xp
    }
}

impl crate::room::Object {
    pub(super) fn opening_xp(&self, center: Vec2) -> Option<Experience> {
        let difficulty = self.challenge();
        (self.pool.is_some() && !self.broken && difficulty > 0 && self.xp > 0).then(|| Experience {
            amount: self.xp * (difficulty + 1),
            center: Some(center),
        })
    }
}

impl Search<'_, '_, '_> {
    fn actor(&mut self, room: &Room) {
        let obj = &room.objects[self.source];
        self.prize = room.trial_goal(self.source);
        for item in &obj.contents {
            self.spawn(item.clone(), 1., None);
        }
        self.prize = false;
        let Some(actor) = &obj.actor else { return };
        self.resident(obj, &self.data.loot_pools[room.loot_region()]);
        if !actor.no_drop
            && let Some(item) = &actor.equipped
        {
            self.spawn(item.clone(), 1., None);
        }
    }

    fn empty(&mut self, room: &mut Room, opener: Opener, breakage: bool) -> bool {
        // Interact.loot counts explicit items even when breaking the
        // container subsequently destroys a stack of ammunition.
        let obj = &mut room.objects[self.source];
        self.broken = breakage && obj.broken;
        if let Destination::Current(commands) = &mut self.destination
            && let Some(xp) = obj.opening_xp(self.center)
        {
            commands.write_message(xp);
        }
        let (contents, pool) = obj.take_loot();
        let empty = contents.is_empty() && obj.kind == Kind::Container;
        self.contents(room, opener, contents, pool);
        empty && self.generated == 0
    }

    fn contents(
        &mut self,
        room: &Room,
        opener: Opener,
        contents: Vec<LootSpec>,
        pool: Option<crate::room::ContainerPool>,
    ) {
        let obj = &room.objects[self.source];
        self.prize = obj.prize || room.trial_goal(self.source);
        for spec in contents {
            self.spawn(spec, 1., None);
        }
        self.prize = obj.prize;
        if let Some(pool) = pool {
            self.open(
                pool,
                &self.data.loot_pools[room.loot_region()],
                obj.challenge(),
                opener,
            );
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Opener<'a> {
    pub stats: &'a Vitals,
    pub bag: &'a Inventory,
    pub catalog: &'a Catalog,
}

pub(super) fn empty(
    room: &mut Room,
    index: usize,
    center: Vec2,
    commands: &mut Commands,
    opener: Opener,
    (tick, focus): (&mut LootContext, &mut Focus),
    journey: &mut Journey,
) {
    if !room.objects[index].has_loot() {
        return;
    }
    let mut rng = tick.rolls.rng();
    let scale = (
        journey.room_difficulty(room, &tick.data),
        journey.land.loot_limit(),
    );
    let mut campaign = journey.campaign.write();
    let mut search = Search::new(
        &mut rng,
        (index, center),
        scale,
        &mut campaign.book_drops,
        &tick.data,
        opener.stats,
        Destination::Current(commands),
    );
    if search.empty(room, opener, true) {
        focus.notify("info/itsEmpty");
    }
    #[cfg(feature = "client")]
    if let Some(line) = search.remark {
        focus.remark.get_or_insert(line);
    }
}

/// Resolve only the defeated resident or broken container in the old room.
/// An ambush also belongs to that room, so its source index stays local.
pub(super) fn offscreen_loot(
    room: &mut Room,
    index: usize,
    center: Vec2,
    scale: (f32, f32),
    limits: &mut BTreeMap<String, u32>,
    rolls: &mut LootRolls,
    data: &PipData,
    opener: Opener,
    floor: &mut Vec<Drop>,
) -> Option<Ambush> {
    let obj = &room.objects[index];
    let container = obj.kind == Kind::Container;
    if container && !obj.has_loot() {
        return None;
    }
    let start = floor.len();
    let mut ambush = None;
    let mut rng = rolls.rng();
    let mut search = Search::new(
        &mut rng,
        (index, center),
        scale,
        limits,
        data,
        opener.stats,
        Destination::Previous(floor, &mut ambush),
    );
    if container {
        search.empty(room, opener, true);
    } else if obj.kind == Kind::Creature || obj.is_turret() {
        search.actor(room);
    }
    let source = &room.objects[index];
    let mut profiles = shape::Profiles::default();
    for drop in &mut floor[start..] {
        // The shell of a broken container can support the items it released.
        if source.has_body() && container {
            drop.feet.y += source.size[1] * 0.5;
        }
        drop.prepare_body(&mut profiles, Some(data), Some(room));
        drop.settle_offscreen(room);
    }
    ambush
}

impl Drop {
    fn settle_offscreen(&mut self, room: &Room) {
        // Loot.as suppresses impact sound for items created in an inactive
        // location. Never replay the ejection on the player's next visit.
        self.fall_sound.clear();
        self.velocity = Vec2::ZERO;
        self.angular_velocity = 0.;
        self.wait = 0.;
        #[cfg(feature = "client")]
        if let Some(y) = boxes::pickup_support(room, self.feet, self.limits().size()) {
            self.feet.y = y;
            self.grounded = true;
        }
        #[cfg(not(feature = "client"))]
        let _ = room;
    }
}

/// Invent.take varies feedback, ammunition and selection by source. Equipment
/// always uses the incoming model's HP and the retained model's repair rate.
pub(crate) enum Acquisition<'a> {
    Drop {
        condition: f32,
        reveal_hidden: bool,
        rolls: &'a mut LootRolls,
    },
    Gift,
    Reward,
    Purchase(f32),
}

impl Acquisition<'_> {
    // Trial saves settle a copy of the drop stream, including salvage.
    fn salvage_roll(&mut self) -> f32 {
        match self {
            Self::Drop { rolls, .. } => rolls.rng().f32(),
            _ => fastrand::f32(),
        }
    }
}

impl Focus {
    fn stack_notice(&mut self, item: Id, count: u32, category: &str) {
        let (message, value) = match category {
            "money" => return self.reward("info/takeStack", "pip/currency".into(), count),
            "a" => ("info/takeAmmo", Some(count)),
            "med" => ("info/takeMed", None),
            "book" => ("info/takeBook", None),
            "scheme" | "instr" | "art" | "impl" => ("info/take", None),
            _ if count > 1 => ("info/takeStack", Some(count)),
            _ => ("info/take", None),
        };
        let line = self.notify(message);
        line.item = Some(item);
        line.value = value;
    }
}

impl ItemTaken {
    pub(crate) fn acquire(
        &self,
        (catalog, data): (&Catalog, &PipData),
        (stats, bag): (&Vitals, &mut Inventory),
        now: std::time::Duration,
        focus: &mut Focus,
        mut source: Acquisition,
    ) -> Result<(), crate::inventory::Refused> {
        let (condition, action_blocked) = match source {
            Acquisition::Drop { condition, .. } => (condition, false),
            Acquisition::Gift | Acquisition::Reward => (1., false),
            Acquisition::Purchase(condition) => (condition, true),
        };
        let def = catalog.get(self.id);
        let gear = def.role.kind() != GoodKind::Item;
        let previous = if gear {
            bag.owned_variant(self.id)
        } else {
            None
        };
        bag.take_drop(
            catalog,
            self.id,
            self.count,
            condition,
            now,
            SelectionRules { action_blocked },
        )?;
        let entry = data.entry(def);
        if gear && previous.is_none() {
            bag.merge_condition(catalog, data, self.id, condition, None);
        }
        if def.role == Role::Equipment {
            let owned = bag.owned_variant(self.id).expect("accepted weapon");
            if let Acquisition::Drop {
                rolls,
                reveal_hidden,
                ..
            } = &mut source
            {
                if entry.charge_ticks == 0
                    && let Some(ammo) = catalog.find(GoodKind::Item, &entry.ammo, 0)
                {
                    let count = data.entry(catalog.get(ammo)).pickup_count;
                    if count > 0 {
                        bag.add_stack(ammo, rolls.rng().u32(1..=count));
                    }
                }
                if *reveal_hidden && bag.hidden(owned) {
                    bag.set_hidden(catalog, owned, false)
                        .expect("accepted weapon");
                }
            }
            // Announce a new variant before reporting the repaired copy.
            if previous != Some(owned)
                && matches!(source, Acquisition::Drop { .. } | Acquisition::Gift)
            {
                let line = focus.notify("info/takeWeapon");
                line.item = Some(self.id);
                line.value = Some((condition * 100.).round() as u32);
            }
            if previous.is_some() {
                self.repair_duplicate(
                    (catalog, data),
                    (stats, bag),
                    owned,
                    condition,
                    focus,
                    &mut source,
                );
            }
        }
        match source {
            Acquisition::Reward => {
                let key = if self.count == 1 {
                    "info/reward2"
                } else {
                    "info/reward"
                };
                let line = focus.notify(key);
                line.item = Some(self.id);
                line.value = Some(self.count);
            }
            Acquisition::Purchase(_) => {
                if matches!(entry.category.as_str(), "scheme" | "book") {
                    focus.stack_notice(self.id, self.count, &entry.category);
                }
            }
            Acquisition::Drop { .. } | Acquisition::Gift => {
                if !gear && def.role != Role::SpellItem {
                    focus.stack_notice(self.id, self.count, &entry.category);
                }
            }
        }
        Ok(())
    }

    fn repair_duplicate(
        &self,
        (catalog, data): (&Catalog, &PipData),
        (stats, bag): (&Vitals, &mut Inventory),
        owned: Id,
        condition: f32,
        focus: &mut Focus,
        source: &mut Acquisition,
    ) {
        let entry = data.entry(catalog.get(owned));
        if entry.category == "w6" {
            return;
        }
        let relative = bag.merge_condition(
            catalog,
            data,
            self.id,
            condition,
            Some(stats.parameter("repairMult")),
        );
        if stats.bonuses.value("barahlo", 0.) > 0. && entry.repair_eff > 0. {
            let parts = (relative / entry.repair_eff).max(0.5);
            if parts >= 1. || source.salvage_roll() <= parts {
                let frag = catalog.find(GoodKind::Item, "frag", 0).unwrap();
                let count = parts.round() as u32;
                bag.add_stack(frag, count);
                focus.stack_notice(frag, count, &data.entry(catalog.get(frag)).category);
            }
        }
        let hp = bag.durability(owned).expect("owned equipment");
        let line = focus.notify("info/repairWeapon");
        line.item = Some(owned);
        line.value = Some((hp * 100.).round() as u32);
    }
}

/// A recovered item follows the normal acquisition path. Only the player
/// receives the notification. A remote room index never enters local events.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Receipts<'w> {
    time: Option<Res<'w, Time<Real>>>,
    pub(super) triggers: ResMut<'w, Messages<Trigger>>,
    pub(super) taken: ResMut<'w, Messages<ItemTaken>>,
    #[cfg(feature = "coop")]
    host: Option<ResMut<'w, Messages<HostPickup>>>,
}

#[derive(QueryData)]
#[query_data(mutable)]
pub(super) struct Recipient {
    entity: Entity,
    pub id: &'static PlayerId,
    pub actor: &'static Player,
    pub senses: &'static crate::creature::Senses,
    pub bag: &'static mut Inventory,
    pub stats: &'static Vitals,
    pub focus: &'static mut Focus,
    controls: &'static Controls,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Recipients<'w, 's> {
    pub(super) here: Query<'w, 's, Recipient>,
    #[cfg(feature = "coop")]
    rooms: Option<ResMut<'w, journey::active::Rooms>>,
}

impl RecipientItem<'_, '_> {
    fn accepts(
        &self,
        drop: &Drop,
        id: Id,
        data: &PipData,
        catalog: &Catalog,
        updated: Option<&[f32; 5]>,
    ) -> bool {
        let entry = data.entry(catalog.get(id));
        let known = self.bag.owned_variant(id).is_some();
        !(known && self.stats.progress.rules.limited_weight && self.bag.hidden(id))
            && self.stats.can_collect(entry, drop.count, known, updated)
            && autotake::accepts(
                &self.controls.pickups,
                entry,
                known,
                &self.bag,
                catalog,
                data,
            )
    }
}

/// None identifies a player in the current ECS world. Only seats on this
/// land participate, excluding other camps and spectators.
pub(super) type Participant<'a> = (Option<RoomKey>, RecipientReadOnlyItem<'a, 'static>);

impl Recipients<'_, '_> {
    // None always denotes the current room. Only an occupied neighbour
    // can receive events or entities directly in another simulation.
    pub(super) fn remote(&mut self, _at: Option<RoomKey>) -> Option<&mut World> {
        #[cfg(feature = "coop")]
        if let Some(at) = _at {
            return Some(self.rooms.as_mut().unwrap().live.get_mut(&at).unwrap());
        }
        None
    }

    fn local(&self) -> impl Iterator<Item = Participant<'_>> {
        self.here
            .iter()
            .map(|p| (None, RecipientReadOnly::release_state(p)))
    }

    pub(super) fn participants(&self) -> impl Iterator<Item = Participant<'_>> {
        let players = self.local();
        #[cfg(feature = "coop")]
        let players = players.chain(self.rooms.as_deref().into_iter().flat_map(party::occupants));
        players
    }

    pub(super) fn participant(&self, owner: PlayerId) -> Participant<'_> {
        self.participants()
            .min_by_key(|(_, p)| (*p.id != owner, *p.id))
            .expect("a running land has a player")
    }

    /// A visible pit delivers locally. An unattended pit can reach the
    /// original carrier anywhere on this map, never in a different camp.
    pub(super) fn recover_at<'a>(
        &'a mut self,
        location: Option<(&Room, Vec2)>,
        requested: impl Fn(PlayerId) -> bool,
        (rolls, data, catalog): (&'a mut LootRolls, &'a PipData, &'a Catalog),
    ) -> (Collector<'a>, (&'a mut Inventory, &'a mut Focus)) {
        let priority = |p: &RecipientReadOnlyItem| (!p.stats.active(), !requested(*p.id));
        let (key, entity) = match location {
            Some((room, point)) => self.local().min_by_key(|(_, p)| {
                let distance = p.actor.center(room).distance_squared(point);
                (priority(p), bevy::math::FloatOrd(distance), *p.id)
            }),
            None => self
                .participants()
                .min_by_key(|(_, p)| (priority(p), *p.id)),
        }
        .map(|(key, p)| (key, p.entity))
        .expect("a running land has a player");
        let player = match key {
            Some(_) => self
                .remote(key)
                .unwrap()
                .entity_mut(entity)
                .into_components_mut::<Recipient>()
                .unwrap(),
            None => Recipient::release_state(self.here.get_mut(entity).unwrap()),
        };
        (
            Collector {
                owner: *player.id,
                rolls,
                data,
                catalog,
                stats: player.stats,
                feet: player.actor.feet,
            },
            (player.bag.into_inner(), player.focus.into_inner()),
        )
    }
}

/// One recipient and one random stream for a batch of drops. Borrow the
/// inventory mutably only for a delivery, never for an attraction check.
pub(super) struct Collector<'a> {
    pub owner: PlayerId,
    pub rolls: &'a mut LootRolls,
    pub data: &'a PipData,
    pub catalog: &'a Catalog,
    pub stats: &'a Vitals,
    pub feet: Vec2,
}

impl Drop {
    pub(super) fn item(&self, catalog: &Catalog) -> Id {
        catalog
            .find(self.kind, &self.id, self.variant)
            .expect("validated room loot")
    }
}

impl Collector<'_> {
    pub(super) fn credit(
        &mut self,
        drop: &Drop,
        id: Id,
        bag: &mut Inventory,
        now: std::time::Duration,
        focus: &mut Focus,
        reveal_hidden: bool,
    ) -> Result<ItemTaken, crate::inventory::Refused> {
        // An accessory starts intact, but breaking its container still matters.
        let condition = if self.catalog.get(id).role == Role::Accessory {
            drop.condition_mult
        } else {
            drop.condition * drop.condition_mult
        };
        let pickup = ItemTaken {
            owner: self.owner,
            id,
            count: drop.count,
            feet: Some(self.feet),
        };
        pickup.acquire(
            (self.catalog, self.data),
            (self.stats, bag),
            now,
            focus,
            Acquisition::Drop {
                condition,
                reveal_hidden,
                rolls: self.rolls,
            },
        )?;
        Ok(pickup)
    }
}

impl Receipts<'_> {
    pub(super) fn lose_object(
        &mut self,
        room: &mut Room,
        index: usize,
        scale: (f32, f32),
        limits: &mut BTreeMap<String, u32>,
        collector: &mut Collector,
        (bag, focus): (&mut Inventory, &mut Focus),
    ) {
        let source = &room.objects[index];
        if source.is_loot_container() {
            // A falling chest spends its loot, but triggers no ambush or lock event.
            let mut contents = Vec::new();
            let mut ambush = None;
            if source.has_loot() {
                Search::new(
                    &mut collector.rolls.rng(),
                    (index, source.center.into()),
                    scale,
                    limits,
                    collector.data,
                    collector.stats,
                    Destination::Previous(&mut contents, &mut ambush),
                )
                .empty(
                    room,
                    Opener {
                        stats: collector.stats,
                        bag,
                        catalog: collector.catalog,
                    },
                    false,
                );
            }
            let source = &mut room.objects[index];
            source.opened = true;
            source.clear_security();
            for drop in contents {
                self.recover_drop(&drop, collector, (bag, focus));
            }
        }
        room.objects[index].fall_in_pit();
    }

    /// A real pit immediately delivers its contents, independent of how the
    /// item was placed, carrying limits, or the automatic-pickup settings.
    pub(super) fn recover_drop(
        &mut self,
        drop: &Drop,
        collector: &mut Collector,
        recipient: (&mut Inventory, &mut Focus),
    ) {
        let id = drop.item(collector.catalog);
        self.receive(drop, collector, recipient, id, false);
    }

    fn receive(
        &mut self,
        drop: &Drop,
        collector: &mut Collector,
        (bag, focus): (&mut Inventory, &mut Focus),
        id: Id,
        reveal_hidden: bool,
    ) -> bool {
        match collector.owner {
            #[cfg(feature = "coop")]
            owner
                if let Some(host) = &mut self.host
                    && let Some(pickup) = drop.host_pickup(owner, id, collector.data) =>
            {
                host.write(pickup);
            }
            _ => {
                let now = self
                    .time
                    .as_deref()
                    .map_or(std::time::Duration::ZERO, |time| time.elapsed());
                match collector.credit(drop, id, bag, now, focus, reveal_hidden) {
                    Ok(pickup) => self.taken.write(pickup),
                    Err(reason) => {
                        eprintln!("Could not pick up {}: {reason:?}", drop.art_name());
                        return false;
                    }
                };
            }
        }
        // Ownership can predate the pickup (e.g. equipment grants). The
        // land's take script records its own first successful acquisition.
        if drop.kind != GoodKind::Armor {
            self.triggers
                .write(Trigger::Take(drop.id.clone(), collector.owner));
        }
        if let LootOrigin::Limited(limit) = &drop.origin {
            self.triggers.write(Trigger::LimitPicked(limit.clone()));
        }
        true
    }
}

pub(super) fn collect(
    mut commands: Commands,
    (room, journey): (Res<Room>, Res<Journey>),
    (data, mut rolls, mut receipts): (Res<PipData>, ResMut<LootRolls>, Receipts),
    mut drops: Query<(Entity, &mut Drop)>,
    catalog: Res<Catalog>,
    time: Res<Time<Fixed>>,
    mut players: Query<Recipient>,
) {
    let dt = time.delta_secs();
    for mut p in &mut players {
        if p.actor.grounded_jump_pressed
            && !room.base
            && let Some((id, count)) = p.stats.lose_supplies(5., &mut p.bag)
        {
            let spec = LootSpec::item(&data, &data.entry(catalog.get(id)).id, count);
            commands.spawn(Drop::discarded(
                spec,
                p.actor.center(&room),
                &mut rolls.rng(),
            ));
            let line = p.focus.notify("info/itemLose");
            line.item = Some(id);
            line.value = Some(count);
        }
    }
    if drops.is_empty() {
        return;
    }
    let sweep = journey.sweeping_prizes(&room);
    let settling = journey.land.travel.is_some() && room.cleared_trial();
    // Sample reach once per participant; keep each updated load alongside
    // the live bag so later drops in this step include any supplied ammo.
    let mut party = players
        .iter_mut()
        .map(|p| {
            let center = p.actor.center(&room);
            (p, center, None)
        })
        .collect::<smallvec::SmallVec<[_; 2]>>();
    for (entity, mut drop) in &mut drops {
        // Displays and manually discarded items have no automatic pickup clock.
        if drop.policy != PickupPolicy::Automatic && drop.requests.is_empty() {
            continue;
        }
        drop.advance_pickup_wait(dt);
        // Resolve before moving or consuming the item. ECS iteration order must
        // never decide between two eligible players, even during attraction.
        let holder = party.iter().find_map(|(p, ..)| {
            (p.stats.active() && p.focus.carried == Some(entity)).then_some(*p.id)
        });
        let winner = party
            .iter_mut()
            .filter_map(|(p, torso, mass)| {
                let owner = *p.id;
                if !p.stats.active() || holder.is_some_and(|id| id != owner) {
                    return None;
                }
                let manual = drop.requested(owner);
                let action = drop.pickup_action(
                    *torso,
                    p.focus.pickup_time,
                    p.actor.rat_form(),
                    manual,
                    sweep && !drop.prize,
                )?;
                // Defer one-time scripts until the destination story clock exists.
                if settling && drop.prize
                    || (journey.land.travel.is_some() || p.stats.emergency())
                        && journey.land.region.on_take.contains_key(&drop.id)
                {
                    return None;
                }
                let id = drop.item(&catalog);
                if !manual && !p.accepts(&drop, id, &data, &catalog, mass.as_ref()) {
                    return None;
                }
                let attract = matches!(action, PickupAction::Attract(_));
                let distance = bevy::math::FloatOrd(torso.distance_squared(drop.center()));
                Some(((!manual, attract, distance, owner), p, mass, id, action))
            })
            .min_by_key(|(priority, ..)| *priority);
        let Some(((auto, .., owner), p, mass, id, action)) = winner else {
            if !drop.requests.is_empty() || drop.attraction > 0. {
                drop.cancel_pickup();
            }
            continue;
        };
        if let PickupAction::Attract(delta) = action {
            for (p, ..) in &mut party {
                if p.focus.carried == Some(entity) {
                    p.focus.forget(entity);
                }
            }
            drop.grounded = false;
            drop.attraction += dt;
            drop.velocity = delta * ((1. - 0.8_f32.powf(dt * REFERENCE_HZ)) / dt);
            continue;
        }
        let mut collector = Collector {
            owner,
            rolls: &mut rolls,
            data: &data,
            catalog: &catalog,
            stats: p.stats,
            feet: p.actor.feet,
        };
        if !receipts.receive(
            &drop,
            &mut collector,
            (&mut p.bag, &mut p.focus),
            id,
            !auto && p.stats.progress.rules.limited_weight,
        ) {
            drop.policy = PickupPolicy::Manual;
            drop.cancel_pickup();
            continue;
        }
        if p.stats.progress.rules.limited_weight {
            *mass = Some(p.bag.mass(&catalog, &data));
        }
        for (p, ..) in &mut party {
            p.focus.forget(entity);
        }
        commands.entity(entity).despawn();
    }
}

#[cfg(test)]
#[path = "../../tests/unit/play/loot.rs"]
mod tests;
