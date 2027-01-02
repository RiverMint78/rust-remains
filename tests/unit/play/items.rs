use super::*;
use crate::play::{self, ItemTaken, Trigger};
use crate::progression::{Ability, Curve, Operation};

#[test]
fn investing_checks_the_acting_players_state_and_recalculates_their_bonuses() {
    let mut data = PipData::default();
    data.progression.abilities.push(Ability {
        id: "barter".into(),
        perk: false,
        reward_only: false,
        advanced: false,
        limit: 20,
        requirements: Vec::new(),
        curves: vec![Curve {
            target: "barterLvl".into(),
            op: Operation::Set,
            raw: false,
            values: vec![0., 1., 2., 3., 4., 5.],
        }],
    });
    let mut world = World::new();
    world.insert_resource(data);
    world.init_resource::<StoryState>();
    world.init_resource::<Messages<Cue>>();
    let [host, guest] = [PlayerId::HOST, PlayerId(1)].map(|owner| {
        let mut stats = Vitals::new(default());
        stats.progress.skill_points = 2;
        world.spawn((owner, Inventory::default(), stats)).id()
    });
    let invest =
        |world: &mut World| play::spend_points(world, guest, [("barter".into(), 2)].into());
    world.get_mut::<Vitals>(guest).unwrap().health = 0.;
    assert!(!invest(&mut world));
    world.get_mut::<Vitals>(guest).unwrap().health = 100.;
    assert!(invest(&mut world));
    let stats = world.get::<Vitals>(guest).unwrap();
    assert_eq!(stats.progress.skill_points, 0);
    assert_eq!(stats.bonuses.value("barterLvl", 0.), 1.);
    assert_eq!(world.get::<Vitals>(host).unwrap().progress.skill_points, 2);
}

#[test]
#[ignore = "requires compiled workshop recipes"]
fn portable_crafting_requires_a_carried_plan_but_accepts_stored_materials() {
    let (catalog, data) = crate::content::test_game().test_inventory();
    let (index, recipe) = data
        .recipes
        .iter()
        .enumerate()
        .find(|(_, r)| {
            r.station == CraftStation::Lab
                && r.output == Kind::Item
                && !r.single
                && !r.ingredients.is_empty()
                && !r.ingredients.iter().any(|(id, _)| id == &r.product)
        })
        .unwrap();
    let item = |name: &str| catalog.find(Kind::Item, name, 0).unwrap();
    let kit = item("mworklab");
    let plan = item(&recipe.plan);
    let product = recipe.output_id(&catalog);
    let mut stats = Vitals::new(data.physiology);
    stats.progress.skills.insert(recipe.skill.clone(), 20);
    let count = recipe.yield_count(&stats.progress);
    let mut bag = Inventory::default();
    bag.add_stack(kit, 1);
    bag.add_stack(plan, 1);
    let parts = recipe.materials(&catalog).collect::<Vec<_>>();
    for &(id, n) in &parts {
        bag.add_stack(id, n);
        bag.set_stored(id, n);
    }
    bag.set_stored(plan, 1);
    let mut world = World::new();
    world.insert_resource(Room::test_grid(8, 8));
    world.insert_resource(data);
    world.insert_resource(catalog);
    world.init_resource::<Time<Real>>();
    world.init_resource::<StoryState>();
    world.init_resource::<Journey>();
    world.init_resource::<Messages<ItemTaken>>();
    world.init_resource::<Messages<Trigger>>();
    let guest = world
        .spawn((PlayerId(1), Player::new(Vec2::ZERO), bag, stats))
        .id();
    let make = |world: &mut World| play::craft(world, guest, play::WorkAt::Portable(kit), index);
    assert_eq!(make(&mut world), None);
    let mut bag = world.get_mut::<Inventory>(guest).unwrap();
    assert!(parts.iter().all(|&(id, n)| bag.stored(id) == n));
    bag.set_stored(plan, 0);
    assert_eq!(make(&mut world), Some((product, count)));
    let bag = world.get::<Inventory>(guest).unwrap();
    assert!(parts.iter().all(|&(id, _)| bag.stored(id) == 0));
    assert_eq!(bag.quantity(plan), 1);
    assert_eq!(bag.quantity(product), count);
    let items = world.resource::<Messages<ItemTaken>>();
    let received = items
        .get_cursor()
        .read(items)
        .map(|i| (i.owner, i.id, i.count))
        .collect::<Vec<_>>();
    assert_eq!(received, [(PlayerId(1), product, count)]);
}
