#![cfg(feature = "physics")]
//! End-to-end interaction checks using the real training scene and the same
//! fixed-step plugins as the client. Only the keyboard and pointer drive play.
use avian2d::prelude::{Collider, ColliderDisabled, Position};
use bevy::{
    input::ButtonState::{self, Pressed, Released},
    prelude::*,
};
use rust_remains::{
    SIMULATION_HZ,
    catalog::{Catalog, Kind},
    inventory::Inventory,
    motor::Player,
    play::{Drop, Focus, Loadout, LootRolls, PlayPlugin, Pointer, Prop, UseShortcut, Vitals},
    room::{Room, SwitchLink, TILE},
    terrain::Support,
};

struct Session {
    app: App,
    actor: Entity,
}

impl Session {
    fn new() -> Self {
        Self::with_loadout(Loadout::Begin)
    }

    fn with_loadout(loadout: Loadout) -> Self {
        let game = Self::start([4, 1], loadout);
        assert_eq!(game.player().support, Some(Support::Shelf));
        game
    }

    fn start(at: [i32; 2], loadout: Loadout) -> Self {
        Self::setup(at, loadout, |_| {})
    }

    fn setup(at: [i32; 2], loadout: Loadout, prepare: impl FnOnce(&mut Room)) -> Self {
        let region = super::GAME.decode("region").unwrap();
        let (journey, mut room) =
            rust_remains::play::Journey::enter(region, Some([at[0], at[1], 0])).unwrap();
        prepare(&mut room);
        let spawn = room.spawn_point().unwrap();
        let mut app = super::simulation();
        app.insert_resource(room)
            .insert_resource(journey)
            .insert_resource(loadout)
            .insert_resource(LootRolls::with_seed(1))
            .add_plugins(PlayPlugin);
        app.finish();
        app.cleanup();
        app.update();
        let actor = app
            .world_mut()
            .query_filtered::<Entity, With<Player>>()
            .single(app.world())
            .unwrap();
        let mut game = Self { app, actor };
        assert_eq!(game.player().feet, spawn);
        game.until("spawn floor", |p| p.support.is_some());
        game
    }

    fn room(&self) -> &Room {
        self.app.world().resource()
    }
    fn get<T: Component>(&self) -> &T {
        self.app.world().get(self.actor).unwrap()
    }
    fn player(&self) -> &Player {
        self.get()
    }
    fn selected(&self) -> Option<Entity> {
        self.get::<Focus>().selected
    }

    fn prop(&mut self, name: &str) -> (usize, Entity) {
        let index = self
            .room()
            .objects
            .iter()
            .position(|item| item.id == name)
            .unwrap();
        (index, self.prop_entity(index))
    }

    fn prop_entity(&mut self, index: usize) -> Entity {
        self.app
            .world_mut()
            .query::<(Entity, &Prop)>()
            .iter(self.app.world())
            .find(|(_, prop)| prop.0 == index)
            .unwrap()
            .0
    }

    fn point(&mut self, target: Vec2) {
        self.app
            .world_mut()
            .get_mut::<Pointer>(self.actor)
            .unwrap()
            .0 = Some(target);
    }

    fn key(&mut self, key_code: KeyCode, state: ButtonState) {
        self.app
            .world_mut()
            .write_message(super::input::key(key_code, state));
    }

    fn ticks(&mut self, n: u32) {
        for _ in 0..n {
            self.app.update();
        }
    }

    fn tap(&mut self, key: KeyCode) {
        self.key(key, Pressed);
        self.ticks(1);
        self.key(key, Released);
        self.ticks(1);
    }

    fn until(&mut self, description: &str, reached: impl Fn(&Player) -> bool) {
        let mut peak = self.player().feet.y;
        for _ in 0..SIMULATION_HZ * 5 {
            self.ticks(1);
            peak = peak.max(self.player().feet.y);
            if reached(self.player()) {
                return;
            }
        }
        panic!(
            "failed to reach {description}, peak {peak}, player {:?}",
            self.player()
        );
    }

    fn drop_from_spawn(&mut self) {
        self.key(KeyCode::KeyS, Pressed);
        self.tap(KeyCode::Space);
        self.key(KeyCode::KeyS, Released);
        self.until("lower ledge", |p| p.support == Some(Support::Ground));
    }

    fn quantity(&self, name: &str) -> u32 {
        let id = self
            .app
            .world()
            .resource::<Catalog>()
            .find(Kind::Item, name, 0)
            .unwrap();
        self.get::<Inventory>().quantity(id)
    }

