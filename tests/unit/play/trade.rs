use super::*;
use crate::catalog::{Definition, Detail};
use crate::{motor::Player, play, room::Room, story::StoryState};
use avian2d::prelude::Position;

pub(crate) fn field_market() -> (App, [OpenTrade; 2]) {
    let game = crate::content::test_game();
    let mut app = App::new();
    let region = crate::content::test_land("rbl");
    let mut journey = Journey::default();
    let mut room = Room::test_grid(12, 8);
    room.objects = region.rooms[&region.start].objects[..2].to_vec();
    let (catalog, data) = game.test_inventory();
    // Two placements share a pool, with different remaining stock and cash.
    room.region = "random_plant".into();
    room.name = "random_plant/market".into();
    for (actor, count) in room.objects.iter_mut().zip([2, 3]) {
        actor.kind = crate::room::Kind::Npc;
        actor.script_on_touch = false;
        actor.lock.level = 0;
        actor.trap = None;
        actor.interactive = true;
        actor.enabled = true;
        actor.size = [1., 1.];
        actor.id = "vendor".into();
        actor.all_action = "vr".into();
        actor.code = format!("shop{count}");
        let key = format!("{}/{}", room.name, actor.code);
        let mut campaign = journey.campaign.write();
        let stock = campaign.vendors.shops.entry(key).or_default();
        stock.till = Some(100 * count);
        for name in ["pot1", "p32", "s_hsword"] {
            let lot = Lot {
                count,
                condition: 1.,
                level: 0,
                barter: 0,
            };
            stock.goods.insert((Kind::Item, name.into(), 0), lot);
        }
    }
    app.insert_resource(room)
        .insert_resource(journey)
        .insert_resource(catalog)
        .insert_resource(data)
        .init_resource::<StoryState>()
        .init_resource::<Time<Virtual>>()
        .init_resource::<Time<Real>>()
        .add_message::<crate::play::ItemTaken>()
        .add_message::<crate::play::Trigger>();
    let world = app.world_mut();
    let vendors = [0, 1].map(|index| {
        let shop = world.resource::<Room>().objects[index].shop().unwrap();
        OpenTrade(
            world
                .spawn((crate::play::Prop(index), Position::default()))
                .id(),
            shop,
            PlayerId::HOST,
        )
    });
    (app, vendors)
}

#[test]
#[ignore = "requires compiled field shops"]
fn a_direct_visit_cannot_bypass_cover_or_a_pending_unlock() {
    let (mut app, [vendor, _]) = field_market();
    let world = app.world_mut();
    let buyer = world
        .spawn((
            PlayerId(1),
            Player::new(vec2(1.5, 2.)),
            Inventory::default(),
            Vitals::new(default()),
        ))
        .id();
    world.get_mut::<Position>(vendor.0).unwrap().0 = vec2(3.5, 3.);
    let wall = |world: &mut World, solid| {
        let room = &mut *world.resource_mut::<Room>();
        for row in room.tiles.chunks_exact_mut(room.columns as usize) {
            row[2].solid = solid;
        }
    };
    wall(world, true);
    assert!(!Trade::visit(world, buyer, vendor.0));
    wall(world, false);
    world.resource_mut::<Room>().objects[0].lock.level = 1;
    assert!(!Trade::visit(world, buyer, vendor.0));
    world.resource_mut::<Room>().objects[0].lock.level = 0;
    assert!(Trade::visit(world, buyer, vendor.0));
    world.resource_mut::<Room>().objects[0].enabled = false;
    let potion = world.resource::<Catalog>().grant_id("pot1").unwrap();
    assert_eq!(Trade::buy(world, buyer, potion, 1), Err("info/noAct"));
}

