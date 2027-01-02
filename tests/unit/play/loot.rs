use super::*;

#[test]
fn rooms_share_loot_rolls_but_saving_does_not_spend_them() {
    let mut host = LootRolls::with_seed(17);
    let mut room = host.clone();
    let mut save = host.snapshot();
    let mut expected = fastrand::Rng::with_seed(17);
    let first = expected.u64(..);
    assert_eq!(save.rng().u64(..), first);
    assert_eq!(room.rng().u64(..), first);
    assert_eq!(host.rng().u64(..), expected.u64(..));
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled container tables"]
fn offscreen_loot_spends_a_broken_container_and_keeps_its_ambush_local() {
    let (catalog, pip) = crate::content::inventory_tables();
    let region = crate::content::test_land("surf");
    let mut room = crate::creature::tests::arena();
    room.region = "surf".into();
    let mut source = region
        .rooms
        .values()
        .flat_map(|r| &r.objects)
        .find(|obj| obj.kind == Kind::Container)
        .unwrap()
        .clone();
    source.body = false;
    source.broken = true;
    source.contents = vec![LootSpec {
        origin: Default::default(),
        kind: GoodKind::Item,
        id: "money".into(),
        variant: 0,
        size: pip.pickup_sizes["money"],
        quantity: Quantity::Fixed(8),
        fall_sound: pip.entries[&GoodKind::Item]["money"].fall.clone(),
    }];
    source.pool = Some(crate::room::ContainerPool::Bloat);
    room.objects.push(source);
    let opener = Opener {
        stats: &Vitals::new(pip.physiology),
        bag: &Inventory::default(),
        catalog,
    };
    let mut rolls = LootRolls::with_seed(10);
    let mut limits = BTreeMap::new();
    let mut floor = Vec::new();
    let mut release = || {
        offscreen_loot(
            &mut room,
            0,
            vec2(2.5, 3.),
            (3., 3.),
            &mut limits,
            &mut rolls,
            pip,
            opener,
            &mut floor,
        )
    };
    let request = release().unwrap();
    assert_eq!((request.id, request.source, request.count), ("bloat", 0, 1));
    assert!(release().is_none());
    assert_eq!(floor.len(), 1);
    let item = &floor[0];
    assert_eq!((item.id.as_str(), item.count), ("money", 4));
    assert!(item.grounded && item.fall_sound.is_empty());

    // A second container goes over a real cliff. No floor entity or local
    // ambush is emitted, even if the same slot is checked again.
    use bevy::ecs::system::RunSystemOnce;
    room.objects[0].broken = false;
    room.objects[0].pool = Some(crate::room::ContainerPool::Bloat);
    room.objects[0].contents = vec![LootSpec::item(pip, "potHP", 2)];
    room.objects[0].opened = false;
    room.objects[0].lock.level = 4;
    room.objects[0].lock.initial = 4;
    room.objects[0].trap = Some(crate::room::Trap::mine(2));
    room.objects[0].interactive = false;
    let feet = vec2(4.5, 1.);
    let mut world = World::new();
    world.init_resource::<Messages<Trigger>>();
    world.init_resource::<Messages<ItemTaken>>();
    world
        .run_system_once(move |mut receipts: Receipts| {
            let mut bag = Inventory::default();
            let stats = Vitals::new(pip.physiology);
            let mut collector = Collector {
                owner: PlayerId::HOST,
                rolls: &mut rolls,
                data: pip,
                catalog,
                stats: &stats,
                feet,
            };
            for _ in 0..2 {
                receipts.lose_object(
                    &mut room,
                    0,
                    (3., 3.),
                    &mut limits,
                    &mut collector,
                    (&mut bag, &mut Focus::default()),
                );
            }
            assert_eq!(
                bag.quantity(catalog.find(GoodKind::Item, "potHP", 0).unwrap()),
                2
            );
            let recovered = &room.objects[0];
            assert!(recovered.opened && !recovered.has_loot());
            assert!(!recovered.broken && !recovered.interactive);
            assert_eq!(recovered.lock.level, 0);
            let trap = recovered.trap.unwrap();
            assert!(!trap.active());
        })
        .unwrap();
    let mut taken = world.resource_mut::<Messages<ItemTaken>>();
    assert_eq!(taken.len(), 1);
    let pickup = taken.drain().next().unwrap();
    assert_eq!((pickup.feet, pickup.count), (Some(feet), 2));
}

#[test]
#[ignore = "requires the compiled fortune perk"]
fn fortune_only_multiplies_new_currency() {
    let data = &crate::content::PIP;
    let mut stats = Vitals::new(data.physiology);
    stats.progress.perks.insert("fortune".into(), 1);
    stats.recalculate(data);
    let mut rng = fastrand::Rng::with_seed(1);
    for (id, count) in [("money", 10), ("bit", 7)] {
        let spec = LootSpec {
            origin: Default::default(),
            kind: GoodKind::Item,
            id: id.into(),
            variant: 0,
            quantity: Quantity::Fixed(5),
            fall_sound: String::new(),
            size: [1., 1.],
        };
        let drop =
            Drop::reward(spec.clone(), Vec2::ZERO, &mut rng, &stats, data, 1., false).unwrap();
        assert_eq!(drop.count, count);
        assert_eq!(Drop::discarded(spec, Vec2::ZERO, &mut rng).count, 5);
    }
}

fn receive_weapon(
    tables: (&Catalog, &PipData),
    recipient: (&Vitals, &mut Inventory),
    id: crate::catalog::Id,
    source: Acquisition,
) -> Focus {
    let mut focus = Focus::default();
    ItemTaken {
        owner: PlayerId::HOST,
        id,
        count: 1,
        feet: None,
    }
    .acquire(tables, recipient, default(), &mut focus, source)
    .unwrap();
    focus
}

#[test]
#[ignore = "requires the compiled weapon and skill tables"]
fn duplicate_repairs_follow_skill_and_salvage_uses_the_incoming_copy() {
    let (catalog, data) = crate::content::inventory_tables();
    let weapon = catalog.find(GoodKind::Weapon, "railway", 0).unwrap();
    let frag = catalog.find(GoodKind::Item, "frag", 0).unwrap();
    let mut stats = Vitals::new(data.physiology);
    for (skill, expected) in [(0, 220), (10, 260), (20, 300)] {
        stats.progress.skills.insert("repair".into(), skill);
        for (old, incoming, perk) in [(0.5, 0.25, 0), (0.25, 0.5, 1)] {
            stats.progress.perks.insert("sparepart".into(), perk);
            stats.recalculate(data);
            let mut bag = Inventory::default();
            bag.take_drop(catalog, weapon, 1, old, default(), default())
                .unwrap();
            receive_weapon(
                (catalog, data),
                (&stats, &mut bag),
                weapon,
                Acquisition::Drop {
                    condition: incoming,
                    reveal_hidden: false,
                    rolls: &mut LootRolls::default(),
                },
            );
            assert_eq!(
                bag.repair_condition(catalog, data, weapon),
                Some((expected, 400))
            );
            assert_eq!(bag.quantity(frag), u32::from(perk));
        }
    }
}

#[test]
#[ignore = "requires the compiled weapon and skill tables"]
fn duplicate_salvage_follows_the_copied_trial_loot_stream() {
    let (catalog, data) = crate::content::inventory_tables();
    let mut stats = Vitals::new(data.physiology);
    stats.progress.perks.insert("sparepart".into(), 1);
    stats.recalculate(data);
    // The tool chest in the tech trial can roll a worn knife. A spare
    // yields one part half the time, with no ammunition roll involved.
    let id = catalog.find(GoodKind::Weapon, "knife", 0).unwrap();
    let frag = catalog.find(GoodKind::Item, "frag", 0).unwrap();
    let settle = |rolls: &mut LootRolls| {
        let mut bag = Inventory::default();
        bag.take(catalog, id, default()).unwrap();
        receive_weapon(
            (catalog, data),
            (&stats, &mut bag),
            id,
            Acquisition::Drop {
                condition: 0.7,
                reveal_hidden: false,
                rolls,
            },
        );
        bag.quantity(frag)
    };
    let mut live = LootRolls::with_seed(17);
    let mut copy = live.snapshot();
    let saved = settle(&mut copy);
    assert_ne!(live.rng().get_seed(), copy.rng().get_seed());
    assert_eq!(saved, settle(&mut live));
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled weapon variants and ammunition"]
fn purchases_and_gifts_keep_hidden_gear_until_manual_pickup() {
    let (catalog, data) = crate::content::inventory_tables();
    let [base, upgrade] = [0, 1].map(|v| catalog.find(GoodKind::Weapon, "pp127mm", v).unwrap());
    let ammo = catalog.find(GoodKind::Item, "p127", 0).unwrap();
    let stats = Vitals::new(data.physiology);
    let tables = (catalog, data);
    let mut bag = Inventory::default();
    let focus = receive_weapon(
        tables,
        (&stats, &mut bag),
        base,
        Acquisition::Purchase(0.6345),
    );
    assert_eq!(bag.durability(base), Some(888. / 1400.));
    assert!(bag.selected().is_none() && focus.notices.is_empty());
    bag.set_hidden(catalog, base, true).unwrap();
    let focus = receive_weapon(tables, (&stats, &mut bag), upgrade, Acquisition::Gift);
    assert!(bag.hidden(upgrade));
    assert_eq!(bag.durability(base), None);
    assert_eq!(bag.quantity(ammo), 0);
    let notices: Vec<&str> = focus.notices.iter().map(|n| n.key.as_ref()).collect();
    assert_eq!(notices, ["info/takeWeapon", "info/repairWeapon"]);
    receive_weapon(
        tables,
        (&stats, &mut bag),
        base,
        Acquisition::Drop {
            condition: 0.5,
            reveal_hidden: true,
            rolls: &mut LootRolls::default(),
        },
    );
    assert_eq!(bag.owned_variant(base), Some(upgrade));
    assert!(!bag.hidden(upgrade) && bag.quantity(ammo) > 0);
}

#[cfg(feature = "client")]
#[test]
fn pickup_notices_keep_counts_separate_from_highlighted_names() {
    let catalog = Catalog::fixture(&[("frag", Role::Stack), ("money", Role::Stack)]);
    let [item, money] = ["frag", "money"].map(|name| catalog.grant_id(name).unwrap());
    let mut focus = Focus::default();
    focus.stack_notice(item, 1, "compw");
    focus.stack_notice(item, 3, "compw");
    focus.stack_notice(money, 1, "money");
    let [single, stack, caps] = focus.notices.make_contiguous() else {
        panic!("expected one notice per pickup");
    };
    assert_eq!(single.key, "info/take");
    assert_eq!(stack.key, "info/takeStack");
    assert_eq!((stack.item, stack.value), (Some(item), Some(3)));
    assert_eq!(caps.key, stack.key);
    assert_eq!(caps.name.as_deref(), Some("pip/currency"));
    assert_eq!((caps.item, caps.value), (None, Some(1)));
}

fn pickup_world(journey: Journey, room: Room) -> World {
    let (catalog, data) = crate::content::test_game().test_inventory();
    let mut world = World::new();
    world.insert_resource(journey);
    world.insert_resource(room);
    world.insert_resource(catalog);
    world.insert_resource(data);
    world.init_resource::<LootRolls>();
    let mut time = Time::<Fixed>::from_hz(f64::from(crate::SIMULATION_HZ));
    time.advance_by(time.timestep());
    world.insert_resource(time);
    world.init_resource::<Messages<Trigger>>();
    world.init_resource::<Messages<ItemTaken>>();
    world
}

#[cfg(feature = "coop")]
#[test]
#[ignore = "requires compiled inventory"]
fn guests_deliver_world_items_and_borrow_keys_only_from_the_host() {
    use bevy::ecs::system::RunSystemOnce;
    let room = Room::test_grid(8, 5);
    let feet = vec2(1., room.player.height * 0.5 - 0.125);
    let mut world = pickup_world(Journey::default(), room);
    world.init_resource::<Messages<HostPickup>>();
    world.init_resource::<Time<Real>>();
    let physiology = world.resource::<PipData>().physiology;
    let [imported, found, trial, potion] = ["key_raiders", "key_sewer", "tool_calipers", "potHP"]
        .map(|name| {
            world
                .resource::<Catalog>()
                .find(GoodKind::Item, name, 0)
                .unwrap()
        });
    let mut bag = Inventory::default();
    bag.add_stack(imported, 1);
    let guest = world
        .spawn((
            crate::RemotePlayer,
            coop::GUEST,
            Player::new(Vec2::X),
            Vitals::new(physiology),
            bag,
        ))
        .id();
    let request = |name, origin| {
        let mut spec = LootSpec::test_item(name, [0.25; 2]);
        spec.origin = origin;
        let mut drop = Drop::placed(spec, feet, PickupPolicy::Manual);
        drop.take(coop::GUEST);
        drop
    };
    world.spawn(request("key_sewer", LootOrigin::Ordinary));
    world.spawn(request("potHP", LootOrigin::Important("cache".into())));
    world.run_system_once(collect).unwrap();
    world.spawn((
        request("tool_calipers", LootOrigin::TrialDelivery),
        physics::FellIntoPit,
    ));
    world.run_system_once(pit_receipts).unwrap();
    let host = world
        .spawn((
            PlayerId::HOST,
            Player::new(Vec2::ZERO),
            Vitals::new(physiology),
            Inventory::default(),
        ))
        .id();
    world.run_system_once(party::give_host_pickups).unwrap();
    let takes = world
        .resource::<Messages<Trigger>>()
        .iter_current_update_messages();
    assert_eq!(
        takes
            .filter(|t| matches!(t, Trigger::Take(name, coop::GUEST) if name == "key_sewer"))
            .count(),
        1
    );
    world.run_system_once(party::share_host_access).unwrap();
    let visitor = world.get::<Inventory>(guest).unwrap();
    let owner = world.get::<Inventory>(host).unwrap();
    assert_eq!(
        [imported, found, trial, potion].map(|id| visitor.quantity(id)),
        [1, 0, 0, 1]
    );
    assert_eq!(
        [imported, found, trial, potion].map(|id| owner.quantity(id)),
        [0, 1, 1, 0]
    );
    let catalog = world.resource::<Catalog>();
    let journey = world.resource::<Journey>();
    let mut door = crate::content::test_land("nio")
        .rooms
        .into_values()
        .flat_map(|room| room.objects)
        .find(|obj| obj.lock_key == "key_sewer" && obj.lock.level > 0)
        .unwrap();
    assert!(door.unlock_with_key(visitor, catalog, journey));
    door.lock.level = 1;
    door.lock_key = "key_raiders".into();
    assert!(!door.unlock_with_key(owner, catalog, journey));
    assert!(door.unlock_with_key(visitor, catalog, journey));
}

#[test]
#[ignore = "requires compiled inventory"]
fn a_pickup_has_one_recipient_by_request_then_reach_then_distance_then_id() {
    use bevy::ecs::system::RunSystemOnce;
    let room = Room::test_grid(8, 5);
    let y = room.player.height * 0.5 - 0.125;
    let mut world = pickup_world(Journey::default(), room);
    let potion = world
        .resource::<Catalog>()
        .find(GoodKind::Item, "potHP", 0)
        .unwrap();
    let physiology = world.resource::<PipData>().physiology;
    let placed = |x, width| {
        Drop::placed(
            LootSpec::test_item("potHP", [width, 0.25]),
            vec2(x, y),
            PickupPolicy::Automatic,
        )
    };
    let [third, guest, host] = [
        (PlayerId(2), 0.5),
        (PlayerId(1), 0.25),
        (PlayerId::HOST, 0.),
    ]
    .map(|(id, x)| {
        world
            .spawn((
                id,
                Player::new(vec2(x, 0.)),
                Vitals::new(physiology),
                Inventory::default(),
                Focus {
                    pickup_time: 1.,
                    ..default()
                },
            ))
            .id()
    });
    world.entity_mut(guest).insert(crate::RemotePlayer);
    world.entity_mut(third).insert(crate::RemotePlayer);
    let mut contested = placed(0.5, 0.25);
    for id in [PlayerId(1), PlayerId(2), PlayerId::HOST] {
        contested.take(id);
    }
    world.spawn(contested);
    world.run_system_once(collect).unwrap();
    assert_eq!(world.get::<Inventory>(third).unwrap().quantity(potion), 1);
    let mut taken = world.resource_mut::<Messages<ItemTaken>>();
    assert_eq!(taken.len(), 1);
    assert_eq!(taken.drain().next().unwrap().owner, PlayerId(2));
    world.despawn(third);
    for (x, request, downed, recipient) in [
        (0., true, false, PlayerId(1)),
        (0.25, false, false, PlayerId(1)),
        (0.125, false, false, PlayerId::HOST),
        (0., true, true, PlayerId::HOST),
    ] {
        let mut drop = placed(x, 0.25);
        if request {
            drop.take(PlayerId(1));
        }
        let item = world.spawn(drop).id();
        if downed {
            // Damage can land after interaction, before this step's pickup.
            world.get_mut::<Vitals>(guest).unwrap().health = 0.;
            world.get_mut::<Focus>(guest).unwrap().carried = Some(item);
        }
        world.run_system_once(collect).unwrap();
        assert!(world.get::<Drop>(item).is_none());
        let mut taken = world.resource_mut::<Messages<ItemTaken>>();
        assert_eq!(taken.len(), 1);
        assert_eq!(taken.drain().next().unwrap().owner, recipient);
    }
    assert_eq!(world.get::<Inventory>(host).unwrap().quantity(potion), 2);
    assert_eq!(world.get::<Inventory>(guest).unwrap().quantity(potion), 2);

    world.get_mut::<Vitals>(guest).unwrap().health = 1.;
    // The closer player's filter only opts that player out.
    use crate::options::PickupRule::{MedAll, StuffAll};
    for rule in [MedAll, StuffAll] {
        world
            .get_mut::<Controls>(host)
            .unwrap()
            .pickups
            .toggle(rule);
    }
    world.spawn(placed(0., 0.25));
    world.run_system_once(collect).unwrap();
    assert_eq!(world.get::<Inventory>(guest).unwrap().quantity(potion), 3);
    world.get_mut::<Controls>(host).unwrap().pickups = default();

    // The guest is nearer the center, but only the host can take the long item now.
    world.get_mut::<Player>(guest).unwrap().feet = vec2(1.25, 1.);
    world.spawn(placed(1.25, 2.));
    world.run_system_once(collect).unwrap();
    assert_eq!(world.get::<Inventory>(host).unwrap().quantity(potion), 3);
}

#[test]
#[ignore = "requires the compiled inventory and floor items"]
fn overweight_loot_stays_put_until_explicitly_requested() {
    use bevy::ecs::system::RunSystemOnce;

    let camp = crate::content::test_land("rbl");
    let at = camp
        .trial_origins
        .keys()
        .copied()
        .find(|at| !camp.rooms[at].trial.as_ref().unwrap().sealed)
        .unwrap();
    let (journey, mut room) = Journey::enter(camp, Some(at)).unwrap();
    room.trial.as_mut().unwrap().closed = true;
    let player = Player::new(vec2(3., 2.));
    let torso = player.center(&room);
    let mut drop = Drop::placed(
        LootSpec::test_item("potHP", [0.5, 0.5]),
        torso + vec2(1., -0.25),
        PickupPolicy::Automatic,
    );
    drop.count = 10000;
    drop.origin = LootOrigin::Limited("potHP".into());
    drop.grounded = true;
    let mut world = pickup_world(journey, room);
    let mut stats = Vitals::new(world.resource::<PipData>().physiology);
    stats.progress.rules.limited_weight = true;
    let bag = Inventory::new_game(world.resource::<Catalog>(), false);
    let host = world
        .spawn((
            player,
            stats,
            bag,
            Focus {
                pickup_time: 1.,
                ..default()
            },
        ))
        .id();
    let item = world.spawn(drop).id();
    world.run_system_once(collect).unwrap();
    let mut drop = world.get_mut::<Drop>(item).unwrap();
    assert!(drop.grounded && drop.velocity == Vec2::ZERO && drop.available_for_lift());
    drop.take(PlayerId::HOST);
    world.run_system_once(collect).unwrap();
    let drop = world.get::<Drop>(item).unwrap();
    assert!(!drop.grounded && drop.velocity.x < 0. && !drop.available_for_lift());

    // Leave the completed trial without explicitly requesting this stack.
    world.get_mut::<Drop>(item).unwrap().cancel_pickup();
    let door = world.resource_scope(|world, mut journey: Mut<Journey>| {
        let room = world.resource::<Room>();
        let back = room
            .objects
            .iter()
            .position(|o| o.kind == Kind::Backtrack && o.uid == "begin")
            .unwrap();
        assert!(journey.use_door(room, back, PlayerId::HOST, Vec2::ONE));
        let door = &room.objects[back];
        Vec2::from(door.center) - Vec2::Y * door.size[1] * 0.5
    });
    world.run_system_once(collect).unwrap();
    assert!(world.get::<Drop>(item).unwrap().available_for_lift());
    assert!(world.resource::<Messages<Trigger>>().is_empty());

    // The host exits with the party. The nearest eligible guest can
    // collect loose supplies without standing right at the exit.
    world.get_mut::<Player>(host).unwrap().feet = door;
    let mut stats = Vitals::new(world.resource::<PipData>().physiology);
    stats.progress.rules.limited_weight = true;
    let guest = world
        .spawn((
            PlayerId(1),
            Player::new(door + Vec2::X * 6.),
            stats,
            Inventory::default(),
        ))
        .id();
    let spare = world
        .spawn(Drop::placed(
            LootSpec::test_item("potHP", [0.5, 0.5]),
            door + Vec2::X * 12.,
            PickupPolicy::Automatic,
        ))
        .id();
    world.run_system_once(collect).unwrap();
    assert!(world.get::<Drop>(spare).is_none());
    let potion = world
        .resource::<Catalog>()
        .find(GoodKind::Item, "potHP", 0)
        .unwrap();
    assert_eq!(world.get::<Inventory>(guest).unwrap().quantity(potion), 1);
    assert!(world.get::<Drop>(item).is_some());
}
