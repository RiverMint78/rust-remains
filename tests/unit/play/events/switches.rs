use super::*;
use bevy::ecs::system::RunSystemOnce;

pub(in crate::play) fn switch_world(game: &crate::content::Pack, here: Room, spawn: Vec2) -> World {
    let mut world = World::new();
    init_switch_world(&mut world, game, here, spawn);
    world
}

pub(in crate::play) fn init_switch_world(
    world: &mut World,
    game: &crate::content::Pack,
    here: Room,
    spawn: Vec2,
) -> Entity {
    let (catalog, data) = game.test_inventory();
    let player = world
        .spawn((
            Player::new(spawn),
            Inventory::default(),
            Vitals::new(data.physiology),
        ))
        .id();
    world.insert_resource(catalog);
    world.init_resource::<crate::room::picking::Silhouettes>();
    world.insert_resource(data);
    world.insert_resource(here);
    world.init_resource::<Journey>();
    world.init_resource::<LootRolls>();
    world.init_resource::<Time<Fixed>>();
    world.init_resource::<StoryState>();
    world.init_resource::<Messages<Trigger>>();
    world.init_resource::<Messages<StoryRequest>>();
    world.init_resource::<Messages<StoryCommand>>();
    world.init_resource::<Messages<Experience>>();
    world.init_resource::<Messages<ItemTaken>>();
    world.init_resource::<Messages<CombatNumber>>();
    world.init_resource::<Messages<quests::Change>>();
    world.init_resource::<Messages<burst::Burst>>();
    world.init_resource::<Messages<WallHit>>();
    world.init_resource::<Messages<SpatialCue>>();
    player
}

#[test]
#[ignore = "requires compiled doors and movable objects"]
fn timed_door_waits_for_a_rotated_crate_on_room_exit() {
    let region: crate::room::Region = crate::content::test_game().decode("region").unwrap();
    let mut objects = region.rooms.values().flat_map(|r| &r.objects);
    let mut door = objects
        .clone()
        .find(|o| o.kind == Kind::Door && !o.broken)
        .unwrap()
        .clone();
    let mut cargo = objects
        .find(|o| o.spawns_entity() && o.has_body())
        .unwrap()
        .clone();
    let mut room = crate::creature::tests::arena();
    door.center = [3.5, 2.];
    door.size = [1., 2.];
    door.auto_close = 1.;
    cargo.center = [5., 2.];
    cargo.size = [1., 3.];
    cargo.angle = std::f32::consts::FRAC_PI_2;
    room.objects = vec![door, cargo];
    room.set_door(0, true);
    clear_transient_switches(&mut room);
    assert!(room.objects[0].opened);
    room.objects[1].angle = 0.;
    clear_transient_switches(&mut room);
    assert!(!room.objects[0].opened);
}

