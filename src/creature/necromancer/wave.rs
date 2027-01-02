//! Location.waveSpawn gives each summoned wave a thirty-frame entrance.
//! A living child occupies a slot only until its death, so repeated waves
//! cannot grow either the resident list or the save.
use super::*;
use crate::room::{Object, WaveOrigin};

const LIMIT: usize = 6;
const BATCH: usize = 3;

#[derive(Message)]
pub(in crate::creature) enum Conjuration {
    Raise {
        source: usize,
        brood: Brood,
        faction: i32,
    },
    Dismiss(usize),
}

impl Object {
    pub(in crate::creature) fn conjurer(&self) -> Option<usize> {
        match self.actor.as_ref()?.wave {
            Some(WaveOrigin::Conjured { source, .. }) => Some(source),
            _ => None,
        }
    }
}

fn power(campaign: i8) -> f32 {
    match campaign {
        1 => 0.65,
        2 => 0.8,
        _ => 0.5,
    }
}

pub(in crate::creature) fn resolve(
    mut commands: Commands,
    mut room: ResMut<Room>,
    journey: Res<crate::play::Journey>,
    mut requests: MessageReader<Conjuration>,
    mut residents: Query<(Entity, &Prop, &Position, &mut Health)>,
) {
    for request in requests.read() {
        let source = match *request {
            Conjuration::Raise { source, .. } | Conjuration::Dismiss(source) => source,
        };
        let mut count = 0;
        let mut available = Vec::with_capacity(BATCH);
        for (entity, prop, pos, mut hp) in &mut residents {
            let obj = &room.objects[prop.0];
            if obj.conjurer() != Some(source) {
                continue;
            }
            if !hp.alive() {
                available.push((entity, prop.0));
            } else if matches!(request, Conjuration::Dismiss(_)) {
                hp.0 = 0.;
                // UnitBossNecr.die calls die on its own children only.
                let feet = pos.0 - Vec2::Y * obj.size[1] * 0.5;
                if let Some(reward) = crate::play::Experience::defeat(obj, Some(feet)) {
                    commands.write_message(reward);
                }
            } else {
                count += 1;
            }
        }
        let Conjuration::Raise { brood, faction, .. } = *request else {
            continue;
        };
        if count >= LIMIT {
            continue;
        }
        let gates: Vec<_> = room
            .objects
            .iter()
            .filter(|o| o.kind == Kind::EnemySpawn)
            .map(|o| Vec2::from(o.center))
            .collect();
        if gates.is_empty() {
            continue;
        }
        let (kind, health) = brood.definition();
        let owner = &room.objects[source];
        let Some(actor) = owner.actor.as_ref() else {
            continue;
        };
        let (difficulty, power) = (actor.difficulty, power(actor.campaign));
        let area_group = actor.area_group;
        for gate in 0..BATCH.min(LIMIT - count) {
            let at = gates
                .get(gate)
                .copied()
                .unwrap_or_else(|| gates[fastrand::usize(..gates.len())]);
            let replace = available.pop().map(|(entity, slot)| {
                commands.entity(entity).despawn();
                slot
            });
            let mut obj = journey.land.region.encounters[kind].clone();
            obj.summoned = true;
            obj.contents.clear();
            let resident = obj.actor.as_mut().expect("summon prototype");
            resident.area_group = area_group;
            resident.wave = Some(WaveOrigin::Conjured {
                source,
                faction,
                power,
            });
            resident.no_drop = true;
            resident.unres = true;
            obj.hp *= health;
            let center = room.resident_center(at + Vec2::Y * obj.size[1] * 0.5, obj.size.into());
            obj.center = center.into();
            let index = room.insert_wave_member(obj, replace);
            // Level rolls use the placement code, including a reused wave slot.
            let child = &mut room.objects[index];
            child.code = format!("wave/{source}/{index}");
            child.initialize_unit(Some(difficulty));
            let hp = Health(child.hp);
            let _child = commands
                .spawn((Prop(index), Position(center), hp, Emergence::default()))
                .id();
            #[cfg(feature = "client")]
            commands.write_message(view::StatusParticle {
                source: _child,
                position: at,
                name: "magsymbol",
            });
        }
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled ministry encounter"]
fn summoning_reuses_defeated_children_without_replacing_the_scripted_boss() {
    use crate::play::Journey;
    let mut region = crate::content::test_land("minst");
    let key = *region
        .rooms
        .iter()
        .find(|(_, room)| room.objects.iter().any(|o| o.id == "bossnecr"))
        .unwrap()
        .0;
    let mut room = region.rooms.remove(&key).unwrap();
    let source = room
        .objects
        .iter()
        .position(|o| o.id == "bossnecr")
        .unwrap();
    let original = room.objects.len();
    room.objects[source].actor.as_mut().unwrap().difficulty = 20.;
    let jumper_hp = region.encounters["zombie9"].hp * 0.65;
    let mut world = World::new();
    world.init_resource::<Journey>();
    world.resource_mut::<Journey>().land.region = region;
    world.insert_resource(room);
    world.init_resource::<Messages<Conjuration>>();
    world.init_resource::<Messages<view::StatusParticle>>();
    world.init_resource::<Messages<crate::play::Experience>>();
    let mut wave = Schedule::default();
    wave.add_systems(resolve);
    for (brood, count) in [(Brood::Necrotic, 3), (Brood::Pink, 6), (Brood::Swarm, 6)] {
        world.write_message(Conjuration::Raise {
            source,
            brood,
            faction: 2,
        });
        wave.run(&mut world);
        assert_eq!(world.resource::<Room>().objects.len(), original + count);
    }
    world
        .query::<&mut Health>()
        .iter_mut(&mut world)
        .next()
        .unwrap()
        .0 = 0.;
    world.write_message(Conjuration::Raise {
        source,
        brood: Brood::Jumper,
        faction: 2,
    });
    wave.run(&mut world);
    let room = world.resource::<Room>();
    assert_eq!(room.objects.len(), original + LIMIT);
    assert_eq!(room.objects[source].id, "bossnecr");
    let group = room.objects[source]
        .actor
        .as_ref()
        .unwrap()
        .area_group
        .unwrap();
    assert!(
        room.objects[original..]
            .iter()
            .all(|o| { o.actor.as_ref().unwrap().area_group == Some(group) })
    );
    let mut jumpers = room.objects[original..]
        .iter()
        .filter(|o| o.id == "zombie9" && o.conjurer() == Some(source));
    let mut jumper = jumpers.next().unwrap().clone();
    assert!(jumpers.next().is_none());
    assert_eq!(jumper.hp, jumper.leveled_health(jumper_hp));
    jumper.change_difficulty(-2).unwrap();
    assert_eq!(jumper.hp, jumper.leveled_health(jumper_hp));
    assert_eq!(jumper.hp, jumper.full_health());
    assert!(
        room.objects[original..]
            .iter()
            .all(|o| o.xp > 0 && o.contents.is_empty())
    );
    world.write_message(Conjuration::Dismiss(source));
    wave.run(&mut world);
    assert!(world.query::<&Health>().iter(&world).all(|h| !h.alive()));
}
