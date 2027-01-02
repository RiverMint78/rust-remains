//! Mine.control samples feet in room coordinates. Solid cover also stops
//! the sensor here, before the mine can consume a Light Step sample.
use super::*;
use crate::pip_data::TossSpec;
use bevy::math::FloatOrd;

pub(in crate::play) const PLAYER: i32 = 100;
const WAKE: f32 = 100.;
// Ten four-frame checks in Mine.control, now counted only while exposed.
const LIGHT_STEP: f32 = 40.;

// A shared trigger fires once. A tie must not depend on ECS iteration order.
pub(in crate::play) fn priority(id: PlayerId, actor: &Player, at: Vec2) -> (FloatOrd, PlayerId) {
    (FloatOrd(actor.feet.distance_squared(at)), id)
}

// Mine rolls damage once. Only Location.createUnit also calls setLevel;
// WThrow creates an unlevelled charge with its own skill and sapper bonuses.
pub(in crate::play) fn mine_damage(base: f32, level: f32, roll: f32) -> f32 {
    base * (0.85 + 0.3 * roll) * (1. + 0.1 * (level - 10.).max(0.))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::play) enum Trip {
    Player(PlayerId),
    Other,
}

#[derive(Clone)]
pub(in crate::play) struct Sensor {
    wake: f32,
    lift_roll: ContactClock,
    exposure: f32,
}

impl Default for Sensor {
    fn default() -> Self {
        // Mine.setNull runs when a room becomes active.
        Self {
            wake: WAKE / 2.,
            lift_roll: ContactClock(fastrand::u8(0..5) as f32),
            exposure: 0.,
        }
    }
}

impl Sensor {
    pub(in crate::play) fn reenter(&mut self, reload: f32) {
        // Mine.setNull resets the wake delay. Mine.control still waits for
        // any remaining reload before sampling targets or levitation.
        self.wake = (WAKE / 2.).max(reload);
    }

    pub(in crate::play) fn placed() -> Self {
        // A newly created Unit has its full wake delay. WThrow's shorter
        // reload timer runs concurrently, including for remote charges.
        Self {
            wake: WAKE,
            ..Self::default()
        }
    }

    pub(in crate::play) fn check<'a>(
        &mut self,
        frames: f32,
        (room, residents): (&Room, &devices::Residents),
        spec: &TossSpec,
        feet: Vec2,
        faction: i32,
        lifted: bool,
        players: impl Iterator<Item = (PlayerId, &'a Player, &'a Vitals)>,
    ) -> Option<Trip> {
        self.check_with(frames, spec, feet, faction, lifted, |scan| {
            // Location.addPlayer follows the room's residents.
            if residents.near_placement(room, scan) {
                return Some(Trip::Other);
            }
            players
                .filter(|(_, actor, stats)| {
                    stats.active()
                        && scan.contains(room, actor.feet)
                        && scan.trips(PLAYER, stats.trap_tier(), stats.bonuses.vulnerability(8))
                })
                .min_by_key(|(id, actor, _)| priority(*id, actor, feet))
                .map(|(id, ..)| Trip::Player(id))
        })
    }

    pub(in crate::play) fn check_with(
        &mut self,
        frames: f32,
        spec: &TossSpec,
        feet: Vec2,
        faction: i32,
        lifted: bool,
        near: impl FnOnce(&mut Scan) -> Option<Trip>,
    ) -> Option<Trip> {
        let armed = frames - self.wake;
        self.wake = (-armed).max(0.);
        if armed <= 0. || spec.sensor <= 0. {
            return None;
        }
        let mut scan = Scan {
            origin: feet,
            range: spec.sensor / TILE,
            faction,
            emp: spec.kind == 8,
            exposure: &mut self.exposure,
            frames: armed,
        };
        if let Some(trip) = near(&mut scan) {
            return Some(trip);
        }
        (self.lift_roll.sample(armed, 10.) && lifted && fastrand::f32() < 0.1)
            .then_some(Trip::Other)
    }
}

pub(in crate::play) struct Scan<'a> {
    origin: Vec2,
    range: f32,
    faction: i32,
    emp: bool,
    exposure: &'a mut f32,
    frames: f32,
}

impl Scan<'_> {
    pub(in crate::play) fn contains(&self, room: &Room, feet: Vec2) -> bool {
        feet.cmpgt(self.origin - vec2(1., 0.4) * self.range).all()
            && feet.cmplt(self.origin + Vec2::splat(self.range)).all()
            && room.line_open(blast_center(self.origin), blast_center(feet))
    }

    pub(in crate::play) fn trips(&mut self, side: i32, tier: u8, emp: f32) -> bool {
        if side == 0 || side == self.faction || tier == 0 || self.emp && emp <= 0. {
            return false;
        }
        if tier == 1 {
            if side != PLAYER {
                return self.faction == PLAYER;
            }
            // Multiple eligible bodies still expose this mine only once per step.
            *self.exposure += std::mem::take(&mut self.frames);
            return *self.exposure > LIGHT_STEP;
        }
        true
    }
}

