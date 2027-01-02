//! Sats, SatsCel and UnitPlayer.run. Planning reserves action points.
//! The ordinary attack systems settle each use.
use super::*;
use crate::{
    catalog::Id,
    creature::LowProfile,
    pip_data::{PipData, SATS_MAX_OD, SATS_REGEN, SatsSpec},
};
use std::collections::VecDeque;

mod input;
#[cfg(feature = "coop")]
pub(super) use input::live::streamed;
#[cfg(feature = "client")]
mod view;
#[cfg(feature = "client")]
pub(crate) use input::Planner;
#[cfg(feature = "client")]
pub(crate) use view::{BlastPreview, SatsView};

/// Detection range for concealed traps and devices, in pixels.
const TRAP_VISIBILITY: f32 = 300.;
const CHAIN_VISIBILITY: f32 = 180.;
const EXECUTION_RATE: f32 = 2.;

impl crate::room::Object {
    /// A story name can replace the hover label without changing combat
    /// rules. Both wooden and armored practice bodies use the training unit.
    pub(in crate::play) fn combat_profile(&self) -> &str {
        if self.kind == Kind::Training {
            &self.label
        } else {
            &self.id
        }
    }
}

pub(super) fn trap_visibility(object: &crate::room::Object) -> f32 {
    // Mine.tr == 5 is the chain mine.
    if object.kind == Kind::Mine && object.id == "zebmine" {
        CHAIN_VISIBILITY
    } else {
        TRAP_VISIBILITY
    }
}

fn ranged_look(
    room: &Room,
    player: &Player,
    target: Vec2,
    vision: f32,
    visibility: f32,
    demask: f32,
) -> bool {
    // Unit.look adds exposure after room attenuation but before weapon zoom.
    let range = (visibility * room.sight.range + demask) * vision / TILE;
    look(room, player, target, range, None)
}

/// Unit.look is positive out to four times its reference distance. Ranged
/// S.A.T.S. can look all around. Melee and discovery use a short rear reach
/// and lose range when looking steeply down. All distances here are in tiles.
pub(super) fn look(
    room: &Room,
    player: &Player,
    target: Vec2,
    mut range: f32,
    rear: Option<f32>,
) -> bool {
    let facing = f32::from(player.facing);
    let eye = player.feet + player.size(room) * vec2(facing * 0.25, 0.75);
    let d = target - eye;
    let distance2 = d.length_squared();
    if let Some(reach) = rear {
        if d.x * facing < 0. && distance2 > reach * reach {
            return false;
        }
        if d.y < -d.x.abs() {
            range *= 0.5 + 0.5 * (d.x / d.y).abs();
        }
    }
    if range <= 0. || distance2 > (4. * range).powi(2) {
        return false;
    }
    let n = swing::samples(eye, target);
    (1..n).all(|i| {
        room.ray_blocker(eye.lerp(target, i as f32 / n as f32))
            .is_none()
    })
}

/// A swing or a burst can outlive the order that started it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OrderId(u64);

#[derive(Clone, Copy)]
struct Order {
    id: OrderId,
    target: Option<Entity>,
    point: Vec2,
    reserved: f32,
    left: u8,
    melee: bool,
    started: bool,
}

impl SatsSpec {
    fn reservation(&self, confidence: f32) -> Option<f32> {
        let cost = self.cost / confidence;
        (self.shots > 0 && cost.is_finite() && cost > 0.).then_some(cost)
    }
}

// SatsCel.run tracks the current body center. A crouching actor retains
// its standing sprite anchor even though its hittable center has moved.
type Subject<'a> = (&'a Prop, (&'a Position, Option<&'a LowProfile>), &'a Health);

#[derive(Component, Clone)]
pub struct Sats {
    available: f32,
    gear: Option<Id>,
    orders: VecDeque<Order>,
    planning: bool,
    recovering: bool,
    settle: f32,
    revision: u64,
    screen: input::Screen,
}

impl Default for Sats {
    fn default() -> Self {
        Self {
            available: SATS_MAX_OD,
            gear: None,
            orders: default(),
            planning: false,
            recovering: false,
            settle: 0.,
            revision: 0,
            screen: default(),
        }
    }
}