#[test]
#[ignore = "requires the compiled core and story"]
fn core_processor_pickup_opens_the_field_once_even_with_a_granted_copy() {
    use crate::story::data::{Action, Programs};
    let game = crate::content::test_game();
    // The core chamber is reached from inside the vault and has no
    // player start of its own. Load it as an interior room.
    let mut core = crate::content::test_land("core");
    let at = core
        .rooms
        .iter()
        .find(|(_, r)| r.objects.iter().any(|o| o.uid == "coreD5"))
        .unwrap()
        .0
        .to_owned();
    let room = core.rooms.remove(&at).unwrap();
    let field = room.objects.iter().position(|o| o.uid == "coreD5").unwrap();
    assert!(!room.objects[field].opened && !room.objects[field].interactive);
    let item = room
        .objects
        .iter()
        .flat_map(|o| &o.contents)
        .find(|item| item.id == "kogit")
        .unwrap()
        .clone();
    let torso = Vec2::Y * room.player.height * 0.5;
    let mut world = switch_world(game, room, Vec2::ZERO);
    world.resource_mut::<Journey>().scene.at = at;
    world.resource_mut::<Journey>().land.region = core;
    world.init_resource::<Messages<Cue>>();
    world.init_resource::<Time<Real>>();
    let id = world
        .resource::<Catalog>()
        .find(GoodKind::Item, &item.id, 0)
        .unwrap();
    let mut bags = world.query::<&mut Inventory>();
    bags.single_mut(&mut world).unwrap().add_stack(id, 1);
    let mut pickup = Schedule::default();
    pickup.add_systems((collect, resolve).chain());
    for i in 0..2 {
        let mut drop = Drop::spill(item.clone(), torso, &mut fastrand::Rng::new());
        drop.feet.y -= drop.radius();
        drop.take(crate::play::PlayerId::HOST);
        let item = world.spawn(drop).id();
        if i == 0 {
            // A map transfer can interrupt attraction. Never consume
            // the one-off script while its dialogue would be lost.
            world.resource_mut::<Journey>().land.travel =
                Some((Journey::HOME.into(), LandEntry::Transfer(None)));
            pickup.run(&mut world);
            assert!(world.resource::<Messages<StoryRequest>>().is_empty());
            world.resource_mut::<Journey>().land.travel = None;
            world
                .get_mut::<Drop>(item)
                .unwrap()
                .take(crate::play::PlayerId::HOST);
        }
        pickup.run(&mut world);
    }
    assert_eq!(bags.single_mut(&mut world).unwrap().quantity(id), 3);
    let mut requests = world.resource_mut::<Messages<StoryRequest>>();
    assert_eq!(requests.len(), 1);
    let StoryRequest::Script { id, .. } = requests.drain().next().unwrap() else {
        panic!("missing pickup script")
    };
    // The host is now in another room. The story command still operates
    // this field, even though the room has only a guest to simulate it.
    *world
        .query::<&mut PlayerId>()
        .single_mut(&mut world)
        .unwrap() = PlayerId(1);
    let story: Programs = game.decode("story").unwrap();
    for step in &story.scripts[&id] {
        if let Action::Command(cmd @ StoryCommand::SetOpen(..)) = &step.action {
            assert!(cmd.targets_room());
            world.write_message(cmd.clone());
        }
    }
    world.run_system_once(commands).unwrap();
    world.run_system_once(resolve).unwrap();
    assert!(world.resource::<Room>().objects[field].opened);
    world.write_message(Trigger::CircuitNotice(None));
    world.write_message(Trigger::SetOpen(field, false, PlayerId::HOST));
    world.run_system_once(resolve).unwrap();
    assert!(!world.resource::<Room>().objects[field].opened);
    assert!(
        !world
            .query::<&Focus>()
            .single(&world)
            .unwrap()
            .notices
            .is_empty()
    );
    world.write_message(Trigger::Apply(Effect::Open("coreD5".into())));
    world.run_system_once(resolve).unwrap();
    assert!(world.resource::<Room>().objects[field].opened);
}

