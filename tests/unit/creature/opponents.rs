use super::*;
use crate::creature::tests::arena;

#[test]
fn a_second_players_attack_breaks_only_their_own_truce() {
    use bevy::ecs::system::RunSystemOnce;

    let mut world = World::new();
    for (id, x) in [(PlayerId::HOST, 2.25), (PlayerId(1), 3.5)] {
        world.spawn((
            id,
            Player::new(vec2(x, 1.)),
            Vitals::new(default()),
            Inventory::default(),
        ));
    }
    world
        .run_system_once(|mut query: Query<Avatar>| {
            let mut players = query.iter_mut().collect::<Vec<_>>();
            players.sort_unstable_by_key(|p| *p.id);
            let mut brain = Brain::default();
            let mut population = Population::default();
            let room = arena();
            let observer = Observer::test_at(vec2(2.5, 1.5), Some(-1.));
            let source = (Entity::PLACEHOLDER, Group::Rodents);
            let scan = Some((&room, observer));
            let choose =
                |brain: &mut Brain, population: &mut Population, players: &mut [AvatarItem]| {
                    population
                        .choose(brain, source, players, false, scan, |_| None)
                        .0
                };
            players[0].senses.signature.field = 0.2;
            assert_eq!(choose(&mut brain, &mut population, &mut players), 1);
            brain.aimed_at_pet = true;
            players[0].senses.signature.field = 1.;
            assert_eq!(choose(&mut brain, &mut population, &mut players), 0);
            assert!(!brain.aimed_at_pet);
            // A visible attacker can displace the closer lock. Ranking
            // candidates alone grants neither a sighting nor suspicion.
            brain.tracking = true;
            brain.provoke_player(PlayerId(1));
            assert_eq!(choose(&mut brain, &mut population, &mut players), 1);
            assert!(!brain.tracks_player());
            assert!(players.iter().all(|p| p.senses.suspicion.is_empty()));
            for player in &mut players {
                *player.senses = Senses::with_socks();
            }
            players[0].senses.suspicion.insert(
                Some(source.0),
                Suspicion {
                    amount: SPOTTED,
                    hold: 1,
                },
            );
            assert_eq!(choose(&mut brain, &mut population, &mut players), 1);
            let mut journey = crate::play::Journey::default();
            let sight = players[1]
                .perception(&mut journey, &mut population)
                .acquire(&mut brain, &room, observer, Group::Rodents, None);
            assert_eq!(sight.contact, Detection::Seen);
            assert_eq!(players[1].senses.observed(), SPOTTED);
            assert_eq!(brain.tracked_player(), Some(PlayerId(1)));
            assert!(journey.in_combat(PlayerId(1)));
            assert!(!journey.in_combat(PlayerId::HOST));
            assert!(!brain.hostility.player(PlayerId::HOST));
            assert!(players[0].senses.suspicion.is_empty());
            players[1].vitals.health = 0.;
            let (held, _) =
                population.choose(&mut brain, source, &mut players, false, None, |_| None);
            assert_eq!(held, 1);
            assert_eq!(choose(&mut brain, &mut population, &mut players), 0);
            assert!(!brain.tracks_player());
        })
        .unwrap();
}

fn test_mark(index: usize, group: Group, center: Vec2) -> ResidentMark {
    ResidentMark {
        generation: 0,
        index,
        group,
        center,
        half: Vec2::splat(0.5),
        vx: 0.,
    }
}

#[test]
fn target_priority_then_distance_then_room_slot_is_stable() {
    let room = arena();
    let eye = vec2(4., 1.5);
    let observer = Observer {
        hearing: 0.,
        ..Observer::test_at(eye, Some(1.))
    };
    let candidate = |index, x| (index, test_mark(index, Group::Roaches, vec2(x, eye.y)));
    let pair = [candidate(2, 6.), candidate(1, 6.)];
    let select = |pair| {
        observer
            .select(&room, None, None, None, |_| None, pair)
            .map(|(id, _)| id)
    };
    assert_eq!(select(pair), Some(1));
    assert_eq!(select([pair[1], pair[0]]), Some(1));
    assert_eq!(select([pair[1], candidate(3, 5.)]), Some(3));
    let attacker = candidate(3, 1.);
    let scan = |observer: Observer, who| {
        observer.select(
            &room,
            who,
            Some(Offender::Player(PlayerId::HOST)),
            Some(1.),
            |_| Some(attacker),
            pair,
        )
    };
    assert!(scan(observer, None).is_none());
    let hit = Some(attacker.1.resident());
    assert_eq!(scan(observer, hit).unwrap().0, 3);
    assert!(
        scan(
            Observer {
                delay: 1,
                ..observer
            },
            hit
        )
        .is_none()
    );
}

