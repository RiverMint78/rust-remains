//! Creatures released by a container live in the room like placed units.
//! A spent pool or a triggered pod records the one-shot release. Neither a
//! reload nor a return visit should roll it again after the creature dies.
use super::*;
use crate::room::{Object, Reinforcement, population::bloat_pool};

pub(super) const SAFE_SWARM: u8 = 4;
const ALICORNS: [&str; 3] = ["alicorn1", "alicorn2", "alicorn3"];
#[cfg(feature = "client")]
use crate::room::population::BLOATS;

#[derive(Message)]
pub(crate) struct Ambush {
    pub source: usize,
    pub id: &'static str,
    pub count: u8,
    pub difficulty: f32,
    pub center: Vec2,
}

#[cfg(feature = "client")]
pub(super) fn valid_release(pool: crate::room::ContainerPool, id: &str, slot: Option<u8>) -> bool {
    use crate::room::ContainerPool::*;
    match pool {
        Trash | Food => slot.is_none() && matches!(id, "tarakan" | "rat"),
        Fridge => slot.is_none() && (matches!(id, "tarakan" | "rat") || BLOATS.contains(&id)),
        Bloat => slot.is_none() && BLOATS.contains(&id),
        RandomSafe => slot.is_some_and(|i| i < SAFE_SWARM) && BLOATS.contains(&id),
        Robocell => slot.is_none() && id == "robobrain",
        _ => false,
    }
}

pub(super) fn spawn(
    mut commands: Commands,
    mut room: ResMut<Room>,
    journey: Res<Journey>,
    mut rolls: ResMut<LootRolls>,
    mut requests: MessageReader<Ambush>,
    data: Res<crate::pip_data::PipData>,
) {
    for request in requests.read() {
        let start = room.objects.len();
        release(
            &mut room,
            &journey.land.region.encounters,
            request,
            &data,
            &mut rolls,
        );
        for (index, obj) in room.objects.iter().enumerate().skip(start) {
            commands.spawn((Prop(index), Position(obj.center.into()), Health(obj.hp)));
        }
    }
}

pub(super) fn release(
    room: &mut Room,
    prototypes: &std::collections::BTreeMap<String, Object>,
    request: &Ambush,
    data: &crate::pip_data::PipData,
    rolls: &mut LootRolls,
) {
    let choices = if request.id == "bloat" {
        let biome = data
            .loot_pools
            .get(room.loot_region())
            .map_or(0, |p| p.biome);
        let forms = bloat_pool(request.difficulty, biome);
        let available = forms
            .iter()
            .take_while(|&&id| prototypes.contains_key(id))
            .count();
        &forms[..available]
    } else {
        &[]
    };
    for slot in 0..request.count {
        let source = &room.objects[request.source];
        let id = match choices {
            [] => request.id,
            [only] => *only,
            _ => choices[rolls.rng().usize(0..choices.len())],
        };
        let mut obj = prototypes[id].clone();
        obj.summoned = true;
        obj.code = if request.count == 1 {
            format!("{}/{}", source.code, obj.id)
        } else {
            format!("{}/{}/{slot}", source.code, obj.id)
        };
        room.prepare_arrival(&mut obj, request.difficulty);
        let center = room.resident_center(request.center, obj.size.into());
        obj.center = center.into();
        room.objects.push(obj);
    }
}

// A bell attracting nearby residents and the room's reinforcement clock
// have independent lifetimes.
#[derive(Default)]
pub(super) struct Alert {
    remaining: f32,
    next: f32,
}

impl Alert {
    pub(super) fn active(&self) -> bool {
        self.remaining > 0.
    }

    pub(super) fn signal(&mut self) {
        self.remaining = 300.;
        if self.next <= 0. {
            self.next = (self.remaining * fastrand::f32() * 0.25 + 0.25)
                .floor()
                .max(1.);
        }
    }

    pub(super) fn due(&mut self, frames: f32) -> bool {
        self.remaining = (self.remaining - frames).max(0.);
        if self.next <= 0. {
            return false;
        }
        self.next -= frames;
        self.next <= 0.
    }
}

impl Journey {
    pub(super) fn signal(
        &mut self,
        room: &Room,
        walls: &mut MessageWriter<crate::breakable::WallHit>,
    ) {
        self.scene.alert.signal();
        if let Some(trial) = &room.trial {
            for &(index, damage) in &trial.alarm {
                let _ = events::damage_area(room, index, damage, walls);
            }
        }
    }
}

