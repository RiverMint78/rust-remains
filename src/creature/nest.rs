//! UnitBloatEmitter limits its living offspring, then releases a final group.
//! Slots can be reused. Lifetime production and wound milestones belong to
//! the nest itself, so healing or returning to the room cannot refill it.
use super::*;
use crate::{
    play::Journey,
    room::{
        Brood, Object,
        population::{ant_max, bloat_pool},
    },
};

const BROOD: u8 = 5;
const NATURAL: u8 = 2 * BROOD;
const INTERVAL: u8 = 101;
const JITTER: u8 = INTERVAL / 5;
const HURT_GROUPS: u8 = 4;
const PER_GROUP: u8 = 2;
const DRONES: u8 = 8;
const ANTS: [&str; 3] = ["ant1", "ant2", "ant3"];

impl Stats {
    pub(super) fn nest(&self) -> bool {
        is_nest(&self.id)
    }
}

pub(crate) fn is_nest(id: &str) -> bool {
    matches!(id, "eant" | "ebloat")
}

impl Brood {
    fn limit(self) -> u8 {
        NATURAL + self.thresholds * PER_GROUP
    }

    // Wounds extend the lifetime budget only. All offspring use the
    // original alert, cooldown and living-slot checks, even on a heavy hit.
    fn advance(&mut self, awake: bool, hp: f32, full: f32) -> bool {
        // Roll once on first alert. A blocked hatch stays ready without rerolling.
        if let Some(wait) = self.wait.as_mut() {
            *wait = wait.saturating_sub(1);
        } else if awake {
            self.wait = Some(fastrand::u8(0..=JITTER));
        }
        while self.thresholds < HURT_GROUPS
            && hp * f32::from(HURT_GROUPS + 1) <= full * f32::from(HURT_GROUPS - self.thresholds)
        {
            self.thresholds += 1;
        }
        awake && self.wait == Some(0) && self.spawned < self.limit()
    }

    fn released(&mut self) {
        self.spawned += 1;
        self.wait = Some(fastrand::u8(INTERVAL - JITTER..=INTERVAL + JITTER));
    }

    #[cfg(feature = "client")]
    pub(crate) fn valid(self) -> bool {
        self.thresholds <= HURT_GROUPS
            && self.spawned <= self.limit()
            && self.wait.is_none_or(|n| n <= INTERVAL + JITTER)
    }
}

impl Object {
    pub(crate) fn deployment_limit(&self) -> u8 {
        if self.kind != Kind::Creature {
            return 0;
        }
        if self.id == "bossraider1" {
            return DRONES;
        }
        self.actor.as_ref().map_or(0, |actor| actor.deployments)
    }

    // A deployed Vortex retains its own guide entry and loot. Its owner
    // supplies the combat group on both creation and save restoration.
    pub(crate) fn inherit_deployment(&mut self, owner: &Object) {
        if let Some(actor) = &mut self.actor {
            actor.deployed_by = Group::of(owner);
            actor.player_guard = actor.deployed_by == Some(Group::Player);
        }
    }

    pub(super) fn nest_tick(&self, index: usize, awake: bool, hp: f32) -> Option<Hatch> {
        let old = self.actor.as_ref()?.brood;
        let mut next = old;
        let ready = next.advance(awake, hp, self.full_health());
        (ready || next != old).then_some(Hatch::Tend(index, next, ready))
    }
}