#[test]
fn crossfire_prefers_a_visible_attacker_then_keeps_the_confirmed_target() {
    let mut room = arena();
    let mut senses = Senses::default();
    let mut brain = Brain::default();
    let mut world = World::new();
    let me = world.spawn_empty().id();
    let rival = world.spawn_empty().id();
    let point = vec2(6., 1.5);
    let player = Player::new(vec2(2., 1.));
    let eye = vec2(3., 1.5);
    let observer = Observer {
        hearing: 0.,
        ..Observer::test_at(eye, None)
    };
    let mut population = Population::default();
    population.add_resident(rival, test_mark(1, Group::Roaches, point));
    let player_center = player.center(&room);
    let mut view = Perception {
        player: &player,
        bonuses: &default(),
        senses: &mut senses,
        population: &mut population,
        journey: &mut default(),
    };
    let mut scan = |room: &Room, brain: &mut Brain| {
        view.population.observe(me, Group::Rodents, brain);
        view.acquire(brain, room, observer, Group::Rodents, None)
            .center
    };
    assert_eq!(scan(&room, &mut brain), Some(player_center));
    brain.register_hit(Some(Offender::Resident(1, 0)), eye, Vec2::NEG_X);
    assert!(brain.tracks_player());
    assert_eq!(scan(&room, &mut brain), Some(point));
    brain.register_hit(Some(Offender::Player(PlayerId::HOST)), eye, Vec2::X);
    assert_eq!(scan(&room, &mut brain), Some(point));
    for _ in 0..MEMORY {
        assert_eq!(scan(&room, &mut brain), Some(point));
    }
    brain.register_hit(Some(Offender::Player(PlayerId::HOST)), eye, Vec2::X);
    assert_eq!(scan(&room, &mut brain), Some(player_center));
    for row in room.tiles.chunks_exact_mut(room.columns as usize) {
        row[4].solid = true;
        row[4].opacity = 1.;
    }
    for _ in 0..MEMORY {
        scan(&room, &mut brain);
    }
    brain.register_hit(Some(Offender::Resident(1, 0)), eye, Vec2::NEG_X);
    assert_eq!(scan(&room, &mut brain), Some(player_center));
}

#[test]
fn neutral_retaliation_survives_entity_recreation_but_not_a_different_room() {
    let mut world = World::new();
    let old = world.spawn_empty().id();
    let mut brain = Brain::default();
    let mut population = Population::default();
    let mark = test_mark(3, Group::Slimes, Vec2::X);
    let who = mark.resident();
    brain.register_hit(Some(who), Vec2::ZERO, Vec2::X);
    brain.rival = Some(old);
    brain.forget_lift();
    world.despawn(old);
    let new = world.spawn_empty().id();
    population.add_resident(new, mark);
    brain.inactive.local_target = Some(who);
    population.observe(Entity::PLACEHOLDER, Group::Rodents, &mut brain);
    assert_eq!(brain.rival, Some(new));
    assert_eq!(population.preferred, Some(who));
    assert!(brain.hostility.hostile_to(who));
    // A concealed attacker keeps its live slot, but offers no aim point.
    population.members.swap_remove(&new);
    population.observe(Entity::PLACEHOLDER, Group::Rodents, &mut brain);
    assert!(brain.rival.is_none() && brain.hostility.hostile_to(who));
    assert_eq!(population.preferred, Some(who));
    let mut staying = brain.clone();
    let next = world.spawn_empty().id();
    population.add_resident(
        next,
        ResidentMark {
            generation: 1,
            ..mark
        },
    );
    staying.inactive.local_target = Some(who);
    population.observe(Entity::PLACEHOLDER, Group::Rodents, &mut staying);
    assert!(staying.rival.is_none() && staying.hostility.actors.is_empty());
    brain
        .hostility
        .remember(Offender::Player(PlayerId::HOST), true);
    brain.displaced([0; 3], [1, 0, 0]);
    assert!(!brain.hostility.hostile_to(who));
    assert!(brain.hostility.player(PlayerId::HOST));
    assert!(brain.retaliation.is_none() && brain.hostility.reports.is_empty());
}

