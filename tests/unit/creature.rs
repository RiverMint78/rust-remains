use super::*;
use crate::room::Tile;

impl<'a> Body<'a> {
    pub(super) fn dry(room: &'a Room, feet: Vec2, size: Vec2) -> Self {
        Self {
            room,
            feet,
            size,
            wet: false,
            lifted: false,
        }
    }
}

pub(crate) fn alerted_walker(stats: &Stats) -> (Brain, Resistance) {
    alerted_walker_for(stats, PlayerId::HOST)
}

pub(crate) fn alerted_walker_for(stats: &Stats, quarry: PlayerId) -> (Brain, Resistance) {
    let mut brain = Brain {
        quarry,
        walk: stats.walk,
        facing: 1.,
        tracking: true,
        memory: MEMORY,
        ..default()
    };
    brain.remember_player();
    brain.tracking = false;
    (brain, Resistance::new(stats))
}

pub(crate) fn arena() -> Room {
    let mut room = Room::test_grid(8, 5);
    for tile in &mut room.tiles[..8] {
        tile.solid = true;
    }
    room
}

#[test]
fn aiming_follows_player_stance_and_facing_unless_a_boss_targets_the_pet() {
    let room = arena();
    let mut player = Player::new(vec2(4., 1.));
    let offset = room.player.width * 0.25;
    player.facing = 1;
    let standing = player.feet + vec2(offset, room.player.height * 0.5);
    assert_eq!(player_target(&room, &player), standing);
    player.facing = -1;
    player.crouched = true;
    let crouching = player.feet + vec2(-offset, player.height(&room) * 0.5);
    assert!(crouching.y < standing.y);
    let pet = vec2(2., 2.);
    let mut journey = crate::play::Journey::default();
    assert_eq!(
        boss_target(
            &room,
            (PlayerId(2), &player),
            Some(pet),
            1.,
            &mut journey,
            None
        ),
        (pet, true)
    );
    assert!(!journey.in_battle());
    assert_eq!(
        boss_target(
            &room,
            (PlayerId(2), &player),
            Some(pet),
            0.,
            &mut journey,
            None
        ),
        (crouching, false)
    );
    assert!(journey.in_battle());
    assert!(journey.in_combat(PlayerId(2)));
    assert!(!journey.in_combat(PlayerId::HOST));
}

#[test]
fn buried_ghoul_waits_for_a_target_and_finishes_digging_unless_the_floor_breaks() {
    use veil::Veil;
    let mut room = arena();
    let feet = vec2(4., 1.025);
    let player = Player::new(vec2(3., 1.));
    let mut senses = Senses::default();
    let mut journey = crate::play::Journey::default();
    let mut advance = |brain: &mut Brain, room: &Room| {
        let body = Body::dry(room, feet, vec2(1., 2.));
        brain.ambush(
            &body,
            (0., None),
            &mut Perception {
                population: &mut default(),
                player: &player,
                bonuses: &Bonuses::default(),
                senses: &mut senses,
                journey: &mut journey,
            },
        );
    };
    let buried = Brain {
        veil: Veil::Buried,
        facing: 1.,
        decision: 2,
        ..default()
    };
    let mut sealed = Brain {
        veil: Veil::Sealed,
        ..buried.clone()
    };
    let mut listener = Brain {
        veil: Veil::Listening,
        ..buried.clone()
    };
    for brain in [&mut sealed, &mut listener] {
        for _ in 0..35 {
            advance(brain, &room);
        }
        assert!(!brain.tracking && !brain.can_point());
        brain.dig(player.feet);
    }
    assert!(matches!(listener.veil, Veil::Digging));
    assert!(matches!(sealed.veil, Veil::Sealed));
    sealed.raise(player.feet);
    assert!(matches!(sealed.veil, Veil::Digging));
    let mut brain = buried.clone();
    advance(&mut brain, &room);
    assert!(brain.tracking);
    advance(&mut brain, &room);
    assert_eq!(brain.veil.alpha(), 0.);
    for frame in 0..24 {
        advance(&mut brain, &room);
        assert_eq!((brain.clip, brain.frame), (Clip::Dig, frame));
        assert_eq!(brain.veil.alpha(), 1.);
        assert!(!brain.can_point());
        if frame == 5 {
            brain.dig(player.feet);
        }
    }
    advance(&mut brain, &room);
    assert!(brain.can_point() && brain.mode == Mode::Pursue);

    // The first check sees the player. A wall hides them before the
    // second check, ten frames before the next decision.
    let mut fleeting = Brain {
        decision: 12,
        ..buried.clone()
    };
    advance(&mut fleeting, &room);
    assert!(fleeting.tracking);
    let mut hidden = room.clone();
    hidden.tiles[3 + hidden.columns as usize].solid = true;
    for _ in 0..12 {
        advance(&mut fleeting, &hidden);
    }
    assert!(matches!(fleeting.veil, Veil::Digging));

    room.tiles[3].solid = false;
    let mut other = buried;
    advance(&mut other, &room);
    assert!(other.can_point() && other.mode == Mode::Pursue);
    assert_ne!(other.clip, Clip::Dig);
}