pub(super) fn alert(journey: Res<Journey>) -> bool {
    journey.scene.alert.active() || journey.scene.alert.next > 0.
}

impl Room {
    /// Waves and nests reuse slots. Both the replacement and newly appended
    /// spawns need an identity, since a wave can also truncate the object list.
    pub(crate) fn install_spawn(&mut self, mut obj: Object, vacant: Option<usize>) -> usize {
        self.last_spawn += 1;
        obj.actor.as_mut().expect("spawned actor").generation = self.last_spawn;
        if let Some(i) = vacant {
            self.objects[i] = obj;
            i
        } else {
            self.objects.push(obj);
            self.objects.len() - 1
        }
    }

    /// Location.createUnit applies difficulty, elite traits and equipment
    /// eligibility equally to late spawns and their restored snapshots.
    pub(crate) fn prepare_arrival(&self, obj: &mut Object, difficulty: f32) {
        self.roll_arrival(obj, difficulty);
        obj.initialize_unit(Some(difficulty));
        obj.assign_garrison(&self.region);
        if let Some(actor) = &mut obj.actor {
            actor.gear.retain(|choice| choice.difficulty <= difficulty);
        }
    }
}

impl Reinforcement {
    /// A searching alicorn can override tipSpawn. Check that the original
    /// room could have supplied a caller before accepting a different family.
    #[cfg(feature = "client")]
    pub(super) fn accepts_arrival(&self, room: &Room, id: &str, slot: u16) -> bool {
        self.accepts(id, slot)
            || slot < self.limit
                && ALICORNS.contains(&id)
                && (room
                    .objects
                    .iter()
                    .any(|obj| ALICORNS.contains(&obj.id.as_str()))
                    || room.trial.as_ref().is_some_and(|trial| {
                        trial
                            .waves
                            .iter()
                            .flat_map(|wave| &wave.members)
                            .any(|member| ALICORNS.contains(&member.id.as_str()))
                    }))
    }

    pub(super) fn anchor(gate: &Object, arrival: &Object) -> [f32; 2] {
        [gate.center[0], gate.center[1] + arrival.size[1] * 0.5]
    }

    pub(super) fn spawn(
        &self,
        room: &Room,
        gate: &Object,
        slot: u16,
        obj: &mut Object,
        rng: &mut fastrand::Rng,
    ) {
        obj.code = format!("{}/{}/{slot}", gate.code, obj.id);
        obj.center = Self::anchor(gate, obj);
        obj.summoned = true;
        room.prepare_arrival(obj, self.difficulty);
        if let Some(actor) = &mut obj.actor {
            actor.choose_gear(rng);
        }
    }
}

/// Location.hitTile calls enemySpawn(true, true), which consumes the
/// ordinary room quota without starting a recurring alarm.
pub(super) fn excavate(
    mut breaks: ResMut<Messages<crate::breakable::Excavated>>,
    mut commands: Commands,
    mut journey: ResMut<Journey>,
    players: Query<&Player>,
    mut room: ResMut<Room>,
    mut rolls: ResMut<LootRolls>,
) {
    let tiles = breaks.drain();
    // Keep the solo alarm target. With a party, investigate the breach
    // instead of revealing a player who may be nowhere near it.
    let solo = players.single().ok();
    let Some(chance) = room
        .objects
        .iter()
        .find_map(|o| o.reinforcement.as_ref().map(|gate| gate.tile_chance))
        .filter(|p| *p > 0.)
    else {
        return;
    };
    let mut rng = rolls.rng();
    for tile in tiles {
        if rng.f32() < chance
            && !spawn_reinforcement(
                &mut room,
                &mut journey,
                &mut commands,
                &mut rng,
                ReserveCall::Report(solo.map_or(tile.0, |player| player.feet)),
            )
        {
            break;
        }
    }
}

pub(super) fn reinforce(
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    mut journey: ResMut<Journey>,
    mut room: ResMut<Room>,
    mut rolls: ResMut<LootRolls>,
) {
    if !journey.scene.alert.due(time.delta_secs() * REFERENCE_HZ) {
        return;
    }

    spawn_reinforcement(
        &mut room,
        &mut journey,
        &mut commands,
        &mut rolls.rng(),
        ReserveCall::Alarm,
    );
}

/// Location.enemySpawn couples the report to the call, not to the end of
/// the arrival animation. Only an explicit report carries a position.
#[derive(Clone, Copy)]
pub(crate) enum ReserveCall {
    Report(Vec2),
    Alarm,
    Alicorn,
}