#[test]
fn companion_only_draws_return_fire_after_an_attack() {
    let room = arena();
    let mut population = Population::default();
    let mut world = World::new();
    let me = world.spawn_empty().id();
    let pet = world.spawn_empty().id();
    let eye = vec2(3., 1.5);
    let observer = Observer {
        hearing: 0.,
        ..Observer::test_at(eye, None)
    };
    population.add_companion((pet, vec2(4., 1.5), Vec2::splat(0.3)));
    let mut brain = Brain::default();
    brain.tracking = true;
    population.observe(me, Group::Rodents, &mut brain);
    assert!(
        population
            .nearest(&room, Group::Rodents, observer, &brain, Some(4.))
            .is_none()
    );
    brain.register_hit(Some(Offender::Companion(pet)), eye, Vec2::NEG_X);
    population.observe(me, Group::Rodents, &mut brain);
    assert_eq!(
        population
            .nearest(&room, Group::Rodents, observer, &brain, Some(0.5))
            .unwrap()
            .0,
        pet
    );
    assert!(!brain.hostility.player(PlayerId::HOST));
}

#[test]
fn incoming_damage_redirects_an_investigation_without_granting_sight() {
    let mut brain = Brain {
        mode: Mode::Search,
        target: Vec2::X,
        ..default()
    };
    let center = vec2(4., 1.);
    brain.register_hit(None, center, Vec2::NEG_X);
    assert!(brain.target.x > center.x && !brain.tracking && brain.rival.is_none());
    assert!(!brain.hostility.player(PlayerId::HOST));
    let search = brain.target;
    brain.mode = Mode::Strike;
    brain.register_hit(Some(Offender::Player(PlayerId::HOST)), center, Vec2::X);
    assert_eq!(brain.target, search);
    assert!(brain.hostility.player(PlayerId::HOST));
}

#[test]
fn a_vanished_attacker_no_longer_blocks_a_counterattack() {
    let mut brain = Brain::default();
    let guest = PlayerId(1);
    let host = PlayerId::HOST;
    brain.register_hit(Some(Offender::Player(guest)), Vec2::ZERO, Vec2::NEG_X);
    brain.player_left(guest, None);
    brain.register_hit(Some(Offender::Player(host)), Vec2::ZERO, Vec2::X);
    assert!(brain.target.x < 0.);
    assert!(brain.hostility.player(guest));
}

#[test]
fn witnessing_a_duel_does_not_start_player_combat() {
    let mut journey = crate::play::Journey::default();
    let point = vec2(3., 2.);
    let track = CombatTrack {
        name: "combat".into(),
        priority: 1,
        boss: false,
    };
    let room = arena();
    let player = Player::new(vec2(3., 1.));
    let mut view = Perception {
        player: &player,
        bonuses: &default(),
        senses: &mut Senses::with_socks(),
        population: &mut default(),
        journey: &mut journey,
    };
    let mut brain = Brain::default();
    let mut world = World::new();
    let observer_id = world.spawn_empty().id();
    let rival = world.spawn_empty().id();
    view.population
        .add_resident(rival, test_mark(0, Group::Scorpions, point));
    let observer = Observer::test_at(point, None);
    view.population
        .observe(observer_id, Group::Rodents, &mut brain);
    let sighting = view.acquire(&mut brain, &room, observer, Group::Rodents, Some(&track));
    assert_eq!(sighting.center, Some(point));
    assert!(sighting.alert && sighting.contact == Detection::Seen);
    assert!(brain.tracking && brain.rival == Some(rival));
    assert!(!view.journey.in_battle());
    assert!(view.journey.scene.score.track(false).is_none());
    brain.provoke_player(PlayerId::HOST);
    view.population
        .observe(observer_id, Group::Rodents, &mut brain);
    view.acquire(&mut brain, &room, observer, Group::Rodents, Some(&track));
    assert!(brain.tracks_player());
    assert!(journey.in_battle());
    assert_eq!(journey.scene.score.track(false), Some("combat"));
}