    fn box_position(&self, entity: Entity) -> Vec2 {
        self.app.world().get::<Position>(entity).unwrap().0
    }

    fn float_box_to_west_bank(&mut self) -> Entity {
        let room = self.room();
        let index = room
            .objects
            .iter()
            .position(|object| object.id == "woodbox" && room.wet(object.center.into()))
            .expect("the crate placed in the pool");
        let width = room.objects[index].size[0];
        let row = room.objects[index].center[1].floor() as i32;
        let mut pool = (0..room.columns).filter(|&x| room.tile(x, row).water);
        let west = pool.next().unwrap() as f32;
        let east = (pool.next_back().unwrap() + 1) as f32;
        let actor_width = room.player.width;
        self.until("pool edge", |p| p.feet.x < east + actor_width);
        self.key(KeyCode::KeyA, Released);
        self.until("stop by water", |p| p.velocity.x == 0.);

        let board = self.prop_entity(index);
        let mana = self.get::<Vitals>().mana;
        self.point(self.box_position(board));
        self.key(KeyCode::KeyE, Pressed);
        self.key(KeyCode::KeyQ, Pressed);
        self.ticks(1);
        assert!(self.get::<Focus>().carried.is_none());
        self.key(KeyCode::KeyE, Released);
        self.ticks(2);
        self.key(KeyCode::KeyQ, Released);
        assert_eq!(self.get::<Focus>().carried, Some(board));
        let target = vec2(west + width / 2., (row + 1) as f32);
        self.point(target);
        // Allow for water drag, but stop as soon as the crate reaches the bank.
        let arrived = (0..20 * SIMULATION_HZ).any(|_| {
            self.ticks(1);
            self.box_position(board).x <= west + width
        });
        assert!(
            arrived,
            "crate at {:?}, west bank {west}",
            self.box_position(board)
        );
        assert!(self.get::<Vitals>().mana < mana);
        // Before learning Telethrow, E puts the crate down without launching it.
        self.tap(KeyCode::KeyE);
        assert!(self.get::<Focus>().carried.is_none());
        assert!(
            self.app
                .world()
                .resource::<Messages<rust_remains::play::TeleThrow>>()
                .is_empty()
        );
        board
    }

    fn drops(&mut self) -> Vec<Entity> {
        self.app
            .world_mut()
            .query_filtered::<Entity, With<Drop>>()
            .iter(self.app.world())
            .collect()
    }
}

#[test]
#[ignore = "requires the compiled 1.04 room and inventory"]
fn switching_defers_held_keys_and_strike_takes_priority_over_shortcuts() {
    use KeyCode::*;
    let mut game = Session::with_loadout(Loadout::SkipTraining);
    let shortcuts = |game: &Session| game.app.world().resource::<Messages<UseShortcut>>().len();
    game.key(KeyF, Pressed);
    game.key(Digit1, Pressed);
    game.tap(Digit2);
    assert!(game.get::<Inventory>().is_switching());
    assert!(game.player().strike.is_none());
    assert_eq!(shortcuts(&game), 0);

    // Shift changes while waiting. F has priority, and released 2 must be forgotten.
    game.key(ShiftLeft, Pressed);
    game.until("delayed rear kick", |p| p.strike.is_some());
    assert!(game.player().strike.unwrap().rear());
    assert_eq!(shortcuts(&game), 0);
    game.until("recovery", |p| p.strike.is_none());
    game.ticks(1);
    let used = game
        .app
        .world_mut()
        .resource_mut::<Messages<UseShortcut>>()
        .drain()
        .map(|s| s.0)
        .collect::<Vec<_>>();
    assert_eq!(used, [13]);
    game.ticks(2);
    assert_eq!(shortcuts(&game), 0);
    assert!(game.player().strike.is_none());
}