#[test]
fn nest_budget_preserves_cadence_and_cannot_be_farmed_by_healing() {
    let mut brood = Brood::default();
    assert!(!brood.advance(false, 100., 100.));
    assert!(brood.wait.is_none());
    assert!((0..=JITTER).any(|_| brood.advance(true, 100., 100.)));
    // No room for this hatch. Try again without debiting the budget.
    assert!(brood.advance(true, 100., 100.));
    brood.released();
    let wait = brood.wait.unwrap();
    assert!((INTERVAL - JITTER..=INTERVAL + JITTER).contains(&wait));
    for _ in 1..wait {
        assert!(!brood.advance(true, 20., 100.));
    }
    assert_eq!(brood.limit(), 18);
    assert!(brood.advance(true, 100., 100.));
    brood.released();
    for _ in 0..INTERVAL + JITTER {
        assert!(!brood.advance(false, 1., 100.));
    }
    for _ in 0..u16::from(INTERVAL + JITTER) * 18 {
        if brood.advance(true, 1., 100.) {
            brood.released();
        }
    }
    assert_eq!(brood.spawned, 18);
    assert!(!brood.advance(true, 100., 100.));
    assert!(!brood.advance(true, 1., 100.));
}

impl Brain {
    /// UnitBloatEmitter uses findCel to release offspring and celUnit to
    /// bite. Sound through a wall can satisfy only the former.
    pub(super) fn tend_nest(&mut self, stats: &Stats, body: &Body, view: &mut Perception) -> bool {
        self.stun = self.stun.saturating_sub(1);
        if self.decision == 0 {
            self.awake = self.locate(stats, body, view).alert;
            self.decision = 10;
        }
        self.decision -= 1;
        self.awake
    }
}

#[test]
#[ignore = "requires compiled creature data"]
fn a_nest_can_release_a_brood_on_noise_but_needs_sight_to_bite() {
    let data = &crate::content::CREATURES;
    let mut room = super::tests::arena();
    for row in room.tiles.chunks_mut(8) {
        row[4].solid = true;
    }
    let body = Body::dry(&room, vec2(2., 1.), vec2(2., 3.));
    for id in ["ebloat", "eant"] {
        let stats = &data.entries[id].stats;
        let mut player = Player::new(vec2(6., 1.));
        let mut senses = Senses {
            noise: 400.,
            ..default()
        };
        let mut brain = Brain {
            facing: 1.,
            shock: 20,
            stun: 20,
            ..default()
        };
        let mut journey = Journey::default();
        let mut step = |brain: &mut Brain, player: &Player| {
            brain.tend_nest(
                stats,
                &body,
                &mut Perception {
                    population: &mut default(),
                    player,
                    bonuses: &Bonuses::default(),
                    senses: &mut senses,
                    journey: &mut journey,
                },
            )
        };
        assert!(stats.nest() && step(&mut brain, &player));
        assert!(!brain.tracking);
        player.feet = vec2(2.5, 1.);
        for _ in 0..10 {
            step(&mut brain, &player);
        }
        assert!(brain.tracking && brain.can_make_contact(stats));
    }
}

#[derive(Message)]
pub(super) enum Hatch {
    Reinforce(crate::play::ReserveCall),
    Tend(usize, Brood, bool),
    Release(usize),
    Deploy(usize, Vec2),
    Escort(usize, Vec2, i32),
    Batteries(usize),
    Interceptor(usize, Vec2, u8),
    Split(usize, Vec2),
    Revive(usize),
    Pursue(usize),
}

pub(crate) const MAX_CLUTCH: u8 = 4;

fn clutch(mother: &crate::room::Object) -> u8 {
    if mother.actor.as_ref().is_some_and(|a| a.hero > 0) {
        MAX_CLUTCH
    } else {
        2
    }
}

/// UnitBloat.dropLoot passes its quest identity only to the two smaller
/// forms. The ordinary brood carrier and its nest have independent slots.
pub(crate) fn next_form(parent: &Object) -> Option<&'static str> {
    match parent.id.as_str() {
        "bloat10" => Some("bloat9"),
        "bloat9" => Some("bloat8"),
        "bloat8" => Some("bloat7"),
        _ => None,
    }
}

pub(crate) fn inherit_goal(room: &mut Room, parent: usize, child: usize) {
    // The pack resolves qid groups into local indices. Extend that group
    // before checking any deaths from the same burst.
    if let Some(trial) = &mut room.trial
        && trial.goals.contains(&parent)
    {
        trial.goals.push(child);
    }
}