#[test]
fn sight_respects_walls_and_facing_even_when_already_alert() {
    let mut room = arena();
    let mut senses = Senses::default();
    let player = Player::new(vec2(6., 1.));
    let bonuses = Bonuses::default();
    let observer = Observer {
        center: vec2(1.25, 1.2),
        vision: 0.8,
        ..Observer::test_at(vec2(1.5, 1.3), None)
    };
    let mut detect = |room: &Room, facing, vision| {
        let look = Observer {
            facing,
            vision,
            ..observer
        };
        senses.detect(room, &player, &bonuses, look) == Detection::Seen
    };
    for _ in 0..4 {
        assert!(!detect(&room, Some(1.), 0.25));
    }
    assert!(detect(&room, Some(1.), 0.25));
    assert!(!detect(&room, Some(-1.), 0.5));
    assert!(detect(&room, None, 0.8));
    for row in 1..5 {
        room.tiles[row * 8 + 4].solid = true;
    }
    assert!(!detect(&room, Some(1.), 0.5));
    assert!(!detect(&room, None, 0.8));
    // Once alerted, a sound through the same wall can update a search
    // point, but only direct sight can track the actual player.
    senses.noise = 300.;
    let previous = senses.observed();
    let waiting = Observer {
        delay: 1,
        ..observer
    };
    assert_eq!(
        senses.find_target(&room, &player, &bonuses, waiting),
        (Detection::None, false)
    );
    assert_eq!(senses.observed(), previous);
    assert_eq!(
        senses.detect(&room, &player, &bonuses, observer),
        Detection::Heard
    );
    // A hound can smell a concealed player through the same wall, but
    // must still wait on arrival and build up observation normally.
    let mut scent = Senses::default();
    scent.signature.visibility = 0.5;
    let mut sniff = |eye| {
        let hound = Observer {
            scent_range: 400. / TILE,
            ..eye
        };
        scent.detect(&room, &player, &bonuses, hound)
    };
    assert_eq!(sniff(waiting), Detection::None);
    assert_eq!(sniff(observer), Detection::None);
    assert_eq!(sniff(observer), Detection::Seen);
}

#[test]
fn hearing_can_complete_a_sighting_on_the_same_scan() {
    let room = arena();
    let player = Player::new(vec2(6., 1.));
    let observer = Observer::test_at(vec2(1., 2.), None);
    let mut senses = Senses {
        noise: 500.,
        ..default()
    };
    let mut scan = || senses.find_target(&room, &player, &default(), observer);
    // On the third scan the visual check needs that scan's sound
    // to reach the threshold. Earlier scans grant no alert.
    for _ in 0..2 {
        assert_eq!(scan(), (Detection::None, false));
    }
    assert_eq!(scan(), (Detection::Seen, true));
}

#[test]
#[ignore = "requires the compiled 1.04 skill curves"]
fn sneak_compares_sight_only_and_crouching_reduces_both_channels() {
    let pip = &crate::content::PIP;
    let mut progress = crate::progression::Progress::default();
    progress.skills.insert("sneak".into(), 5);
    let bonuses = progress.bonuses(&pip.progression);
    let mut player = Player::new(vec2(6., 1.));
    player.crouched = true;
    let mut senses = Senses::default();
    // Five points reduce sight from 4 to 1.6. Tier two removes another
    // 0.7 while crouched. Neither sound nor fully exposed sight gets
    // that initial reduction.
    let gain = |senses: &Senses, perception| senses.gain(4., &player, &bonuses, perception);
    assert!((gain(&senses, Some(0.)) - 0.9).abs() < 0.001);
    assert!((gain(&senses, None) - 3.3).abs() < 0.001);
    senses.demask.expose(100.);
    assert!((gain(&senses, Some(0.)) - 3.3).abs() < 0.001);
}