#[test]
#[ignore = "requires compiled expedition libraries"]
fn expedition_groups_relay_safe_platform_and_timed_switch_commands() {
    let game = crate::content::test_game();
    let setup = |area: &str, name: &str| {
        let room = &crate::content::LIBRARIES[area]
            .templates
            .iter()
            .find(|t| t.name == name)
            .unwrap()
            .room;
        let mut world = switch_world(game, room.clone(), Vec2::ZERO);
        world.init_resource::<Messages<platforms::Call>>();
        spawn_environment(&mut world.commands(), room, &Journey::default(), default());
        world.flush();
        (world, &room.objects)
    };

    let (mut world, props) = setup("random_plant", "библиотека");
    let safe = props.iter().position(|o| o.id == "wallsafe").unwrap();
    let hatch = props.iter().position(|o| o.id == "platform1").unwrap();
    assert!(!props[hatch].opened);
    world.write_message(Trigger::Use(safe, PlayerId::HOST));
    world.run_system_once(resolve).unwrap();
    assert!(world.resource::<Room>().objects[hatch].opened);

    let (mut world, props) = setup("random_canter", "стоки2");
    let switches = props
        .iter()
        .enumerate()
        .filter(|(_, o)| o.all_action == "pop");
    assert_eq!(switches.clone().count(), 2);
    for (button, _) in switches {
        world.write_message(Trigger::Use(button, PlayerId::HOST));
        world.run_system_once(resolve).unwrap();
        let mut calls = world.resource_mut::<Messages<platforms::Call>>();
        let mut events = calls.drain();
        assert!(matches!(
            events.next(),
            Some(platforms::Call::Control(_, crate::room::Motion::Toggle))
        ));
        assert!(events.next().is_none());
    }

    let (mut world, props) = setup("random_sewer", "двери2");
    let button = props.iter().position(|o| o.kind == Kind::Button).unwrap();
    for _ in 0..2 {
        world.write_message(Trigger::SetOpen(button, true, PlayerId::HOST));
    }
    world.run_system_once(resolve).unwrap();
    for member in world
        .resource::<Room>()
        .objects
        .iter()
        .filter(|o| o.group == "1")
    {
        assert!(member.opened && member.lock.level == 0);
    }

    // Here the door closes after 90 frames. The button releases after
    // 120 frames, sending a second "open" to the same door.
    let (mut world, props) = setup("random_canter", "buttons6");
    let button = props.iter().position(|o| o.uid == "buttons6F1").unwrap();
    let door = props
        .iter()
        .position(|o| o.group == "a1" && o.kind == Kind::Door)
        .unwrap();
    world.write_message(Trigger::Use(button, PlayerId::HOST));
    world.run_system_once(resolve).unwrap();
    assert!(world.resource::<Room>().objects[door].opened);
    for (frames, open) in [(95., false), (30., true)] {
        world
            .resource_mut::<Time<Fixed>>()
            .advance_by(std::time::Duration::from_secs_f32(frames / REFERENCE_HZ));
        world.run_system_once(auto_close).unwrap();
        world.run_system_once(resolve).unwrap();
        let objects = &world.resource::<Room>().objects;
        assert_eq!(objects[door].opened, open);
        assert_eq!(objects[button].opened, !open);
    }
}

#[test]
#[ignore = "requires the compiled talisman trial"]
fn alicorn_fields_release_only_their_own_doors_even_on_a_lethal_hit() {
    let game = crate::content::test_game();
    let room = &crate::content::LIBRARIES["random_canter"]
        .templates
        .iter()
        .find(|t| t.name == "talisman")
        .unwrap()
        .room;
    let guards: Vec<_> = room
        .objects
        .iter()
        .enumerate()
        .filter(|(_, o)| !o.barriers().is_empty())
        .collect();
    assert_eq!(guards.len(), 4);
    let mut world = switch_world(game, room.clone(), room.spawn_point().unwrap());
    world.init_resource::<Messages<RemoteUnlock>>();
    spawn_environment(&mut world.commands(), room, &Journey::default(), default());
    world.flush();
    let mut doors = 0;
    for (n, &(caster, actor)) in guards.iter().enumerate().take(2) {
        let threshold = actor.full_health() * 0.7;
        assert!(actor.holds_barrier(threshold));
        assert!(!actor.holds_barrier(threshold.next_down()));
        world.write_message(if n == 0 {
            Trigger::ReleaseBarrier(caster)
        } else {
            Trigger::Destroy(caster, PlayerId::HOST)
        });
        world.run_system_once(resolve).unwrap();
        doors += actor.barriers().len();
        let live = world.resource::<Room>();
        for (j, (_, other)) in guards.iter().enumerate() {
            for &door in other.barriers() {
                assert_eq!(live.objects[door].opened, j <= n);
                assert!(!live.objects[door].interactive);
            }
        }
        assert_eq!(world.resource::<Messages<RemoteUnlock>>().len(), doors);
    }
}