impl Sats {
    pub(super) fn full(stats: &Vitals) -> Self {
        Self {
            available: stats.bonuses.value("maxOd", SATS_MAX_OD),
            ..default()
        }
    }

    pub fn planning(&self) -> bool {
        self.planning
    }
    pub fn points(&self) -> f32 {
        self.available + self.orders.iter().map(|o| o.reserved).sum::<f32>()
    }
    pub fn queued(&self) -> usize {
        self.orders.len()
    }
    pub fn available(&self) -> f32 {
        self.available
    }

    #[cfg(feature = "client")]
    pub(crate) fn set_available(&mut self, available: f32) {
        self.available = available;
    }

    pub(crate) fn aiming_at(&self) -> Option<Vec2> {
        self.orders.front().map(|o| o.point)
    }

    pub(super) fn aimed_entity(&self) -> Option<Entity> {
        self.orders.front().and_then(|order| order.target)
    }

    pub(super) fn ready(&self) -> bool {
        self.settle <= 0. && !self.orders.is_empty() && !self.planning
    }

    /// Only the executing weapon borrows the faster clock. Keep authored
    /// durations intact for reload transfers, burst spacing and animation.
    pub(crate) fn weapon_frames(&self, gear: Id, frames: f32) -> f32 {
        if self.for_weapon(gear) && !self.planning && (!self.orders.is_empty() || self.recovering) {
            frames * EXECUTION_RATE
        } else {
            frames
        }
    }

    pub(super) fn for_weapon(&self, gear: Id) -> bool {
        self.gear == Some(gear)
    }

    pub(crate) fn switch_time(&self, target: Id, dt: std::time::Duration) -> std::time::Duration {
        if self.for_weapon(target) && !self.planning && !self.orders.is_empty() {
            dt.mul_f32(EXECUTION_RATE)
        } else {
            dt
        }
    }

    pub fn begin(&mut self, gear: Id) {
        self.clear();
        self.revision = self.revision.wrapping_add(1);
        self.gear = Some(gear);
        self.planning = true;
    }

    pub fn select(
        &mut self,
        target: Option<Entity>,
        point: Vec2,
        spec: &SatsSpec,
        confidence: f32,
    ) -> bool {
        let Some(cost) = spec.reservation(confidence) else {
            return false;
        };
        if !self.planning || cost > self.available() {
            return false;
        }
        self.revision = self.revision.wrapping_add(1);
        // Reserve the whole SatsCel once. Rechecking a rounded fraction
        // against the total after each shot can drop a fully paid last round.
        self.available -= cost;
        self.orders.push_back(Order {
            id: OrderId(self.revision),
            target,
            point,
            reserved: cost,
            left: spec.shots,
            melee: spec.melee,
            started: false,
        });
        true
    }

    pub fn undo(&mut self) {
        if !self.planning {
            return;
        }
        self.revision = self.revision.wrapping_add(1);
        if let Some(order) = self.orders.pop_back() {
            self.available += order.reserved;
        }
        if self.orders.is_empty() {
            self.confirm();
        }
    }

    pub fn confirm(&mut self) {
        self.planning = false;
        // setCel clears Weapon.ready. The first reference step reacquires aim.
        self.settle = 1.;
    }

    pub fn clear(&mut self) {
        self.refund_orders();
        self.recovering = false;
    }

    fn refund_orders(&mut self) {
        // Swings normally pay on recovery. Cancelling the plan cannot
        // undo the stroke already in flight.
        if let Some(order) = self.orders.front()
            && order.melee
            && order.started
        {
            self.used(order.id, false);
        }
        self.available = self.points();
        self.orders.clear();
        self.planning = false;
        self.settle = 0.;
    }

    /// An exit carries the stroke or timed burst in progress, never the
    /// next trigger pull. The old target belongs to the room we left.
    pub(super) fn cross_room(&mut self, delta: Vec2, burst: Option<(OrderId, u8)>) {
        if self.planning {
            self.clear();
            return;
        }
        let Some(mut order) = self.orders.pop_front() else {
            return;
        };
        let shots = if order.melee && order.started {
            1
        } else {
            burst
                .filter(|(id, _)| *id == order.id)
                .map_or(0, |(_, n)| n.min(order.left))
        };
        self.refund_orders();
        let keep = order.reserved * f32::from(shots) / f32::from(order.left);
        self.available += order.reserved - keep;
        if shots > 0 {
            order.point += delta;
            order.target = None;
            order.left = shots;
            order.reserved = keep;
            self.orders.push_back(order);
        }
    }