#[test]
fn direct_wounds_temporarily_extend_sight_without_making_noise() {
    let mut room = arena();
    room.sight.range = 0.01;
    let mut player = Player::new(vec2(6., 1.));
    let mut stats = Vitals::new(default());
    let mut senses = Senses::default();
    let observer = Observer::test_at(vec2(1., 2.), Some(1.));
    let watch = |senses: &mut Senses, player: &Player, stats: &Vitals| {
        let before = senses.observed();
        senses.detect(&room, player, &stats.bonuses, observer);
        senses.observed() - before
    };
    assert_eq!(watch(&mut senses, &player, &stats), 0.);
    Protection::default().hit_with_impact(
        &mut player,
        &mut stats,
        2.,
        0,
        &mut Inventory::default(),
        &mut default(),
    );
    senses.notice_hit(&mut stats);
    assert_eq!(watch(&mut senses, &player, &stats), 4.);
    assert_eq!(senses.noise, 0.);
    for _ in 0..40 {
        senses.tick(&player);
        senses.notice_hit(&mut stats);
    }
    assert_eq!(watch(&mut senses, &player, &stats), 0.);
}

#[cfg(feature = "client")]
#[test]
fn detection_uses_peak_without_combining_observers() {
    let room = arena();
    let player = Player::new(vec2(6., 1.));
    let mut senses = Senses::default();
    senses.signature.indicator = true;
    let mut world = World::new();
    let a = world.spawn_empty().id();
    let b = world.spawn_empty().id();
    let observer = Observer::test_at(vec2(1., 2.), None);
    let scan = |senses: &mut Senses, entity| {
        senses.observer = Some(entity);
        senses.detect(&room, &player, &default(), observer)
    };
    for _ in 0..4 {
        assert_eq!(scan(&mut senses, a), Detection::None);
    }
    assert_eq!(scan(&mut senses, b), Detection::None);
    assert_eq!(senses.indicator(), Some(16. / SPOTTED));
    assert_eq!(scan(&mut senses, a), Detection::Seen);
    assert_eq!(scan(&mut senses, b), Detection::None);
    assert_eq!(senses.observed(), 8.);
}

#[test]
fn cloak_removes_instant_detection_and_multiplies_with_clothing() {
    let room = arena();
    let player = Player::new(vec2(6., 1.));
    let bonuses = Bonuses::default();
    let observer = Observer::test_at(vec2(5.5, 2.), Some(-1.));
    let mut senses = Senses::default();
    senses.signature.field = 0.2;
    assert_eq!(
        senses.detect(&room, &player, &bonuses, observer),
        Detection::None
    );
    assert!((senses.observed() - 0.8).abs() < 0.001);
    senses.signature.visibility = 0.8;
    senses.detect(&room, &player, &bonuses, observer);
    assert!((senses.observed() - 1.44).abs() < 0.001);
    assert!((senses.gain(4., &player, &bonuses, None) - 0.64).abs() < 0.001);
}

#[test]
fn cover_needs_both_probes_and_weakens_sight_and_sound_without_erasing_alerts() {
    let mut room = arena();
    let mut player = Player::new(vec2(6., 1.));
    player.support = Some(crate::terrain::Support::Ground);
    let mut observer = Observer {
        vision: 0.15,
        ..Observer::test_at(vec2(5.5, 2.), Some(-1.))
    };
    let bonuses = Bonuses::default();
    let mut senses = Senses::default();
    room.tiles[8 + 5].cover = true;
    player.try_cover(&room, &default());
    assert!(!player.in_cover());
    assert_eq!(
        senses.detect(&room, &player, &bonuses, observer),
        Detection::Seen
    );
    assert_eq!(senses.observed(), 20.);

    room.tiles[8 + 6].cover = true;
    player.try_cover(&room, &default());
    assert!(player.in_cover());
    // The observer can still look behind at close range. A hidden
    // target gives 4 - 2.5, not an instant 20 or a reset to zero.
    assert_eq!(
        senses.detect(&room, &player, &bonuses, observer),
        Detection::Seen
    );
    assert_eq!(senses.observed(), 21.5);
    assert_eq!(senses.gain(4., &player, &bonuses, None), 1.5);
    player.crouched = true;
    assert_eq!(senses.gain(4., &player, &bonuses, None), 1.);
    player.crouched = false;

    // At this distance, halving the base range brings the gain below
    // the concealment threshold. Exposure is added after the reduction.
    observer.eye.x = 1.5;
    observer.facing = Some(1.);
    // No new evidence. The previous sighting still counts until it fades.
    assert_eq!(
        senses.detect(&room, &player, &bonuses, observer),
        Detection::Seen
    );
    assert_eq!(senses.observed(), 21.5);
    senses = Senses::default();
    assert_eq!(
        senses.detect(&room, &player, &bonuses, observer),
        Detection::None
    );
    assert_eq!(senses.observed(), 0.);
    senses.demask.expose(500.);
    assert_eq!(
        senses.detect(&room, &player, &bonuses, observer),
        Detection::None
    );
    assert_eq!(senses.observed(), 1.5);
}