#[test]
#[ignore = "requires compiled expedition templates"]
fn dark_spheres_rebind_the_same_chain_on_open_and_close() {
    let game = crate::content::test_game();
    let room = &crate::content::LIBRARIES["random_canter"]
        .templates
        .iter()
        .find(|t| t.name == "sphera")
        .unwrap()
        .room;
    let mut spheres = room
        .objects
        .iter()
        .enumerate()
        .filter(|(_, o)| o.all_action == "bind");
    let (a, first) = spheres.next().unwrap();
    let (b, _) = spheres.next().unwrap();
    let mut world = switch_world(game, room.clone(), first.center.into());
    // The chain attaches 20 source pixels above the base. The
    // physical button is shorter than a tile, so its center differs.
    for (i, pin) in [
        (a, vec2(16.5, 9.525)),
        (b, vec2(20.5, 7.525)),
        (a, vec2(16.5, 9.525)),
    ] {
        world.write_message(Trigger::Use(i, PlayerId::HOST));
        world.run_system_once(resolve).unwrap();
        let (actor, stats) = world.query::<(&Player, &Vitals)>().single(&world).unwrap();
        assert!(actor.fetter.unwrap().abs_diff_eq(pin, 0.00001));
        assert_eq!(stats.effects.len(), 1);
        assert_eq!(stats.effects[0].seconds, 10.);
        assert_eq!(stats.exertion(false).fetter_radius, 130. / TILE);
        assert!(crate::local::<Focus>(&world).notices.is_empty());
    }
    // A second operator can use the shared switch without moving the host's chain.
    let host = world
        .query_filtered::<Entity, With<Player>>()
        .single(&world)
        .unwrap();
    let host_pin = world.get::<Player>(host).unwrap().fetter;
    let guest = world
        .spawn((
            PlayerId(1),
            crate::RemotePlayer,
            Player::new(first.center.into()),
            Vitals::new(default()),
            Inventory::default(),
        ))
        .id();
    let mut here = world.resource_mut::<Room>();
    here.objects[b].opened = false;
    here.objects[b].uid = "guest_pin".into();
    here.objects[b].auto_close = 1.;
    here.objects[a].on_die = vec![Effect::Open("guest_pin".into())];
    world.spawn((Prop(b), Position(room.objects[b].center.into())));
    world.write_message(Trigger::Destroy(a, PlayerId(1)));
    world.run_system_once(resolve).unwrap();
    assert!(
        world
            .get::<Player>(guest)
            .unwrap()
            .fetter
            .unwrap()
            .abs_diff_eq(vec2(20.5, 7.525), 0.00001)
    );
    assert_eq!(world.get::<Player>(host).unwrap().fetter, host_pin);
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs(1));
    world.run_system_once(auto_close).unwrap();
    world.run_system_once(resolve).unwrap();
    assert!(!world.resource::<Room>().objects[b].opened);
    assert_eq!(world.get::<Player>(host).unwrap().fetter, host_pin);
}

#[test]
#[ignore = "requires the tutorial terminal room"]
fn repeating_a_tutorial_area_preserves_only_the_unread_hints() {
    let game = crate::content::test_game();
    let mut region: crate::room::Region = game.decode("region").unwrap();
    let here = region.rooms.remove(&[4, 0, 0]).unwrap();
    let index = |uid| here.objects.iter().position(|o| o.uid == uid).unwrap();
    let [area, read, unread] = ["trTerm", "trSign6", "trSign7"].map(index);
    let mut world = switch_world(game, here, Vec2::ZERO);
    let mut step = Schedule::default();
    step.add_systems(resolve);
    world.write_message(Trigger::Use(area, PlayerId::HOST));
    step.run(&mut world);
    assert!(world.resource::<Room>().objects[read].sign);
    world.resource_mut::<Room>().objects[read].sign = false;
    world.write_message(Trigger::Use(area, PlayerId::HOST));
    step.run(&mut world);
    let room = world.resource::<Room>();
    assert!(!room.objects[read].sign && room.objects[unread].sign);
}