pub(crate) fn divide(
    room: &mut Room,
    journey: &Journey,
    commands: &mut Commands,
    source: usize,
    position: impl FnOnce() -> Option<Vec2>,
) {
    let parent = &room.objects[source];
    let Some(kind) = next_form(parent) else {
        return;
    };
    let feet = position().unwrap_or_else(|| parent.center.into()) - Vec2::Y * parent.size[1] * 0.5;
    let difficulty = parent.actor.as_ref().map_or(0., |a| a.difficulty);
    let prefix = format!("{}/{kind}/", parent.code);
    // A second signal for the same death must not revive a prior pair.
    if room.objects.iter().any(|o| o.code.starts_with(&prefix)) {
        return;
    }
    for slot in 0..2 {
        let mut child = journey.land.region.encounters[kind].clone();
        let center = room.resident_center(feet + Vec2::Y * child.size[1] * 0.5, child.size.into());
        child.code = format!("{prefix}{slot}");
        child.summoned = true;
        child.center = center.into();
        room.prepare_arrival(&mut child, difficulty);
        let index = room.objects.len();
        commands.spawn((Prop(index), Position(center), Health(child.hp)));
        room.objects.push(child);
        inherit_goal(room, source, index);
    }
}

#[cfg(feature = "client")]
pub(crate) fn valid_child(source: &crate::room::Object, kind: &str, slot: u8) -> bool {
    if let Some(form) = next_form(source) {
        return source.hp == 0. && kind == form && slot < 2;
    }
    if source.is_blood_moon() {
        return kind == "scythe" && (slot >= blood_moon::RING || source.triggered);
    }
    if kind == "vortex" {
        return slot < source.deployment_limit();
    }
    if source.kind == Kind::Creature && source.id == "thunderhead" {
        return thunder::valid_child(source, kind, slot);
    }
    if source.kind == Kind::Creature && source.id == "bloat3" {
        return source.hp == 0. && kind == "bloat0" && slot < clutch(source);
    }
    source.kind == Kind::Creature
        && match source.id.as_str() {
            "ebloat" => crate::room::population::BLOATS.contains(&kind),
            "eant" => ANTS.contains(&kind),
            _ => false,
        }
        && (slot < BROOD || (source.hp == 0. && slot < 2 * BROOD))
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled deployment trials"]
fn placed_deployments_keep_their_group_and_spent_slots_after_death() {
    let game = crate::content::test_game();
    let mut world = World::new();
    world.insert_resource(game.decode::<PipData>("pip").unwrap());
    world.init_resource::<LootRolls>();
    world.init_resource::<Messages<Hatch>>();
    let mut schedule = Schedule::default();
    schedule.add_systems(hatch);
    for (land, trial, id, group) in [
        ("random_plant", "lair", "raider8", Group::Raiders),
        ("random_mane", "grav", "merc3", Group::Griffons),
    ] {
        let book = &crate::content::LIBRARIES[land];
        let mut run = book.start(12, 2);
        run.seed = 17;
        let draw = book.draw_trials(&run, &default());
        let &[x, y] = draw.keys().next().unwrap();
        let plan = BTreeMap::from([([x, y], trial.to_owned())]);
        let base = book.build_with_trials(&run, &plan).unwrap();
        let at = base.trial_destination([x, y, 0], trial).unwrap();
        let (journey, room) = Journey::enter(base, Some(at)).unwrap();
        let start = room.objects.len();
        let source = room
            .objects
            .iter()
            .position(|o| o.deployment_limit() == 3)
            .unwrap();
        let owner = &room.objects[source];
        assert_eq!(owner.id, id);
        assert!(valid_child(owner, "vortex", 2));
        assert!(!valid_child(owner, "vortex", 3));
        let center = owner.center.into();
        world.insert_resource(journey);
        world.insert_resource(room);
        for _ in 0..4 {
            world.write_message(Hatch::Deploy(source, center));
        }
        schedule.run(&mut world);
        assert_eq!(world.resource::<Room>().objects.len(), start + 3);
        world.resource_mut::<Room>().objects[start].hp = 0.;
        world.write_message(Hatch::Deploy(source, center));
        schedule.run(&mut world);
        let children = &world.resource::<Room>().objects[start..];
        assert_eq!(children.len(), 3);
        assert_eq!(children[0].hp, 0.);
        assert!(children[1].hp > 0.);
        assert!(
            children
                .iter()
                .all(|c| c.id == "vortex" && Group::of(c) == Some(group))
        );
    }
}

pub(super) fn hatch(
    mut commands: Commands,
    mut room: ResMut<Room>,
    mut journey: ResMut<Journey>,
    mut rolls: ResMut<LootRolls>,
    data: Res<PipData>,
    mut requests: MessageReader<Hatch>,
    mut residents: Query<(Entity, &Prop, &Health, &mut Brain)>,
) {
    for request in requests.read() {
        let (source, slots, origin, mut count) = match *request {
            Hatch::Reinforce(call) => {
                crate::play::spawn_reinforcement(
                    &mut room,
                    &mut journey,
                    &mut commands,
                    &mut rolls.rng(),
                    call,
                );
                continue;
            }
            Hatch::Revive(index) => {
                room.objects[index].triggered = true;
                if !room.objects[index].is_blood_moon() {
                    continue;
                }
                (
                    index,
                    0..u16::from(blood_moon::RING),
                    None,
                    blood_moon::RING,
                )
            }
            Hatch::Pursue(index) => (index, u16::from(blood_moon::RING)..256, None, 1),
            Hatch::Tend(index, next, false) => {
                room.objects[index].actor.as_mut().unwrap().brood = next;
                continue;
            }
            Hatch::Tend(index, _, true) => (index, 0..u16::from(BROOD), None, 1),
            Hatch::Release(index) => (index, u16::from(BROOD)..2 * u16::from(BROOD), None, BROOD),
            Hatch::Deploy(index, center) => {
                let limit = room.objects[index].deployment_limit();
                (index, 0..u16::from(limit), Some(center), 1)
            }
            Hatch::Batteries(index) => (index, 0..u16::from(thunder::GUNS), None, thunder::GUNS),
            Hatch::Interceptor(index, center, slot) => {
                let slot = u16::from(thunder::GUNS + slot);
                (index, slot..slot + 1, Some(center), 1)
            }
            Hatch::Escort(index, center, _) => {
                // emit_t stays at zero while the fleet is full. Do not
                // rebuild or scan every possible slot key each source tick.
                let occupied = residents
                    .iter()
                    .filter(|(_, prop, hp, _)| {
                        hp.alive() && room.objects[prop.0].conjurer() == Some(index)
                    })
                    .count();
                if occupied >= usize::from(drone::FLEET_LIMIT) {
                    continue;
                }
                (index, 0..u16::from(drone::FLEET_LIMIT), Some(center), 1)
            }
            // An older clutch can outlive its mother and the nest can reuse
            // the mother's slot. Keep living siblings and fill vacant slots.
            Hatch::Split(index, feet) => {
                (index, 0..u16::MAX, Some(feet), clutch(&room.objects[index]))
            }
        };
        let nest = &room.objects[source];
        let code = nest.code.clone();
        let mut feet =
            origin.unwrap_or_else(|| Vec2::from(nest.center) - Vec2::Y * nest.size[1] * 0.5);
        let pool = data.loot_pools.get(room.loot_region());
        let difficulty = nest.actor.as_ref().map_or_else(
            || pool.map_or(0., |p| p.difficulty),
            |actor| actor.difficulty,
        );
        let deployment = matches!(
            request,
            Hatch::Deploy(..) | Hatch::Batteries(_) | Hatch::Interceptor(..)
        );
        let escort = matches!(request, Hatch::Escort(..));
        let blades = matches!(request, Hatch::Revive(_) | Hatch::Pursue(_));
        let choices: &[&str] = if matches!(request, Hatch::Batteries(_)) {
            &["ttur"]
        } else if matches!(request, Hatch::Interceptor(..)) {
            &["dront"]
        } else if blades {
            &["scythe"]
        } else if deployment {
            &["vortex"]
        } else if escort {
            &["dron1", "dron2", "dron3"]
        } else if nest.id == "eant" {
            feet.y += 40. / TILE;
            &ANTS[..ant_max(difficulty, pool.map_or(0, |p| p.biome)) as usize]
        } else if nest.id == "ebloat" && difficulty > 3. {
            bloat_pool(difficulty, pool.map_or(0, |p| p.biome))
        } else {
            &["bloat0"]
        };
        for slot in slots {
            // The save key also records the rolled species. A new roll must
            // replace the previous occupant even when its species changes.
            let index = choices.iter().find_map(|id| {
                let key = format!("{code}/{id}/{slot}");
                room.objects.iter().position(|obj| obj.code == key)
            });
            // A final brood and all deployments have one-shot slots.
            if (deployment || matches!(request, Hatch::Release(_))) && index.is_some() {
                continue;
            }
            if let Some(i) = index
                && let Some((entity, _, health, _)) = residents.iter().find(|(_, p, ..)| p.0 == i)
            {
                if health.alive() {
                    continue;
                }
                commands.entity(entity).despawn();
            }
            let kind = if escort {
                let enemy = room
                    .objects
                    .iter()
                    .find_map(|o| o.reinforcement.as_ref().map(|g| g.enemy))
                    .unwrap_or_default();
                crate::room::population::drone(enemy, &mut rolls.rng())
            } else {
                choices[fastrand::usize(..choices.len())]
            };
            let mut child = journey.land.region.encounters[kind].clone();
            if matches!(request, Hatch::Deploy(..)) {
                child.inherit_deployment(&room.objects[source]);
            }
            if matches!(request, Hatch::Batteries(_) | Hatch::Interceptor(..)) {
                child.actor.as_mut().expect("airship prototype").no_drop = true;
                child.contents.clear();
            }
            if let Hatch::Escort(_, _, faction) = *request {
                // UnitBossDron creates an immediately active child and
                // clears its loot. The interval starts only on success.
                let actor = child.actor.as_mut().expect("drone prototype");
                actor.no_drop = true;
                actor.wave = Some(crate::room::WaveOrigin::Conjured {
                    source,
                    faction,
                    power: 1.,
                });
                child.contents.clear();
                if let Some((_, _, _, mut brain)) =
                    residents.iter_mut().find(|(_, p, ..)| p.0 == source)
                    && let Some(state) = &mut brain.drone
                {
                    state.deployed();
                }
            }
            let center = if blades {
                // UnitBossAlicorn.emit passes absolute coordinates, including
                // inside walls. Apparitions are never pushed to free terrain.
                blood_moon::blade_origin(&room) + Vec2::Y * child.size[1] * 0.5
            } else {
                room.resident_center(feet + Vec2::Y * child.size[1] * 0.5, child.size.into())
            };
            child.summoned = true;
            child.center = center.into();
            child.code = format!("{code}/{kind}/{slot}");
            room.prepare_arrival(&mut child, difficulty);
            let hp = Health(child.hp);
            let i = room.install_spawn(child, index);
            commands.spawn((Prop(i), Position(center), hp));
            count -= 1;
            if count == 0 {
                break;
            }
        }
        if let Hatch::Tend(_, mut next, true) = *request {
            if count == 0 {
                next.released();
            }
            room.objects[source].actor.as_mut().unwrap().brood = next;
        }
    }
}