    pub(super) fn refill_for_transition(&mut self, stats: &Vitals) {
        self.clear();
        self.available = stats.bonuses.value("maxOd", SATS_MAX_OD);
    }

    pub(super) fn current_order(&self) -> Option<OrderId> {
        self.orders.front().map(|order| order.id)
    }

    pub(super) fn start_swing(&mut self) -> Option<OrderId> {
        let first = self.orders.front_mut()?;
        first.started = true;
        Some(first.id)
    }

    /// Settle only the order that actually caused this shot or swing.
    pub(super) fn used(&mut self, id: OrderId, can_repeat: bool) {
        let Some(first) = self.orders.front_mut().filter(|first| first.id == id) else {
            return;
        };
        // The order pays on contact, before MagazineStep advances the
        // final shot's recovery and any already requested reload.
        self.recovering = true;
        first.reserved -= first.reserved / f32::from(first.left);
        if can_repeat && first.left > 1 {
            first.left -= 1;
            // A burst stays committed. Each new stroke of a powered
            // blade must reacquire its own reachable grip first.
            first.started = !first.melee;
        } else {
            self.available += first.reserved;
            self.orders.pop_front();
        }
    }
}

// Only unavailable states (4..6) forbid planning. An empty magazine with
// reserve stock, a jam or a reload can be resolved during execution.
fn unavailable(
    bag: &Inventory,
    stats: &Vitals,
    id: Id,
    catalog: &Catalog,
    data: &PipData,
) -> Option<(&'static str, Option<Id>)> {
    let def = catalog.get(id);
    let name = def.name.as_ref();
    if bag.durability(id) == Some(0.) {
        return Some(("info/brokenWeapon", Some(id)));
    }
    if bag.jammed(id) {
        return None;
    }
    if data.toss.contains_key(name)
        && let Some(stack) = catalog.find(GoodKind::Item, name, 0)
        && bag.quantity(stack) == 0
    {
        return Some(("info/noAmmo", Some(stack)));
    }
    let entry = data.entry(def);
    let mag = entry.magazine(def.variant);
    if entry.uses_reserves()
        && mag.needs_reload(bag.loaded(id))
        && let Some(ammo) = bag.ammo_id(id)
        && bag.quantity(ammo) < mag.cost
    {
        return Some(("info/noAmmo", Some(ammo)));
    }
    // Weapon.status checks the current energy reserve. Long-term magic
    // strain is a separate check made by WMagic.attack when the cast fires.
    if let Some((shot, _)) = data.ranged_emitter(def)
        && !shot.cast.is_empty()
        && !spell::Cost::new(stats, shot.magic, shot.mana).has_energy(stats)
    {
        return Some(("info/overMana", None));
    }
    None
}

fn permitted(room: &Room, stats: &Vitals) -> bool {
    !room.base && !stats.alicorn
}