#[test]
#[ignore = "requires compiled field shops"]
fn guest_checks_out_against_personal_stock_until_reopening() {
    let (mut app, [vendor, _]) = field_market();
    let world = app.world_mut();
    let [money, potion, ammo] =
        ["money", "pot1", "p32"].map(|id| world.resource::<Catalog>().grant_id(id).unwrap());
    let stock_key = "random_plant/market/shop2";
    world
        .resource_mut::<Journey>()
        .campaign
        .write()
        .vendors
        .shops
        .get_mut(stock_key)
        .unwrap()
        .goods
        .get_mut(&(Kind::Item, "p32".into(), 0))
        .unwrap()
        .level = 2;
    let [host, guest] = [PlayerId::HOST, PlayerId(1)].map(|owner| {
        let mut bag = Inventory::default();
        bag.add_stack(money, 10_000);
        let mut stats = Vitals::new(world.resource::<PipData>().physiology);
        if owner != PlayerId::HOST {
            stats.progress.gain(5000);
        }
        world
            .spawn((owner, Player::new(Vec2::ZERO), bag, stats))
            .id()
    });
    assert!(Trade::visit(world, guest, vendor.0));
    assert_eq!(world.get::<Trade>(guest).unwrap().available(ammo), 2);
    // Knockback prevents a new visit but doesn't cancel the open one.
    world.get_mut::<Player>(guest).unwrap().feet.x = crate::play::REACH + 1.;
    assert!(!Trade::visit(world, guest, vendor.0));
    assert_eq!(
        world.get::<Inventory>(guest).unwrap().quantity(money),
        10_000
    );
    // A teammate may hand over the weapon while the shop is open.
    let plan = world.resource::<Catalog>().grant_id("s_hsword").unwrap();
    assert_eq!(world.get::<Trade>(guest).unwrap().available(plan), 1);
    world.resource_scope(|world, catalog: Mut<Catalog>| {
        let sword = catalog.grant_id("hsword").unwrap();
        world
            .get_mut::<Inventory>(guest)
            .unwrap()
            .take(&catalog, sword, default())
            .unwrap();
    });
    assert_eq!(Trade::buy(world, guest, plan, 1), Ok(0));
    assert_eq!(world.get::<Trade>(guest).unwrap().available(plan), 0);
    assert_eq!(Trade::buy(world, guest, potion, 3), Ok(2));
    assert_eq!(Trade::buy(world, guest, potion, 1), Ok(0));
    assert_eq!(Trade::sell(world, guest, potion, 1), Ok(1));
    assert_eq!(world.get::<Inventory>(guest).unwrap().quantity(potion), 1);
    assert_eq!(
        world.resource::<Journey>().campaign.read().vendors.shops[stock_key].till,
        Some(200)
    );
    assert!(Trade::visit(world, host, vendor.0));
    assert_eq!(world.get::<Trade>(host).unwrap().available(ammo), 0);
    assert_eq!(world.get::<Trade>(host).unwrap().available(potion), 2);
    assert_eq!(Trade::buy(world, host, potion, 2), Ok(2));
    assert_eq!(world.get::<Trade>(guest).unwrap().available(potion), 1);
    Trade::close(world, guest);
    world.get_mut::<Player>(guest).unwrap().feet.x = 0.;
    assert!(Trade::visit(world, guest, vendor.0));
    assert_eq!(world.get::<Trade>(guest).unwrap().available(potion), 0);
    assert!(!world.resource::<Time<Virtual>>().is_paused());
    let items = world.resource::<Messages<crate::play::ItemTaken>>();
    let owners = items
        .get_cursor()
        .read(items)
        .map(|i| i.owner)
        .collect::<Vec<_>>();
    assert_eq!(owners, [PlayerId(1), PlayerId::HOST]);
}

#[test]
#[ignore = "requires compiled field shops and equipment"]
fn repairs_charge_the_selected_service_and_the_visiting_player() {
    let (mut app, [vendor, _]) = field_market();
    let world = app.world_mut();
    let catalog = world.resource::<Catalog>();
    let data = world.resource::<PipData>();
    let [kit, frag, money] =
        ["mworkbench", "frag", "money"].map(|id| catalog.grant_id(id).unwrap());
    let weapon = catalog
        .entries()
        .find_map(|(id, def)| {
            let entry = data.entry(def);
            (def.role == Role::Equipment
                && def.variant == 0
                && entry.max_hp >= 100
                && entry.price >= 100.
                && entry.repair_eff > 0.1)
                .then_some(id)
        })
        .unwrap();
    let stats = Vitals::new(data.physiology);
    let mut bag = Inventory::default();
    bag.take_drop(catalog, weapon, 1, 0.25, default(), default())
        .unwrap();
    bag.add_stack(kit, 1);
    bag.add_stack(frag, 1);
    bag.add_stack(money, 1);
    let player = world
        .spawn((PlayerId::HOST, Player::new(Vec2::ZERO), bag, stats))
        .id();
    assert!(Trade::visit(world, player, vendor.0));
    assert_eq!(Trade::repair(world, player, weapon), Ok(1));
    let after_payment = world
        .get::<Inventory>(player)
        .unwrap()
        .durability(weapon)
        .unwrap();
    assert!(after_payment > 0.25);
    let station = play::WorkAt::Portable(kit);
    assert!(play::maintain(
        world,
        player,
        station,
        play::Maintenance::Repair,
        weapon
    ));
    let bag = world.get::<Inventory>(player).unwrap();
    assert_eq!((bag.quantity(money), bag.quantity(frag)), (0, 0));
    assert!(bag.durability(weapon).unwrap() > after_payment);
    assert_eq!(
        world.resource::<Journey>().campaign.read().vendors.shops["random_plant/market/shop2"].till,
        Some(201)
    );
}