pub(crate) fn spawn_reinforcement(
    room: &mut Room,
    journey: &mut Journey,
    commands: &mut Commands,
    rng: &mut fastrand::Rng,
    call: ReserveCall,
) -> bool {
    let index = room.objects.len();
    if !call_reserve(
        room,
        &journey.land.region.encounters,
        &mut journey.scene.alert,
        rng,
        call,
    ) {
        return false;
    }
    let obj = &room.objects[index];
    commands.spawn((
        Prop(index),
        Position(obj.center.into()),
        Health(obj.hp),
        match call {
            ReserveCall::Report(point) => crate::creature::Emergence::reported(point),
            ReserveCall::Alarm | ReserveCall::Alicorn => crate::creature::Emergence::default(),
        },
    ));
    true
}

pub(super) fn call_reserve(
    room: &mut Room,
    prototypes: &std::collections::BTreeMap<String, Object>,
    alert: &mut Alert,
    rng: &mut fastrand::Rng,
    call: ReserveCall,
) -> bool {
    let gates: Vec<_> = room
        .objects
        .iter()
        .filter_map(|o| o.reinforcement.as_ref().map(|g| (o, g)))
        .collect();
    if gates.is_empty() {
        return false;
    }
    let &(gate, rule) = &gates[rng.usize(..gates.len())];
    // The quota belongs to the whole room. Reused entry points and
    // non-contiguous surviving slots must keep distinct save identities.
    let Some(slot) = (0..rule.limit).find(|slot| {
        !room.objects.iter().any(|o| {
            if o.in_wave() {
                return false;
            }
            let Some((source, rest)) = o.code.split_once('/') else {
                return false;
            };
            gates.iter().any(|(gate, _)| gate.code == source)
                && rest
                    .split_once('/')
                    .and_then(|(_, n)| n.parse::<u16>().ok())
                    == Some(*slot)
        })
    }) else {
        return false;
    };
    let id = if matches!(call, ReserveCall::Alicorn) {
        ALICORNS[rng.usize(..ALICORNS.len())].to_owned()
    } else {
        rule.roll(rng)
    };
    let Some(mut obj) = prototypes.get(&id).cloned() else {
        bevy::log::warn!("Missing reinforcement {id}");
        return false;
    };
    rule.spawn(room, gate, slot, &mut obj, rng);
    obj.center = room
        .resident_center(obj.center.into(), obj.size.into())
        .into();
    if matches!(call, ReserveCall::Alarm | ReserveCall::Alicorn) {
        // Even an alicorn's next call uses the ordinary room family.
        alert.next = f32::from(rng.u8(..30));
    }
    room.objects.push(obj);
    true
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled factory"]
fn reports_and_alicorn_calls_share_the_reserve_but_only_calls_start_a_timer() {
    use crate::room::expedition::Run;
    let book = &crate::content::LIBRARIES["random_plant"];
    let run = Run {
        seed: 17,
        ..book.start(1, 0)
    };
    let (mut journey, _) = Journey::enter(book.build(&run).unwrap(), None).unwrap();
    let mut room = journey
        .land
        .region
        .rooms
        .values()
        .find(|r| r.objects.iter().any(|o| o.reinforcement.is_some()))
        .unwrap()
        .clone();
    for gate in room
        .objects
        .iter_mut()
        .filter_map(|o| o.reinforcement.as_mut())
    {
        gate.limit = 2;
    }
    let mut rng = fastrand::Rng::with_seed(17);
    let mut world = World::new();
    let mut call = |room: &mut Room, journey: &mut Journey, kind| {
        spawn_reinforcement(room, journey, &mut world.commands(), &mut rng, kind)
    };
    journey.scene.alert.next = 43.;
    assert!(call(&mut room, &mut journey, ReserveCall::Report(Vec2::X)));
    assert_eq!(journey.scene.alert.next, 43.);
    let gate = room
        .objects
        .iter()
        .find_map(|o| o.reinforcement.clone())
        .unwrap();
    assert!(!gate.accepts_arrival(&room, "alicorn1", 1));
    room.objects
        .push(journey.land.region.encounters["alicorn1"].clone());
    assert!(call(&mut room, &mut journey, ReserveCall::Alicorn));
    let id = room.objects.last().unwrap().id.as_str();
    assert!(ALICORNS.contains(&id));
    assert!(gate.accepts_arrival(&room, id, 1));
    assert!(!gate.accepts_arrival(&room, id, 2));
    assert!((0.0..30.).contains(&journey.scene.alert.next));
    assert!(!call(&mut room, &mut journey, ReserveCall::Alarm));
}