#[test]
#[ignore = "requires the compiled 1.04 room and inventory"]
fn telemaster_extends_reach_but_respects_room_and_mana_limits() {
    use rust_remains::pip_data::PipData;
    // The case across the wall is in the perk's extended range. Make the
    // room fully explored to test a direct hit independently of fog.
    let mut game = Session::setup([2, 1], Loadout::Begin, |room| {
        room.sight.clear = true;
        room.port_off = true;
    });
    let (index, case) = game.prop("case");
    let center = game.box_position(case);
    let feet = center - Vec2::Y * game.room().objects[index].size[1] * 0.5;
    let eye = game.player().feet + Vec2::Y * game.player().height(game.room()) * 0.75;
    assert!((600.0..800.0).contains(&(feet.distance(game.player().feet) * TILE)));
    assert!(!game.room().line_open(eye, center));
    game.point(center);
    game.app
        .world_mut()
        .resource_scope(|world, pip: Mut<PipData>| {
            let mut stats = world.get_mut::<Vitals>(game.actor).unwrap();
            let p = &mut stats.progress;
            while p.level < 15 {
                p.gain(p.remaining() as u32);
            }
            p.skills.insert("tele".into(), 14);
            p.skill_points -= 14;
            assert!(p.eligible(pip.progression.find("telemaster").unwrap()));
            p.perks.insert("telemaster".into(), 1);
            p.perk_points -= 1;
            stats.recalculate(&pip);
        });
    game.tap(KeyCode::KeyQ);
    assert_eq!(game.selected(), Some(case));
    assert!(game.get::<Focus>().carried.is_none());
    game.app.world_mut().resource_mut::<Room>().port_off = false;
    for (mana, carried) in [(199., None), (200., Some(case))] {
        game.app
            .world_mut()
            .get_mut::<Vitals>(game.actor)
            .unwrap()
            .mana = mana;
        game.tap(KeyCode::KeyQ);
        assert_eq!(game.get::<Focus>().carried, carried, "mana {mana}");
    }
}

#[test]
#[ignore = "requires the compiled 1.04 room and inventory"]
fn button_requires_reach_and_aim_and_toggles_both_collision_representations() {
    let mut game = Session::new();
    let (button, button_entity) = game.prop("knop1");
    let (platform, door_entity) = game.prop("platform1");
    let target = Vec2::from(game.room().objects[button].center);
    let center = Vec2::from(game.room().objects[platform].center);
    let span = game.room().objects[platform].size[0] as i32;
    assert!(matches!(
        game.room().objects[button].link.as_deref(),
        Some(SwitchLink::Toggle(ids)) if ids.as_slice() == [platform]
    ));
    let check = |g: &Session, open: bool| {
        assert_eq!(g.room().objects[platform].opened, open);
        assert_eq!(g.room().objects[button].opened, !open);
        assert!(g.app.world().get::<Collider>(door_entity).is_some());
        assert_eq!(
            g.app.world().get::<ColliderDisabled>(door_entity).is_some(),
            open
        );
        for x in 0..span {
            let col = (center.x - span as f32 / 2.).floor() as i32 + x;
            assert_eq!(g.room().tile(col, center.y.floor() as i32).solid, !open);
        }
    };
    check(&game, true);
    game.point(target);
    game.tap(KeyCode::KeyE);
    // Hover identifies the object at any range. E must leave both colliders alone.
    assert_eq!(game.selected(), Some(button_entity));
    check(&game, true);

    game.drop_from_spawn();
    game.key(KeyCode::KeyA, Pressed);
    game.until("pit floor near the button", |p| {
        p.feet.x < target.x + 1. && p.support == Some(Support::Ground)
    });
    game.key(KeyCode::KeyA, Released);
    game.until("stationary in pit", |p| p.velocity.x == 0.);
    game.point(center);
    game.tap(KeyCode::KeyE);
    assert_eq!(game.selected(), Some(door_entity));
    check(&game, true);

    // Hold over empty space, move onto the button, and leave the key down.
    game.point(game.player().feet + Vec2::Y * 2.);
    game.key(KeyCode::KeyE, Pressed);
    game.ticks(2);
    check(&game, true);
    game.point(target);
    game.ticks(1);
    assert_eq!(game.selected(), Some(button_entity));
    check(&game, false);
    game.ticks(16);
    check(&game, false);
    game.key(KeyCode::KeyE, Released);
    game.ticks(1);
    game.tap(KeyCode::KeyE);
    check(&game, true);
}