pub(super) fn step(
    mut players: Query<(&Inventory, &Vitals, &mut Sats)>,
    (time, data, catalog): (Res<Time<Fixed>>, Res<PipData>, Res<Catalog>),
    room: Res<Room>,
    props: Query<Subject>,
) {
    let data = &*data;
    for (bag, stats, mut sats) in &mut players {
        if sats.planning {
            continue;
        }
        let dt = time.delta_secs() * REFERENCE_HZ;
        if sats.recovering && !bag.weapon_busy() {
            sats.recovering = false;
        }
        // Plan against the destination. Neither the outgoing weapon nor the
        // empty hand between phases should invalidate an order for that target.
        let equipped = bag
            .selected()
            .filter(|&id| data.sats_for(catalog.get(id)).is_some());
        if sats.gear != equipped {
            sats.clear();
            sats.gear = equipped;
        }
        if !stats.active() || stats.pip_off() {
            sats.clear();
        } else if let Some(first) = sats.orders.front()
            && !(first.melee && first.started)
            && equipped.is_none_or(|id| unavailable(bag, stats, id, &catalog, data).is_some())
        {
            // A powered swing spends its cell at the start but pays AP at
            // the end. Finish that stroke before refunding the unplayable
            // queue, and retain the last successful shot's recovery clock.
            sats.refund_orders();
        }
        while let Some(first) = sats.orders.front_mut() {
            let Some(entity) = first.target else {
                break;
            };
            if let Ok((prop, pose, hp)) = props.get(entity) {
                // SatsCel keeps tracking while a melee wielder approaches.
                // WClub.ready checks the actual grip when a stroke starts.
                if let Some((center, _)) = room.objects[prop.0].impact_bounds(pose, Some(hp), None)
                {
                    first.point = center;
                    break;
                }
                if first.started {
                    let (pos, _) = pose;
                    first.point = pos.0;
                    break;
                }
            }
            // Sats.getReady lets a committed burst finish even if its first
            // shot destroyed the target. Keep its last aim if no body remains.
            if first.started {
                first.target = None;
                break;
            }
            // Sats.unsetCel(true) releases an unstarted order in full.
            let refund = first.reserved;
            sats.orders.pop_front();
            sats.available += refund;
        }
        if sats.orders.is_empty() {
            let cap = stats.bonuses.value("maxOd", SATS_MAX_OD);
            if sats.available < cap {
                sats.available = (sats.available + SATS_REGEN * dt).min(cap);
            }
        } else if sats.settle > 0. && !bag.is_switching() {
            sats.settle -= dt * EXECUTION_RATE;
        }
    }
}

#[test]
fn sats_and_trap_discovery_have_distinct_reach_and_facing() {
    let mut room = crate::creature::tests::arena();
    room.columns = 48;
    room.tiles
        .resize((room.columns * room.rows) as usize, default());
    let player = Player::new(vec2(4., 1.));
    let behind = vec2(1., 2.);
    let ahead = vec2(28., 2.);
    assert!(!hazards::discover(&room, &player, behind, TRAP_VISIBILITY));
    assert!(ranged_look(&room, &player, behind, 1., TRAP_VISIBILITY, 0.));
    assert!(hazards::discover(&room, &player, ahead, TRAP_VISIBILITY));
    assert!(!hazards::discover(&room, &player, ahead, CHAIN_VISIBILITY));
    assert!(!ranged_look(
        &room,
        &player,
        ahead,
        1.,
        CHAIN_VISIBILITY,
        0.
    ));
    assert!(ranged_look(&room, &player, ahead, 2., CHAIN_VISIBILITY, 0.));
    assert!(ranged_look(
        &room,
        &player,
        ahead,
        1.,
        CHAIN_VISIBILITY,
        200.
    ));

    room.tiles[(room.columns * 2 + 10) as usize].solid = true;
    assert!(!ranged_look(
        &room,
        &player,
        ahead,
        2.,
        CHAIN_VISIBILITY,
        0.
    ));
    assert!(!hazards::discover(&room, &player, ahead, TRAP_VISIBILITY));
}