#[test]
#[ignore = "requires the compiled workshop and headquarters"]
fn workshop_power_and_authored_switches_react_to_commands_once() {
    let game = crate::content::test_game();
    let mut region = crate::content::test_land("workshop");
    let here = region.rooms.remove(&[0, 0, 0]).unwrap();
    let panel = here
        .objects
        .iter()
        .position(|o| o.uid == "elpanel1")
        .unwrap();
    assert_eq!(here.electro_damage(), 0.);
    let spawn = here.spawn_point().unwrap();
    let mut world = World::new();
    let host = init_switch_world(&mut world, game, here, spawn);
    let guest = world
        .spawn((
            PlayerId(1),
            crate::RemotePlayer,
            Player::new(spawn),
            Vitals::new(default()),
            Inventory::default(),
        ))
        .id();
    world.write_message(Trigger::SetOpen(panel, false, PlayerId::HOST));
    world.write_message(Trigger::SetOpen(panel, false, PlayerId::HOST));
    let mut step = Schedule::default();
    step.add_systems(resolve);
    step.run(&mut world);
    assert_eq!(world.resource::<Room>().electro_damage(), 100.);
    step.run(&mut world);
    assert_eq!(world.get::<Focus>(host).unwrap().notices.len(), 1);
    assert!(world.get::<Focus>(guest).unwrap().notices.is_empty());
    world.write_message(Trigger::CircuitNotice(None));
    step.run(&mut world);
    assert_eq!(world.get::<Focus>(guest).unwrap().notices.len(), 1);
    world.write_message(Trigger::Use(panel, PlayerId::HOST));
    step.run(&mut world);
    assert_eq!(world.resource::<Room>().electro_damage(), 0.);
    step.run(&mut world);
    assert_eq!(world.get::<Focus>(host).unwrap().notices.len(), 3);
    assert_eq!(world.get::<Focus>(guest).unwrap().notices.len(), 1);

    // Two exits are linked to the same guardian. Both should be open
    // after a single event, while other guardians' blocks stay solid.
    let room = region.rooms.remove(&[0, 2, 0]).unwrap();
    let guard = room
        .objects
        .iter()
        .position(|o| {
            o.on_die
                .iter()
                .any(|a| matches!(a,Effect::Open(s) if s=="plat4"))
        })
        .unwrap();
    world.insert_resource(room);
    world.write_message(Trigger::Destroy(guard, PlayerId::HOST));
    step.run(&mut world);
    for (id, opened) in [("plat4", true), ("plat5", true), ("plat1m", false)] {
        let obj = world
            .resource::<Room>()
            .objects
            .iter()
            .find(|o| o.uid == id)
            .unwrap();
        assert_eq!(obj.opened, opened, "{id}");
    }

    let glass = region.rooms.remove(&[1, 2, 0]).unwrap();
    let pane = glass
        .objects
        .iter()
        .position(|o| o.uid == "window1b")
        .unwrap();
    world.insert_resource(glass);
    world.write_message(Trigger::Apply(Effect::Break("window1b".into())));
    step.run(&mut world);
    let hit = world
        .resource_mut::<Messages<WallHit>>()
        .drain()
        .next()
        .unwrap();
    let mut room = world.resource_mut::<Room>();
    assert_eq!(room.tile(hit.cell.x, hit.cell.y).door_index(), Some(pane));
    assert!(crate::breakable::apply_hit(&mut room, &hit));
    assert!(room.objects[pane].broken);
    assert!(
        room.tiles
            .iter()
            .filter(|t| t.door_index() == Some(pane))
            .all(|t| !t.solid)
    );

    let mut hq = crate::content::test_land("hql");
    let room = hq.rooms.remove(&[0, 0, 0]).unwrap();
    let entrance = room
        .objects
        .iter()
        .position(|o| o.actions.iter().any(|a| matches!(a, Effect::Check(_))))
        .unwrap();
    world.insert_resource(room);
    world.write_message(Trigger::Use(entrance, PlayerId::HOST));
    world.write_message(Trigger::Use(entrance, PlayerId::HOST));
    step.run(&mut world);
    assert!(world.resource::<Journey>().land.checkpoint.is_some());
    assert_eq!(world.resource::<Messages<Experience>>().len(), 1);
}

fn trial(world: &mut World, name: &str) {
    let library = &crate::content::LIBRARIES["random_plant"];
    let mut room = library
        .templates
        .iter()
        .find(|t| t.name == name)
        .unwrap()
        .room
        .clone();
    trials::prepare(&mut room, &default());
    let mut journey = Journey::default();
    journey.land.region.encounters = library.encounters.clone();
    world.insert_resource(journey);
    world.insert_resource(room);
}