#[test]
#[ignore = "requires the compiled 1.04 room and inventory"]
fn swim_to_cabinet_open_and_collect_its_falling_item_exactly_once() {
    let mut game = Session::new();
    let (cabinet, entity) = game.prop("wallcab");
    let target = Vec2::from(game.room().objects[cabinet].center);
    assert_eq!(game.quantity("col1"), 0);
    assert!(game.drops().is_empty());
    game.drop_from_spawn();
    let floor = game.player().feet.y;
    let row = floor.floor() as i32;
    let lip = (1..game.player().feet.x.floor() as i32)
        .rev()
        .find(|&x| game.room().tile(x, row - 1).solid && !game.room().tile(x - 1, row - 1).solid)
        .unwrap();
    let ladder = (0..lip)
        .rev()
        .find(|&x| game.room().tile(x, row).ladder < 0)
        .unwrap();
    game.key(KeyCode::ShiftLeft, Pressed);
    game.key(KeyCode::KeyA, Pressed);
    game.until("pit edge", |p| p.feet.x <= lip as f32);
    game.key(KeyCode::Space, Pressed);
    game.until("far ledge", |p| {
        p.support == Some(Support::Ground) && p.feet.x < lip as f32
    });
    assert_eq!(game.player().feet.y, floor);
    game.key(KeyCode::Space, Released);
    game.key(KeyCode::ShiftLeft, Released);
    game.until("left ladder", |p| p.feet.x.floor() as i32 == ladder);
    game.key(KeyCode::KeyW, Pressed);
    game.ticks(1);
    assert_eq!((game.player().ladder, game.player().facing), (-1, -1));
    game.until("ladder top", |p| p.support == Some(Support::Shelf));
    game.key(KeyCode::KeyW, Released);
    let board = game.float_box_to_west_bank();
    game.key(KeyCode::KeyA, Pressed);
    game.until("pool", |p| p.swimming);
    game.key(KeyCode::Space, Pressed);
    let box_x = game.box_position(board).x;
    game.until("swim to crate", |p| p.riding.is_some() || p.feet.x <= box_x);
    game.key(KeyCode::KeyA, Released);
    if game.player().riding.is_none() {
        game.until("land on floating crate", |p| p.riding.is_some());
    }
    assert_eq!(game.player().riding.unwrap().0, board);
    assert_eq!(game.player().support, Some(Support::Shelf));
    game.key(KeyCode::Space, Released);
    game.ticks(1);
    game.key(KeyCode::KeyA, Pressed);
    game.key(KeyCode::Space, Pressed);
    game.until("western bank", |p| {
        p.feet.x < target.x + 1. && p.support == Some(Support::Ground)
    });
    game.key(KeyCode::Space, Released);
    game.key(KeyCode::KeyA, Released);
    game.until("stationary by cabinet", |p| {
        p.velocity.x == 0. && !p.swimming
    });
    game.point(target);
    game.ticks(1);
    assert_eq!(game.selected(), Some(entity));
    game.tap(KeyCode::KeyE);
    assert!(game.room().objects[cabinet].opened);
    assert!(game.room().objects[cabinet].contents.is_empty());
    let drops = game.drops();
    assert!(!drops.is_empty());
    let mut money = 0;
    for &item in &drops {
        let drop = game.app.world().get::<Drop>(item).unwrap();
        assert!(drop.feet.y > target.y);
        if drop.id == "money" {
            money += drop.count;
        }
    }
    assert!(money > 0);
    game.ticks(SIMULATION_HZ * 9 / 10);
    // A direct pickup can precede the one-second passive pickup delay.
    for _ in 0..drops.len() {
        let Some(item) = game.drops().first().copied() else {
            break;
        };
        let drop = game.app.world().get::<Drop>(item).unwrap();
        game.point(drop.feet + Vec2::Y * drop.radius());
        game.ticks(1);
        assert!(game.selected().is_some());
        game.tap(KeyCode::KeyE);
        game.ticks(SIMULATION_HZ / 3);
    }
    game.point(target);
    game.tap(KeyCode::KeyE);
    game.ticks(SIMULATION_HZ);
    assert!(game.drops().is_empty());
    assert_eq!(game.quantity("col1"), 1);
    assert_eq!(game.quantity("money"), money);
}