#[test]
fn an_exact_budget_funds_the_last_round_and_an_interrupted_burst_refunds_only_unused_ap() {
    let burst = SatsSpec {
        cost: 32.,
        shots: 20,
        precision: 8.,
        anti_precision: 0.,
        deviation: 8.,
        vision: 1.,
        melee: false,
        hide_chance: false,
    };
    let plan = |spec: &SatsSpec| {
        let mut sats = Sats {
            available: spec.cost,
            planning: true,
            ..default()
        };
        assert!(sats.select(None, Vec2::ZERO, spec, 1.));
        sats
    };
    let mut sats = plan(&burst);
    assert!(!sats.select(None, Vec2::ZERO, &burst, 1.));
    assert_eq!(sats.points(), 32.);
    sats.undo();
    assert_eq!(sats.available(), 32.);
    assert!(!sats.planning());

    let mut sats = plan(&burst);
    sats.confirm();
    let first = sats.current_order().unwrap();
    sats.used(first, true);
    assert_eq!(sats.points(), 30.4);
    assert_eq!(sats.available(), 0.);
    sats.clear();
    assert_eq!(sats.available(), 30.4);

    sats.planning = true;
    let mut next = burst;
    next.cost = 30.4;
    assert!(sats.select(None, Vec2::Y, &next, 1.));
    sats.confirm();
    sats.used(first, true);
    assert_eq!(sats.points(), 30.4);
    let second = sats.current_order().unwrap();
    for _ in 0..next.shots {
        assert_eq!(sats.queued(), 1);
        sats.used(second, true);
    }
    assert_eq!(sats.queued(), 0);
    assert_eq!(sats.points(), 0.);
    sats.clear();
    assert_eq!(sats.points(), 0.);

    let mut sats = plan(&SatsSpec {
        melee: true,
        shots: 4,
        ..burst
    });
    sats.confirm();
    let stroke = sats.start_swing().unwrap();
    sats.cross_room(Vec2::X, None);
    assert_eq!(sats.aiming_at(), Some(Vec2::X));
    assert_eq!(sats.available(), 24.);
    sats.used(stroke, true);
    assert_eq!(sats.queued(), 0);
    assert_eq!(sats.available(), 24.);
}

#[test]
fn travel_refill_uses_current_cap_and_keeps_old_order_ids_retired() {
    use crate::progression::{Contribution, Operation, Step};

    let mut stats = Vitals::new(PipData::default().physiology);
    stats.bonuses.add_effect(Contribution {
        #[cfg(feature = "client")]
        source: "test",
        target: "maxOd",
        step: Step(Operation::Add, 25.),
    });
    let spec = SatsSpec {
        cost: 4.,
        shots: 1,
        precision: 8.,
        anti_precision: 0.,
        deviation: 8.,
        vision: 1.,
        melee: false,
        hide_chance: false,
    };
    let mut sats = Sats {
        available: 10.,
        planning: true,
        ..default()
    };
    assert!(sats.select(None, Vec2::ZERO, &spec, 1.));
    let retired = sats.current_order().unwrap();
    sats.refill_for_transition(&stats);
    assert_eq!(sats.available(), SATS_MAX_OD + 25.);
    assert_eq!(sats.queued(), 0);
    assert!(!sats.planning());
    sats.planning = true;
    assert!(sats.select(None, Vec2::X, &spec, 1.));
    sats.used(retired, true);
    assert_eq!(sats.queued(), 1);
    assert_eq!(sats.points(), SATS_MAX_OD + 25.);
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled weapon and encounter data"]
fn sats_tracks_crouch_and_stand_then_refunds_an_unstarted_order() {
    use bevy::ecs::system::RunSystemOnce;
    let (mut world, _, target, center) = strike::mortal_target();
    let catalog = world.resource::<Catalog>();
    let mut bag = Inventory::new_game(catalog, true);
    bag.finish_switch();
    let gear = bag.held().unwrap();
    let gun = world
        .resource::<PipData>()
        .sats_for(catalog.get(gear))
        .unwrap();
    let mut sats = Sats::default();
    let before = sats.available();
    sats.begin(gear);
    assert!(sats.select(Some(target), center, gun, 1.));
    sats.confirm();
    *crate::local_mut::<Sats>(&mut world) = sats;
    let player = world
        .query_filtered::<Entity, With<Player>>()
        .single(&world)
        .unwrap();
    world.entity_mut(player).insert(bag);
    world.resource_mut::<Room>().objects[0].size = [1., 3.];

    world.entity_mut(target).insert(LowProfile(1.));
    world.run_system_once(step).unwrap();
    assert_eq!(
        crate::local::<Sats>(&world).aiming_at(),
        Some(center - Vec2::Y)
    );
    world.entity_mut(target).remove::<LowProfile>();
    world.run_system_once(step).unwrap();
    assert_eq!(crate::local::<Sats>(&world).aiming_at(), Some(center));
    world.get_mut::<Health>(target).unwrap().0 = 0.;
    world.run_system_once(step).unwrap();
    let sats = crate::local::<Sats>(&world);
    assert_eq!(sats.queued(), 0);
    assert_eq!(sats.available(), before);
}