#[test]
#[ignore = "requires compiled expedition libraries"]
fn trial_signal_breaks_only_the_authored_wall_strips() {
    let mut world = World::new();
    trial(&mut world, "director");
    world.init_resource::<Messages<WallHit>>();
    world
        .run_system_once(
            |room: Res<Room>, mut journey: ResMut<Journey>, mut hits: MessageWriter<WallHit>| {
                journey.signal(&room, &mut hits);
            },
        )
        .unwrap();
    assert!(world.resource::<Journey>().exit_blocked());
    let mut room = world.remove_resource::<Room>().unwrap();
    let mut cells = Vec::new();
    for hit in world.resource_mut::<Messages<WallHit>>().drain() {
        let [x, y] = hit.cell.to_array();
        let before = room.tile(x, y);
        assert_eq!((before.hp, before.threshold), (5_000., 1_200.));
        assert_eq!(hit.damage, 10_000.);
        assert!(crate::breakable::apply_hit(&mut room, &hit));
        let after = room.tile(x, y);
        assert!(after.broken && !after.solid && after.hp == 0. && after.opacity == 0.);
        cells.push([x, y]);
    }
    // Both director areas omit h. Area.damTiles includes the row above
    // each anchor by default, including the two seven-tile spans.
    let mut expected = vec![[9, 9], [9, 10], [9, 15], [39, 15], [9, 16], [39, 16]];
    expected.extend((12..=18).chain(30..=36).map(|x| [x, 16]));
    expected.sort_unstable();
    cells.sort_unstable();
    assert_eq!(cells, expected);
}

#[test]
#[ignore = "requires compiled expedition libraries"]
fn trial_power_restores_locked_fields_and_cells_without_opening_the_prize() {
    let mut world = World::new();
    trial(&mut world, "generator");
    let room = world.remove_resource::<Room>().unwrap();
    let fields: Vec<_> = room
        .objects
        .iter()
        .enumerate()
        .filter_map(|(i, o)| {
            (o.kind == Kind::Door && o.lock.kind == 4 && !o.enabled).then_some((i, o.lock.level))
        })
        .collect();
    assert_eq!(fields.len(), 4);
    for &(i, level) in &fields {
        assert!(room.objects[i].opened && level > 0);
    }
    spawn_environment(&mut world.commands(), &room, &Default::default(), default());
    world.insert_resource(room);
    world.init_resource::<Messages<SpatialCue>>();
    world.flush();
    world
        .run_system_once(
            |mut room: ResMut<Room>,
             mut journey: ResMut<Journey>,
             props: Query<(Entity, &Prop)>,
             mut commands: Commands,
             mut sounds: MessageWriter<SpatialCue>| {
                let mut rng = fastrand::Rng::with_seed(3);
                let count = room.objects.len();
                assert!(
                    room.objects
                        .iter()
                        .filter(|o| o.all_action == "robocell")
                        .all(|o| !o.enabled)
                );
                power_on(&mut room, &mut journey, &props, &mut commands, &mut sounds);
                traps::activate_cells(&mut room, &journey, &mut commands, &mut rng);
                traps::activate_cells(&mut room, &journey, &mut commands, &mut rng);
                assert_eq!(room.objects.len(), count + 3);
            },
        )
        .unwrap();
    let mut props = world.query::<(&Prop, Has<ColliderDisabled>)>();
    let room = world.resource::<Room>();
    for (i, level) in fields {
        let field = &room.objects[i];
        assert!(field.enabled && !field.opened && field.lock.level == level);
        assert!(
            props
                .iter(&world)
                .any(|(p, disabled)| p.0 == i && !disabled)
        );
    }
    assert_eq!(
        room.objects
            .iter()
            .filter(|o| o.all_action == "robocell" && o.enabled)
            .count(),
        3
    );
    assert!(room.objects.iter().any(|o| o.prize && !o.interactive));
    assert_eq!(room.artwork(), "@power-on/random_plant/generator");
}