#[test]
#[ignore = "requires the compiled 1.04 region"]
fn opening_jump_ladders_and_crawl_connect_the_two_rooms() {
    use KeyCode::*;
    use rust_remains::play::vision::Vision;
    let mut game = Session::start([0, 0], Loadout::Begin);
    game.key(KeyD, Pressed);
    game.until("walk up to the jump", |p| p.feet.x >= 22.);
    game.key(Space, Pressed);
    game.until("landing", |p| p.feet.y >= 12. && p.support.is_some());
    game.key(Space, Released);
    game.until("first ladder", |p| p.feet.x >= 37.);
    game.key(KeyD, Released);
    game.key(KeyW, Pressed);
    game.until("ladder top", |p| p.feet.y >= 21. && p.support.is_some());
    game.key(KeyW, Released);
    game.key(KeyD, Pressed);
    game.until("second ladder", |p| p.feet.x >= 39.);
    game.key(KeyD, Released);
    game.key(KeyS, Pressed);
    game.until("landing below", |p| p.feet.y <= 17. && p.support.is_some());
    game.key(KeyS, Released);
    game.key(KeyD, Pressed);
    game.until("crossing", |p| p.feet.x < 2.);
    assert_eq!(game.room().name, "room_1_0");
    game.until("low ceiling", |p| p.feet.x >= 8.);
    game.key(KeyS, Pressed);
    game.until("crawl through", |p| p.feet.x > 14.);
    game.key(KeyS, Released);
    game.until("upper shelf", |p| p.feet.x >= 17.);
    game.key(KeyD, Released);
    game.key(KeyS, Pressed);
    game.tap(Space);
    game.key(KeyS, Released);
    game.until("upper cabinet", |p| p.feet.y <= 9. && p.support.is_some());
    let (case, entity) = game.prop("case");
    // The upper box stays on its one-way shelf until lifted with telekinesis.
    assert!(
        (game.box_position(entity).y - game.room().objects[case].size[1] * 0.5 - 22.).abs() < 0.01
    );
    let (cabinet, _) = game.prop("wallcab");
    assert!(game.room().objects[cabinet].sign);
    game.key(KeyD, Pressed);
    game.until("wooden door", |p| p.feet.x >= 36.);
    game.key(KeyD, Released);
    let (door, _) = game.prop("door1");
    // A closed wooden door transmits some light, but not enough for a
    // ranged target. Opening it reveals the corridor without another step.
    let corridor = Vec2::from(game.room().objects[door].center) + Vec2::X * 3.;
    let vision = game.get::<Vision>();
    assert!(vision.can_point(corridor));
    assert!(!vision.sees_unit(corridor));
    game.point(game.room().objects[door].center.into());
    game.key(KeyE, Pressed);
    game.ticks(16);
    assert!(game.room().objects[door].opened);
    assert!(game.get::<Vision>().sees_unit(corridor));
    game.key(KeyE, Released);
    game.key(KeyD, Pressed);
    game.until("checkpoint room", |p| p.feet.x < 2.);
    assert_eq!(game.room().name, "room_2_0");
    game.key(KeyD, Released);
    game.key(KeyA, Pressed);
    game.until("return", |p| p.feet.x > 45.);
    assert_eq!(game.room().name, "room_1_0");
    assert!(game.room().objects[door].opened);
    // The cabinet at the other end is beyond sight from the return entrance.
    let seen = Vec2::from(game.room().objects[cabinet].center);
    assert!(game.get::<Vision>().sees_unit(seen));
}

#[test]
#[ignore = "requires the compiled 1.04 region"]
fn back_kicks_break_the_two_lower_cells_without_opening_the_chest() {
    use KeyCode::*;
    let mut game = Session::start([3, 0], Loadout::Begin);
    game.key(KeyD, Pressed);
    game.until("wall", |p| p.feet.x >= 17.3);
    game.key(KeyD, Released);
    game.tap(KeyA);
    game.ticks(10);
    game.key(ShiftLeft, Pressed);
    for _ in 0..10 {
        game.tap(KeyF);
        game.ticks(64);
    }
    game.key(ShiftLeft, Released);
    assert!(game.room().tile(18, 9).broken);
    assert!(game.room().tile(18, 10).broken);
    assert!(!game.room().tile(18, 11).broken);
    game.key(KeyD, Pressed);
    game.until("past the opening", |p| p.feet.x > 20.);
    let (chest, _) = game.prop("chest");
    assert!(!game.room().objects[chest].opened);
}

#[test]
#[ignore = "requires the compiled 1.04 region"]
fn descent_keeps_the_ladder_across_rooms_and_catches_the_next_lip() {
    use KeyCode::*;
    let mut game = Session::start([3, 1], Loadout::Begin);
    game.key(KeyA, Pressed);
    game.until("shaft", |p| p.feet.x <= 8.65);
    game.key(KeyA, Released);
    game.key(KeyS, Pressed);
    game.until("lower room", |p| p.feet.y > 20.);
    assert_eq!(game.room().name, "room_3_2");
    assert_eq!(game.player().ladder, 1);
    game.key(KeyS, Released);
    game.ticks(12);
    let held = game.player().feet;
    game.ticks(12);
    let player = game.player();
    assert_eq!(player.feet, held);
    assert_eq!(player.pose.frame(player.velocity, player.facing, 13), 0);
    game.key(KeyS, Pressed);
    game.ticks(1);
    let player = game.player();
    assert_eq!(player.pose.frame(player.velocity, player.facing, 13), 12);
    game.until("shaft floor", |p| p.support == Some(Support::Ground));
    game.key(KeyD, Pressed);
    game.until("next ladder", |p| p.ladder != 0 && p.feet.y < 17.);
    assert!(!game.player().crouched);
}