#[test]
fn lifting_a_resting_body_away_from_a_wall_keeps_it_above_the_floor() {
    let mut room = arena();
    room.tiles[8 + 4].solid = true;
    let size = vec2(38., 19.) / TILE;
    let center = vec2(4. - size.x * 0.5, 1. + size.y * 0.5);
    let body = Body {
        room: &room,
        feet: Brain::feet_at(center, size),
        size,
        wet: false,
        lifted: true,
    };
    let mut brain = Brain {
        velocity: vec2(-1., 1.),
        ..default()
    };
    let dt = 1. / crate::SIMULATION_HZ as f32;
    let (moved, _) = brain.travel(&body, dt, 0.);
    assert_eq!(moved, center + vec2(-dt, dt));
}

#[test]
fn fractional_body_height_keeps_contact_until_the_beam_breaks() {
    let mut room = arena();
    let beam = 3 * 8 + 3;
    let size = vec2(1., 16. / TILE);
    let dt = 1. / crate::SIMULATION_HZ as f32;
    let mut brain = Brain::default();
    let mut feet = vec2(3.5, 4.);
    for supported in [true, true, false] {
        room.tiles[beam].shelf = supported;
        brain.velocity.y = -GRAVITY * dt;
        let body = Body::dry(&room, feet, size);
        let (center, _) = brain.travel(&body, dt, 0.);
        feet = Brain::feet_at(center, size);
        assert_eq!(brain.ground.is_some(), supported);
        assert_eq!(feet.y == 4., supported);
    }
}

#[test]
fn edge_release_and_fast_knockback_stay_inside_the_room() {
    let room = arena();
    let size = vec2(1., 2.);
    let center = room.resident_center(vec2(0.25, 0.25), size);
    assert_eq!(center, size * 0.5);
    let body = Body::dry(&room, vec2(6.5, 1.5), size);
    let mut brain = Brain {
        velocity: vec2(4., 3.),
        ..default()
    };
    let (center, _) = brain.travel(&body, 1., 0.);
    assert_eq!(center, vec2(7.5, 4.));
    assert_eq!(brain.velocity, Vec2::ZERO);
}

#[test]
fn thrown_corner_retains_the_wall_hit_on_a_soft_landing() {
    let mut room = arena();
    room.tiles[8 + 4].solid = true;
    let body = Body::dry(&room, vec2(3.65, 1.001), Vec2::splat(0.625));
    let mut brain = Brain {
        thrown: 45,
        player_throw: Some(crate::play::PlayerId::HOST),
        velocity: vec2(25., -1.) * SPEED,
        ..default()
    };
    let (_, hit) = brain.travel(&body, 1. / crate::SIMULATION_HZ as f32, 4.);
    let wall = hit.impact.unwrap();
    assert_eq!(wall.player_throw, Some(crate::play::PlayerId::HOST));
    assert_eq!(wall.face, Vec2::X);
    assert_eq!(brain.thrown, 0);
}

#[test]
fn thrown_creature_crosses_shelves_and_hits_a_solid_surface_only_once() {
    let mut room = arena();
    room.tiles[8 + 3].shelf = true;
    room.tiles[8 + 5].slope = 1;
    let mut body = Body::dry(&room, vec2(3.5, 2.03125), Vec2::splat(0.625));
    let mut brain = Brain {
        thrown: 45,
        player_throw: Some(crate::play::PlayerId::HOST),
        velocity: vec2(15., -20.) * SPEED,
        ..default()
    };
    let dt = 1. / crate::SIMULATION_HZ as f32;
    let (center, hit) = brain.travel(&body, dt, 4.);
    assert!(hit.impact.is_none() && brain.ground.is_none());
    assert!(center.y - body.size.y * 0.5 < 2.);
    body.feet.y = 1.03125;
    let (_, hit) = brain.travel(&body, dt, 4.);
    let wall = hit.impact.unwrap();
    assert!(wall.player_throw.is_some() && brain.player_throw.is_none());
    assert!((wall.amount - 25. / 12. * 2.).abs() < 0.001);
    assert_eq!(brain.thrown, 0);
    brain.velocity.y = -20. * SPEED;
    assert!(brain.travel(&body, dt, 4.).1.impact.is_none());

    // A ramp is a separate foot probe, not an impact or a flat shelf.
    body.feet = vec2(5.5, 1.53125);
    brain.thrown = 45;
    brain.velocity = -Vec2::Y * 20. * SPEED;
    let (center, hit) = brain.travel(&body, dt, 4.);
    assert!(hit.impact.is_none() && brain.ground.is_some());
    assert_eq!(center.y - body.size.y * 0.5, 1.5);
}