#[test]
#[ignore = "requires the compiled creature definitions"]
fn slime_surface_reaches_neutral_animals_without_targeting_or_stacking_hits() {
    let data = &crate::content::CREATURES;
    let rat = &data.entries["rat"].stats;
    assert_eq!(rat.group().relation(Group::Slimes), Relation::Neutral);
    let mut brain = Brain::default();
    let half = Vec2::splat(0.5);
    for id in ["slime", "cryoslime", "pinkslime"] {
        let source = &data.entries[id].stats;
        let surfaces = [SlimeSurface {
            source: Offender::Resident(1, 0),
            center: Vec2::ZERO,
            half,
            damage: source.damage,
            kind: source.contact,
        }];
        let touch = |brain: &Brain, stats: &Stats, group, x: f32| {
            SlimeSurface::touch(&surfaces, brain, stats, group, Vec2::X * x, half)
        };
        assert!(touch(&brain, rat, rat.group(), 1.01).is_none());
        assert!(touch(&brain, rat, Group::Residents, 0.).is_none());
        assert!(touch(&brain, source, source.group(), 0.).is_none());
        if id == "slime" {
            let immune = &data.entries["bloat1"].stats;
            assert!(touch(&brain, immune, immune.group(), 0.).is_none());
        }
        let hit = touch(&brain, rat, rat.group(), 1.).unwrap();
        let proc = hit.effects().affliction;
        match id {
            "slime" => {
                let burn = proc.unwrap();
                assert!(matches!(burn.kind, Affliction::Chemburn));
                assert_eq!(burn.power, source.damage / 5.);
            }
            "cryoslime" => assert!(matches!(proc.unwrap().kind, Affliction::Freezing)),
            _ => assert!(proc.is_none()),
        }
        assert!(brain.try_ram());
        assert!(touch(&brain, rat, rat.group(), 1.).is_none());
        assert!(brain.rival.is_none() && !brain.tracking);
        brain.contact_immunity = 0;
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled creature definitions"]
fn rat_ignores_a_nearer_roach_and_targets_a_visible_scorpion() {
    let data = &crate::content::CREATURES;
    let rat = &data.entries["rat"].stats;
    let mut room = arena();
    let wall = |room: &mut Room, x: usize| {
        for row in room.tiles.chunks_mut(room.columns as usize) {
            row[x].solid = true;
        }
    };
    wall(&mut room, 2);
    let observer = Body::dry(&room, vec2(3.25, 1.), Vec2::ONE).observer(rat, 1., default(), 0);
    let mut world = World::new();
    let mut senses = Senses::default();
    let mut population = Population::default();
    let mut add = |slot, group, x| {
        let entity = world.spawn_empty().id();
        population.add_resident(entity, test_mark(slot, group, vec2(x, 1.5)));
        entity
    };
    add(0, data.entries["molerat"].stats.group(), 4.);
    add(1, Group::Residents, 4.5);
    add(2, data.entries["tarakan"].stats.group(), 4.25);
    let scorpion = add(5, data.entries["scorp1"].stats.group(), 6.);
    add(3, Group::Slimes, 3.5);
    let attacker = add(4, Group::Slimes, 4.);
    let mut rat_brain = Brain::default();
    assert!(population.has_rival(rat.group(), &Brain::default()));
    let mut scan = |senses: &mut Senses, room: &Room, brain: &mut Brain, x| {
        population.observe(Entity::PLACEHOLDER, rat.group(), brain);
        Perception {
            player: &Player::new(vec2(x, 1.)),
            bonuses: &default(),
            senses,
            population: &mut population,
            journey: &mut default(),
        }
        .acquire(brain, room, observer, rat.group(), None)
        .center
    };
    assert_eq!(
        scan(&mut senses, &room, &mut rat_brain, 1.),
        Some(vec2(6., 1.5))
    );
    assert_eq!(rat_brain.rival, Some(scorpion));
    // The player is in the open, closer than the scorpion and loud.
    // Wearing the garment must not create a lock or increment suspicion.
    senses.signature.socks = true;
    senses.noise = 1000.;
    assert_eq!(
        scan(&mut senses, &room, &mut Brain::default(), 3.75),
        Some(vec2(6., 1.5))
    );
    let mut brain = Brain::default();
    brain.register_hit(Some(Offender::Resident(4, 0)), vec2(3., 1.5), Vec2::NEG_X);
    assert!(!brain.tracking && brain.rival.is_none());
    assert_eq!(
        scan(&mut senses, &room, &mut brain, 3.75),
        Some(vec2(4., 1.5))
    );
    assert_eq!(brain.rival, Some(attacker));
    wall(&mut room, 5);
    assert_eq!(scan(&mut senses, &room, &mut rat_brain, 3.75), None);
    assert_eq!(rat_brain.rival, None);
    assert_eq!(senses.observed(), 0.);
}