#[test]
#[ignore = "requires compiled field shops"]
fn checkout_rejects_partial_credit_or_delivery_before_transferring_anything() {
    use bevy::ecs::system::SystemState;
    let (mut app, [vendor, _]) = field_market();
    let world = app.world_mut();
    let mut state = SystemState::<(ItemData, Commands)>::new(world);
    let (c, mut commands) = state.get_mut(world).unwrap();
    let stats = &Vitals::new(c.data.physiology);
    let mut bag = Inventory::default();
    let mut trade = Trade::open(vendor, &c.room.objects[0], &c, stats, &mut commands).unwrap();
    trade.quote(&c, &bag, stats);
    let [money, potion, ammo, plan, sword] =
        ["money", "pot1", "p32", "s_hsword", "hsword"].map(|key| c.catalog.grant_id(key).unwrap());
    let mut focus = Focus::default();
    let mut checkout = |trade: &mut Trade, bag: &mut Inventory| {
        let mut received = Vec::new();
        trade
            .transact(
                &c,
                bag,
                stats,
                default(),
                &mut commands,
                &mut received,
                &mut focus,
            )
            .unwrap();
        received
    };
    bag.add_stack(money, u32::MAX);
    bag.add_stack(potion, u32::MAX);
    bag.set_stored(potion, 5);
    let caps = bag.quantity(money);
    let held = bag.quantity(potion);
    // A price displayed before a barter change needs a fresh confirmation.
    trade.basket.insert(ammo, 1);
    trade.quotes.get_mut(&ammo).unwrap().price += CAP;
    assert!(checkout(&mut trade, &mut bag).is_empty());
    trade.quote(&c, &bag, stats);
    trade.basket.extend([(ammo, 1), (potion, 1)]);
    assert!(checkout(&mut trade, &mut bag).is_empty());
    assert_eq!((bag.quantity(money), bag.quantity(ammo)), (caps, 0));

    // A plan is sold singly even if the shop holds several copies.
    // Receiving its weapon after selecting it invalidates the whole order.
    trade.clear();
    trade.select(&c.catalog, plan, Selection::Add(u32::MAX), caps);
    assert_eq!(trade.basket[&plan], 1);
    trade.basket.insert(ammo, 1);
    bag.take(&c.catalog, sword, default()).unwrap();
    assert!(checkout(&mut trade, &mut bag).is_empty());
    assert_eq!(
        (bag.quantity(money), bag.quantity(ammo), bag.quantity(plan)),
        (caps, 0, 0)
    );
    trade.quote(&c, &bag, stats);
    assert!(!trade.quotes.contains_key(&plan));

    trade.clear();
    trade.side = Side::Sell;
    trade.quote(&c, &bag, stats);
    trade.basket.insert(potion, 1);
    checkout(&mut trade, &mut bag);
    assert_eq!((bag.quantity(potion), trade.till()), (held, Some(200)));
    let price = trade.total() as u32;
    bag.remove_up_to(money, price);
    checkout(&mut trade, &mut bag);
    assert_eq!(
        (bag.quantity(potion), bag.quantity(money)),
        (held - 1, caps)
    );
    state.apply(world);
}

#[test]
fn restock_rounds_only_fractional_units_up() {
    assert_eq!(refill_limit(25., 1.2), 30);
    assert_eq!(refill_limit(100., 2. + 0.4), 240);
    assert_eq!(refill_limit(6.3, 1.), 7);
    assert_eq!(refill_limit(6.3, 2.), 13);
}

#[test]
#[ignore = "requires compiled 1.04 vendor data"]
fn carrying_capacity_goods_require_limited_weight_and_stay_sold() {
    let data = &crate::content::PIP;
    let journey = Journey::default();
    for (vendor, item) in [
        ("vendor_weapon", "bag1"),
        ("vendor_sr", "bag2"),
        ("vendor_mage", "potion_consc"),
        ("vendor_zebr", "potion_consc"),
    ] {
        let selected = data
            .vendors
            .iter()
            .find(|o| o.vendor == vendor && o.id == item)
            .unwrap();
        assert_eq!(selected.level, 12);
        assert!(!selected.unlocked(false, &journey));
        assert!(selected.unlocked(true, &journey));
        let key = (selected.kind, selected.id.clone(), selected.variant);
        let mut stock = Stock::default();
        stock.supply(&[selected], None);
        assert_eq!(stock.goods[&key].count, 1);
        stock.goods.get_mut(&key).unwrap().count = 0;
        stock.supply(&[selected], Some(1.));
        assert_eq!(stock.goods[&key].count, 0);
    }
}