#[test]
fn a_patrol_steps_over_a_low_lip_but_cannot_squeeze_under_the_ceiling() {
    let mut room = arena();
    room.tiles[8 + 4] = Tile {
        solid: true,
        cut: 3,
        ..default()
    };
    let cross = |room: &Room, grounded: bool| {
        let body = Body::dry(room, vec2(3.75, 1.), vec2(0.5, 1.));
        let mut brain = Brain {
            velocity: Vec2::X,
            mode: Mode::Patrol,
            ground: grounded.then_some(vec2(3., 4.)),
            facing: 1.,
            ..default()
        };
        let (center, _) = brain.travel(&body, 0.125, 0.);
        (center, brain.wall_ahead())
    };
    assert_eq!(cross(&room, true), (vec2(3.875, 1.75), false));
    assert_eq!(cross(&room, false), (vec2(3.75, 1.5), true));
    room.tiles[16 + 4].solid = true;
    assert_eq!(cross(&room, true), (vec2(3.75, 1.5), true));
}

#[test]
fn free_flight_crosses_a_shelf_but_turns_at_a_solid_wall() {
    let mut room = arena();
    room.tiles[8 + 3].shelf = true;
    room.tiles[16 + 4].solid = true;
    let body = Body::dry(&room, vec2(3.6875, 2.03125), Vec2::splat(0.625));
    let mut brain = Brain {
        flight: Some(flight::Flight::new(1., false)),
        velocity: vec2(8., -8.),
        facing: 1.,
        ..default()
    };
    let dt = 1. / crate::SIMULATION_HZ as f32;
    let (at, contacts) = brain.travel(&body, dt, 0.);
    assert!(contacts.impact.is_none());
    assert_eq!(contacts.side, Some(ivec2(4, 2)));
    assert_eq!(brain.facing, 1.);
    // A course change intervenes between the impact and steering.
    let flight = brain.flight.as_mut().unwrap();
    flight.direction = vec2(0.6, 0.8);
    flight.deflect(
        &mut brain.facing,
        brain.wall.take(),
        Some(VerticalSide::Ceiling),
    );
    assert_eq!(flight.direction, vec2(-0.6, -0.8));
    assert_eq!(brain.facing, -1.);
    assert_eq!(brain.velocity, vec2(0., -8.));
    assert_eq!(at - Vec2::Y * body.size.y * 0.5, vec2(3.6875, 1.96875));

    // Bloodwings rebound, ordinary bloatflies turn without bouncing.
    brain.flight = Some(flight::Flight::new(1., true));
    brain.velocity = vec2(8., -8.);
    brain.travel(&body, dt, 0.);
    assert_eq!(brain.velocity, vec2(-4., -8.));
}

#[test]
#[ignore = "requires the compiled creatures and expedition libraries"]
fn patrol_alarm_and_environmental_exposure_follow_different_rules() {
    let data = &crate::content::CREATURES;
    let room = &crate::content::LIBRARIES["random_mane"]
        .templates
        .iter()
        .find(|room| room.name == "slavers")
        .unwrap()
        .room;
    let slaver = room
        .objects
        .iter()
        .find(|obj| obj.uid == "slaversF1")
        .unwrap();
    let stats = &data.entries[&slaver.id].stats;
    let mut guard = Brain::default();
    assert!(!guard.trips_alarm(stats));
    guard.memory = MEMORY - 1;
    assert!(!guard.trips_alarm(stats));
    guard.alert(Vec2::ZERO);
    assert!(guard.trips_alarm(stats));
    guard.memory = 0;
    assert!(guard.trips_alarm(stats));
    assert!(!guard.trips_alarm(&data.entries["rat"].stats));
    assert!(!guard.trips_alarm(&data.entries["alicorn1"].stats));
    // The named target is marked unresponsive, but ordinary flesh
    // under the ranger's power armor remains vulnerable to exposure.
    assert!(!stats.susceptible(slaver));
    let resident = room
        .objects
        .iter()
        .find(|obj| {
            obj.kind == Kind::Creature
                && data.entries[&obj.id].stats.pony
                && obj.actor.as_ref().is_some_and(|a| !a.unres)
        })
        .unwrap();
    assert!(data.entries["ranger1"].stats.susceptible(resident));
    assert!(!data.entries["roller"].stats.susceptible(resident));
    assert!(!data.entries["molerat"].stats.susceptible(resident));
}

