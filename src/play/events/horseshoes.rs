//! Bonus.take with an independent full-set stealth reward.
use super::*;

pub(super) struct Reward {
    pub xp: u32,
    pub center: Vec2,
    pub last: bool,
    pub stealth: u32,
}

pub(super) fn take(room: &mut Room, index: usize, journey: &Journey) -> Option<Reward> {
    let token = &mut room.objects[index];
    if !token.enabled || token.opened {
        return None;
    }
    token.opened = true;
    let center = token.center.into();
    let xp = token.xp;
    let mut count = 0;
    let mut total = 0_u32;
    let mut complete = true;
    for other in room
        .objects
        .iter()
        .filter(|o| o.kind == Kind::Bonus && o.enabled)
    {
        count += 1;
        total = total.saturating_add(other.xp);
        complete &= other.opened;
    }
    let last = complete && count > 1;
    // The last pickup replaces its ordinary value with count × value.
    // Double the complete set by paying the same total once more, here only.
    let stealth = if last && !journey.discovered(&room.region) {
        total.saturating_add(xp.saturating_mul(count - 1))
    } else {
        0
    };
    Some(Reward {
        stealth,
        xp: if last { xp.saturating_mul(count) } else { xp },
        center,
        last,
    })
}

#[test]
#[ignore = "requires compiled expedition libraries"]
fn horseshoe_set_doubles_once_and_remembers_detection() {
    let book = &crate::content::LIBRARIES["random_plant"];
    let mut run = book.start(1, 0);
    run.seed = 17;
    let plan = [([1, 0], String::from("labirint"))].into_iter().collect();
    let (mut journey, original) =
        Journey::enter(book.build_with_trials(&run, &plan).unwrap(), None).unwrap();
    let slots: Vec<_> = original
        .objects
        .iter()
        .enumerate()
        .filter_map(|(i, o)| (o.kind == Kind::Bonus).then_some(i))
        .collect();
    assert_eq!(slots.len(), 5);
    let roach = &journey.land.region.encounters["tarakan"];
    assert_eq!(roach.defeat_xp(), 20);
    let mut second = roach.clone();
    second.summoned = true;
    assert_eq!(second.defeat_xp(), roach.defeat_xp());
    // An alarm and an ongoing pursuit can both block travel while the
    // player still qualifies for the full unseen set in this room.
    let mut world = World::new();
    world.init_resource::<Messages<WallHit>>();
    let mut walls = bevy::ecs::system::SystemState::<MessageWriter<WallHit>>::new(&mut world);
    journey.signal(&original, &mut walls.get_mut(&mut world).unwrap());
    journey.scene.engage(crate::play::PlayerId::HOST, None);
    assert!(journey.scene.alert.active() && journey.in_battle());
    assert!(!journey.discovered(&original.region));
    for seen in [false, true] {
        let mut room = original.clone();
        let mut total = 0;
        for (n, &slot) in slots.iter().rev().enumerate() {
            if n == 2 && seen {
                journey.spotted(crate::play::PlayerId::HOST, None);
                journey.enemy_died(crate::play::PlayerId::HOST);
            }
            let reward = take(&mut room, slot, &journey).unwrap();
            assert_eq!(reward.last, n == 4);
            assert_eq!(reward.xp, if n == 4 { 500 } else { 100 });
            total += reward.xp + reward.stealth;
            assert!(take(&mut room, slot, &journey).is_none());
        }
        assert_eq!(total, if seen { 900 } else { 1800 });
    }

    // Detection in the maze and outside its door must be independent.
    let entrance = [1, 0, 0];
    let interior = journey
        .land
        .region
        .trial_destination(entrance, "labirint")
        .unwrap();
    let mut maze = journey.land.region.rooms[&interior].clone();
    journey.scene.at = interior;
    assert!(!journey.discovered(&maze.region));
    journey.spotted(crate::play::PlayerId::HOST, None);
    journey.scene.at = entrance;
    assert!(!journey.discovered(&maze.region));
    journey.scene.at = interior;
    let tokens: Vec<_> = maze
        .objects
        .iter()
        .enumerate()
        .filter_map(|(i, o)| (o.kind == Kind::Bonus).then_some(i))
        .collect();
    assert_eq!(tokens.len(), 7);
    let mut total = 0;
    for i in tokens {
        let reward = take(&mut maze, i, &journey).unwrap();
        assert_eq!(reward.stealth, 0);
        total += reward.xp;
    }
    assert_eq!(total, 1300);
}