#[test]
#[ignore = "requires compiled 1.04 item bonuses"]
fn paused_transfers_update_capacity_without_resetting_stats_on_every_edit() {
    let (catalog, data) = crate::content::test_game().test_inventory();
    let pack = catalog.find(Kind::Item, "bag1", 0).unwrap();
    let caps = catalog.find(Kind::Item, "money", 0).unwrap();
    let rifle = catalog.find(Kind::Weapon, "zebr", 0).unwrap();
    let ammo = catalog.find(Kind::Item, "p556", 0).unwrap();
    let mut bag = Inventory::default();
    bag.take(&catalog, rifle, default()).unwrap();
    let mut stats = Vitals::new(data.physiology);
    stats.recalculate(&data);
    let base = stats.limits()[3];
    let mut world = World::new();
    world.insert_resource(catalog);
    world.insert_resource(data);
    let player = world.spawn((bag, stats)).id();
    let mut schedule = Schedule::default();
    schedule.add_systems((crate::magazine::initialize, crate::play::health::carried));
    world
        .get_mut::<Inventory>(player)
        .unwrap()
        .add_stack(pack, 1);
    schedule.run(&mut world);
    let bag = world.get::<Inventory>(player).unwrap();
    assert_eq!((bag.ammo_id(rifle), bag.loaded(rifle)), (Some(ammo), 0));
    assert_eq!(
        world.get::<Vitals>(player).unwrap().limits()[3],
        base + 500.
    );
    world.clear_trackers();
    world
        .get_mut::<Inventory>(player)
        .unwrap()
        .add_stack(caps, 1);
    schedule.run(&mut world);
    assert!(
        !world
            .entity(player)
            .get_ref::<Vitals>()
            .unwrap()
            .is_changed()
    );
    world
        .get_mut::<Inventory>(player)
        .unwrap()
        .consume_one(pack);
    schedule.run(&mut world);
    assert_eq!(world.get::<Vitals>(player).unwrap().limits()[3], base);
}

#[test]
fn field_trader_checks_cash_before_sale_but_does_not_save_the_till() {
    let mut stock = Stock {
        till: Some(4),
        ..default()
    };
    assert_eq!(stock.pay_sale(4 * CAP + 1), Err("info/noSell"));
    assert_eq!(stock.till, Some(4));
    stock.pay_sale(3 * CAP + 1).unwrap();
    assert_eq!(stock.till, Some(0));

    let saved = postcard::to_allocvec(&stock).unwrap();
    let mut loaded: Stock = postcard::from_bytes(&saved).unwrap();
    assert_eq!(loaded.till, None);
    loaded.pay_sale(4 * CAP + 1).unwrap();
}

#[test]
fn variants_share_one_order_slot_but_stacks_do_not() {
    let row = |role, variant| Definition {
        name: "sample".into(),
        variant,
        role,
        alicorn_only: false,
        detail: Detail::Hidden,
    };
    let catalog = Catalog::build(vec![
        row(Role::Equipment, 0),
        row(Role::Equipment, 1),
        row(Role::Stack, 0),
    ])
    .unwrap();
    let base = catalog.find(Kind::Weapon, "sample", 0).unwrap();
    let upgraded = catalog.find(Kind::Weapon, "sample", 1).unwrap();
    let stack = catalog.find(Kind::Item, "sample", 0).unwrap();
    for (first, other) in [(base, upgraded), (upgraded, base)] {
        let mut trade = Trade::default();
        for id in [first, other] {
            trade.quotes.insert(id, Quote::new(1, 5., 1.));
        }
        trade.quotes.insert(stack, Quote::new(10, 0.7, 1.));
        trade.select(&catalog, first, Selection::Add(1), 12);
        trade.select(&catalog, other, Selection::Add(u32::MAX), 12);
        assert!(!trade.basket.contains_key(&other));
        trade.select(&catalog, stack, Selection::Add(u32::MAX), 12);
        assert_eq!(trade.total(), 12);
        assert!(trade.valid_order(&catalog));
        // The checkout guard also rejects a stale or malformed selection.
        trade.basket.insert(other, 1);
        assert!(!trade.valid_order(&catalog));
        trade.select(&catalog, first, Selection::Remove(1), 12);
        assert!(trade.valid_order(&catalog));
    }
}