#[test]
#[ignore = "requires the compiled slime definition"]
fn slime_contact_between_ai_pulses_burns_or_deals_direct_pink_damage() {
    use crate::progression::{Contribution, Operation, Step};

    let (catalog, pip) = crate::content::inventory_tables();
    let data = &crate::content::CREATURES;
    let room = arena();
    for (id, skin) in [
        ("slime", 0.),
        ("cryoslime", 0.),
        ("slime", 100.),
        ("pinkslime", 100.),
    ] {
        let species = &data.entries[id];
        let mut player = Player::new(vec2(1., 1.));
        let mut vitals = Vitals::new(pip.physiology);
        for (target, value) in [("dodgePlus", 0.), ("skin", skin)] {
            vitals.bonuses.add_effect(Contribution {
                #[cfg(feature = "client")]
                source: "armor",
                target,
                step: Step(Operation::Set, value),
            });
        }
        let body = Body::dry(&room, vec2(3., 1.), vec2(1., 0.75));
        let mut brain = Brain {
            decision: 5,
            facing: 1.,
            shock: 10,
            stun: 10,
            ..default()
        };
        let mut senses = Senses::default();
        let mut world = World::new();
        world.init_resource::<Messages<CombatNumber>>();
        world.init_resource::<Messages<SpatialCue>>();
        #[cfg(feature = "client")]
        world.init_resource::<Messages<HitFx>>();
        let mut focus = crate::play::Focus::default();
        let mut bag = Inventory::default();
        brain.notice_delay = 1;
        assert!(!brain.can_make_contact(&species.stats));
        brain.notice_delay = 0;
        // Walk in and leave within one decision interval, without a new AI order.
        let mut hits = 0;
        for _ in 0..16 {
            player.feet.x += 0.25;
            if brain.can_make_contact(&species.stats) && senses.touch(&body, &player) {
                hits += 1;
                Victim {
                    id: PlayerId::HOST,
                    player: &mut player,
                    vitals: &mut vitals,
                    bag: &mut bag,
                    focus: &mut focus,
                    senses: &mut senses,
                }
                .contact(
                    (&mut world.commands(), catalog, pip, 0.),
                    Contact::Body,
                    (&mut brain, species, None, body.center()),
                    &room,
                );
            }
        }
        assert_eq!(hits, 1);
        world.flush();
        let sounds = world.resource::<Messages<SpatialCue>>();
        assert_eq!(sounds.len(), 1);
        let SpatialCue(Cue(sample, _), _) = sounds.iter_current_update_messages().next().unwrap();
        assert_eq!(sample, "acid");
        assert_eq!(
            vitals.health < vitals.max_health,
            skin == 0. || id == "pinkslime"
        );
        if id == "pinkslime" {
            assert!(vitals.effects.is_empty());
        } else {
            assert_eq!(vitals.effects.len(), 1);
            let status = if id == "slime" {
                "chemburn"
            } else {
                "freezing"
            };
            assert_eq!(vitals.effects[0].id, status);
        }
    }
}

#[test]
fn approach_is_not_contact_and_bites_share_the_players_cooldown() {
    let room = arena();
    let player = Player::new(vec2(3., 1.));
    let mut senses = Senses::default();
    let mut body = Body::dry(&room, vec2(1., 1.), vec2(1., 0.375));
    assert!(!senses.touch(&body, &player));
    body.feet.x = 2.;
    assert!(senses.touch(&body, &player));
    // No damage call here. Dodging still consumes the shared window.
    for _ in 1..REFERENCE_HZ as u32 {
        senses.tick(&player);
    }
    assert!(!senses.touch(&body, &player));
    senses.tick(&player);
    assert!(senses.touch(&body, &player));
}