pub(in crate::play) fn blast_center(feet: Vec2) -> Vec2 {
    feet + Vec2::Y * (3. / TILE)
}

#[test]
fn mines_compare_feet_and_trap_tiers_across_factions() {
    let room = Room::test_grid(5, 5);
    let origin = vec2(2., 2.);
    let mut scan = Scan {
        origin,
        range: 1.,
        faction: 2,
        emp: false,
        exposure: &mut 0.,
        frames: 1.,
    };
    let near = |offset| scan.contains(&room, origin + offset);
    assert!(near(vec2(0.99, 0.99)));
    assert!(near(vec2(-0.99, -0.39)));
    assert!(!near(vec2(0., -0.4)));
    assert!(!near(Vec2::X) && !near(Vec2::Y));
    assert!(!scan.trips(0, 2, 1.) && !scan.trips(2, 2, 1.));
    assert!(!scan.trips(4, 0, 1.) && !scan.trips(4, 1, 1.));
    assert!(scan.trips(4, 2, 0.));
    scan.emp = true;
    assert!(!scan.trips(4, 2, 0.));
    assert!(!scan.trips(PLAYER, 1, 0.));
    assert!(!scan.trips(PLAYER, 1, 1.));
    scan.faction = PLAYER;
    assert!(!scan.trips(PLAYER, 2, 1.));
    assert!(scan.trips(4, 1, 1.));
}

#[test]
fn mine_proximity_stops_at_solid_cover_until_it_opens() {
    let mut room = crate::creature::tests::arena();
    let scan = Scan {
        origin: vec2(2.5, 1.),
        range: 2.5,
        faction: PLAYER,
        emp: false,
        exposure: &mut 0.,
        frames: 1.,
    };
    let barrier = room.columns as usize + 3;
    let across = vec2(4.5, 1.);
    room.tiles[barrier].solid = true;
    assert!(scan.contains(&room, vec2(1., 1.)));
    assert!(!scan.contains(&room, across));
    room.tiles[barrier].solid = false;
    assert!(scan.contains(&room, across));
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled mine specs"]
fn mine_wakes_mid_step_and_counts_only_exposed_time() {
    let spec = &crate::content::PIP.toss["mine"];
    for (mut sensor, delay) in [(Sensor::default(), 50.), (Sensor::placed(), 100.)] {
        let mut scan = |frames, exposed| {
            sensor.check_with(frames, spec, Vec2::ZERO, 2, false, |s| {
                (exposed && (s.trips(PLAYER, 1, 1.) || s.trips(PLAYER, 1, 1.)))
                    .then_some(Trip::Other)
            })
        };
        assert!(scan(delay - 0.1, true).is_none());
        assert!(scan(0.2, true).is_none());
        assert!(scan(40., false).is_none());
        assert!(scan(39.85, true).is_none());
        assert!(scan(0.1, true).is_some());
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires camp training targets"]
fn mines_prefer_a_live_training_target_to_the_player() {
    use bevy::ecs::system::SystemState;
    let game = crate::content::test_game();
    let camp = crate::content::test_land("rbl");
    let mut room = crate::creature::tests::arena();
    let dummy = camp
        .rooms
        .values()
        .flat_map(|r| &r.objects)
        .find(|o| o.kind == Kind::Training)
        .unwrap()
        .clone();
    room.objects.push(dummy);
    let mut world = World::new();
    world.insert_resource(
        game.decode::<crate::creature::CreatureData>("creatures")
            .unwrap(),
    );
    let position = vec2(3., 2.);
    let id = world.spawn((Prop(0), Position(position), Health(0.))).id();
    let mut state = SystemState::<devices::Residents>::new(&mut world);
    let pip = &crate::content::PIP;
    let player = Player::new(position);
    let mut vitals = Vitals::new(default());
    vitals.health = 100.;
    let mut trip = |world: &mut World| {
        let residents = state.get_mut(world).unwrap();
        let mut sensor = Sensor {
            wake: 0.,
            ..default()
        };
        sensor.check(
            REFERENCE_HZ / crate::SIMULATION_HZ as f32,
            (&room, &residents),
            &pip.toss["zebmine"],
            position,
            2,
            false,
            [
                (PlayerId(2), &player, &vitals),
                (PlayerId(1), &player, &vitals),
            ]
            .into_iter(),
        )
    };
    assert!(matches!(trip(&mut world), Some(Trip::Player(PlayerId(1)))));
    world.entity_mut(id).insert(Health(1.));
    assert!(matches!(trip(&mut world), Some(Trip::Other)));
}
