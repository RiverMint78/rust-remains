//! Hostile gunfire. A volley samples aim once, then each pellet follows
//! its own path and resolves against the current world at contact.
use super::*;
use crate::{
    creature::ballistics::{self, Contact, Obstacles, Shot, Travel},
    play::ranged::{Trajectory, fan},
    room::RoomKey,
};

pub(super) struct Volley {
    pub mount: WeaponMount,
    pub gunner: crate::pulse::Gunner,
    pub rival: Option<Offender>,
    pub id: String,
    pub variant: u8,
    pub aim: Vec2,
    pub spread: f32,
    pub skill: f32,
    pub precision: f32,
    pub faction: i32,
}

#[derive(Component)]
#[cfg_attr(feature = "client", require(crate::play::Transient))]
pub(crate) struct Projectile {
    pub(in crate::creature) room: RoomKey,
    evacuated: bool,
    path: Trajectory,
    // Unspent time of the already integrated segment in shot.
    tail: Option<f32>,
    shot: Shot,
    travel: Travel,
    destroy: f32,
}

impl WeaponMount {
    fn muzzle(self, origin: Vec2, aim: Vec2, marker: Vec2) -> Vec2 {
        match self {
            Self::Integrated => origin,
            Self::Separate => {
                origin + Vec2::from_angle(aim.to_angle()).rotate(marker * vec2(1., aim.x.signum()))
            }
        }
    }
}

impl Volley {
    pub(super) fn launch(
        &self,
        attack: &Attack,
        catalog: &Catalog,
        data: &PipData,
        (room, at, scene): (&Room, RoomKey, ShotScene),
        art: Option<&PulseData>,
        commands: &mut Commands,
    ) {
        // A projectile keeps its allegiance even if a script changes or
        // removes the shooter before impact. Fixed traps have no resident.
        let (group, source) = match self.gunner {
            crate::pulse::Gunner::Resident(i) => room
                .objects
                .get(i)
                .map_or((None, None), |obj| (Group::of(obj), Some(obj.offender(i)))),
            crate::pulse::Gunner::Player(_) => (Some(Group::Player), None),
            crate::pulse::Gunner::Companion(_) => (Some(Group::Companions), None),
            crate::pulse::Gunner::Fixed => (None, None),
        };
        let variant = usize::from(self.variant);
        let Some(spec) = data
            .ranged
            .get(&self.id)
            .and_then(|rows| rows.get(variant).or_else(|| rows.first()))
        else {
            return;
        };
        let symbol = catalog
            .find(Good::Weapon, &self.id, self.variant)
            .or_else(|| catalog.find(Good::Weapon, &self.id, 0))
            .and_then(|id| match &catalog.get(id).detail {
                Detail::Image { symbol, .. } => Some(symbol.as_ref()),
                _ => None,
            })
            .unwrap_or_default();
        let symbol = art.map_or(symbol, |art| art.variant(symbol, self.variant));
        let marker = art.and_then(|art| art.emit(symbol));
        let symbol = if marker.is_some() { symbol } else { "" };
        let aim = self.aim - attack.origin;
        let angle = aim.to_angle();
        let muzzle = self
            .mount
            .muzzle(attack.origin, aim, marker.unwrap_or_default());
        // Weapon.shoot ejects one case per shot, not per pellet.
        // Integrated arms animate their own muzzle flash. The weapon profile still
        // supplies the projectile and impact visuals.
        if scene == ShotScene::Visible
            && let Some(visual) = art.and_then(|art| art.visuals.get(symbol))
        {
            if visual.shell {
                commands.write_message(PulseFx::shell(attack.origin, aim.x));
            }
            if self.mount == WeaponMount::Separate && visual.flash.is_some() {
                commands.write_message(PulseFx::Cast {
                    gunner: self.gunner,
                    symbol: symbol.into(),
                    at: attack.origin,
                    angle,
                });
            }
        }
        let anti_precision = spec.anti_precision;
        let precision = spec.precision * (1. + (self.skill - 1.) * 0.5) * self.precision;
        let damage = attack.damage * self.skill * if anti_precision > 0. { 0.8 } else { 1. };
        let mut effects = crate::play::HitEffects::projectile(
            spec.decal,
            attack.penetration,
            attack.critical,
            (spec.status, spec.chance, spec.power),
        );
        effects.resident_attacker = source;
        let drift = (fastrand::f32() - 0.5) * self.spread;
        for index in 0..spec.count {
            let offset = drift + fan(index, spec.count) * spec.deviation;
            let dir = Vec2::from_angle(angle + offset.to_radians());
            let path = Trajectory::launch(self.gunner, symbol, spec, muzzle, dir, 1., index);
            commands.spawn(Projectile {
                room: at,
                evacuated: scene == ShotScene::Evacuated,
                path,
                tail: None,
                shot: Shot {
                    from: muzzle,
                    to: muzzle,
                    distance: 0.,
                    faction: self.faction,
                    group,
                    kind: attack.kind,
                    damage,
                    pierce: spec.pierce,
                    knock: spec.knock,
                    precision,
                    anti_precision,
                    effects,
                },
                travel: Travel::launched(false, self.rival),
                destroy: spec.destroy,
            });
        }
    }
}

#[derive(bevy::ecs::system::SystemParam)]
pub(in crate::creature) struct WorldContacts<'w, 's> {
    obstacles: Obstacles<'w, 's>,
    out: Output<'w, 's>,
    catalog: Res<'w, Catalog>,
    data: Res<'w, PipData>,
    story: Res<'w, crate::story::StoryState>,
    fx: MessageWriter<'w, PulseFx>,
}

pub(in crate::creature) fn advance_projectiles(
    mut rounds: Query<(Entity, &mut Projectile)>,
    (room, mut journey, time): (Res<Room>, ResMut<Journey>, Res<Time<Fixed>>),
    mut players: ballistics::Victims,
    mut world: WorldContacts,
) {
    if rounds.is_empty() {
        return;
    }
    let dt = time.delta_secs() * REFERENCE_HZ;
    for (entity, mut round) in &mut rounds {
        let alive = round.travel(
            dt,
            &room,
            &mut journey,
            &mut players,
            time.elapsed_secs_f64(),
            &mut world,
        );
        if !alive {
            world.out.commands.entity(entity).despawn();
        } else if round.tail.is_some() {
            CrossingProjectile::send(&mut world.out.commands, entity, round.room);
        }
    }
}

impl Projectile {
    #[cfg(feature = "coop")]
    pub(in crate::creature) fn retire(&mut self, world: &World) {
        self.path.gunner = crate::pulse::Gunner::Fixed;
        self.travel.retire(world);
    }

    #[cfg(feature = "client")]
    pub(crate) fn visible_path(&self, room: RoomKey) -> Option<&Trajectory> {
        (!self.evacuated && self.room == room).then_some(&self.path)
    }

    fn travel(
        &mut self,
        dt: f32,
        room: &Room,
        journey: &mut Journey,
        players: &mut ballistics::Victims,
        now: f64,
        world: &mut WorldContacts,
    ) -> bool {
        let (journey, active) = if self.evacuated {
            #[cfg(feature = "client")]
            {
                let Some(old) = journey.evacuated_room(self.room) else {
                    return false;
                };
                (old, None)
            }
            #[cfg(not(feature = "client"))]
            return false;
        } else if journey.simulating(self.room) {
            (journey, Some(room))
        } else {
            return false;
        };
        // An arrival first finishes the segment integrated on the other side.
        // Its velocity, stream and acceleration have already advanced.
        'segments: for pending in ballistics::segments(self.tail.take()) {
            let mut dt = if let Some(left) = pending {
                left
            } else {
                self.shot.from = self.path.pos;
                self.shot.to = self.path.destination(dt);
                self.shot.distance = self.path.distance_at(0.);
                dt
            };
            let stopped = loop {
                if self.room != journey.scene.at || active.is_none() {
                    let approach = self.shot.approach(
                        &mut self.room,
                        journey,
                        active,
                        &mut self.travel,
                        self.destroy,
                        (&world.obstacles, players.campaign()),
                    );
                    match approach {
                        ballistics::Approach::Stopped => return false,
                        ballistics::Approach::Flying => {
                            if !self.path.advance_hidden(self.shot.to, dt) {
                                return false;
                            }
                            continue 'segments;
                        }
                        ballistics::Approach::Entered(t) => {
                            if !self.path.advance_hidden(self.shot.from, dt * t) {
                                return false;
                            }
                            dt *= 1. - t;
                            if self.room != journey.scene.at {
                                self.tail = Some(dt);
                                return true;
                            }
                        }
                    }
                }
                let hit = world.obstacles.trace(
                    room,
                    &mut self.shot,
                    &mut self.travel,
                    players,
                    &mut world.out.commands,
                );
                self.path.pos = hit.at;
                match hit.contact {
                    Contact::Clear => break false,
                    Contact::Wall(mat) | Contact::Surface(mat) => {
                        let force = matches!(hit.contact, Contact::Wall(_)).then_some(self.destroy);
                        self.shot
                            .contact(&mut world.out.commands, hit.at, mat, force);
                        self.contact_fx(mat, self.shot.damage, world);
                    }
                    Contact::Player(id) => {
                        let distance = self.path.distance_at(dt * hit.fraction);
                        if !room.protects_player() {
                            self.strike(players.get(id), world, distance, now, room);
                        }
                        if self.shot.damage > 0. {
                            // Bullet.udar tests each unit once, including a dodge.
                            // A surviving shot can still reach a shield or wall
                            // in the unused part of this same fixed step.
                            self.travel.passed.push(ballistics::Passed::Player(id));
                            continue;
                        }
                    }
                    // The trace already delivered the damage or switch activation.
                    // Only the terminal projectile visual belongs here.
                    Contact::Body(_, mat) => self.contact_fx(mat, self.shot.damage, world),
                    Contact::Switch(index) => {
                        self.contact_fx(room.objects[index].mat, self.shot.damage, world)
                    }
                    Contact::Outside
                        if self.shot.cross(
                            &mut self.room,
                            journey,
                            active,
                            &mut self.travel,
                            hit,
                        ) =>
                    {
                        // Finish the visible trail even when an obstacle in the
                        // next room absorbs the rest of this very same sweep.
                        let elapsed = dt * hit.fraction;
                        self.path
                            .cross(hit.at, self.shot.from, elapsed, &mut world.fx);
                        dt -= elapsed;
                        continue;
                    }
                    Contact::Outside | Contact::Steam => {}
                }
                break true;
            };
            if !self.path.finish(self.shot.from, dt, stopped, &mut world.fx) {
                return false;
            }
        }
        true
    }

    fn contact_fx(&self, material: u8, power: f32, world: &mut WorldContacts) {
        world.fx.write(PulseFx::Impact {
            art: crate::pulse::ImpactArt::Projectile(self.path.symbol.clone()),
            decal: self.shot.effects.decal,
            at: self.path.pos,
            direction: self.path.dir,
            material,
            power,
        });
    }

    fn strike(
        &mut self,
        (&id, player, vitals, bag, focus): ballistics::VictimBody,
        world: &mut WorldContacts,
        distance: f32,
        now: f64,
        room: &Room,
    ) {
        let gear = Protection::equipped(bag, &world.catalog, &world.data).during(&world.story, id);
        let out = &mut world.out;
        if !crate::play::ranged::bullet_hits(
            self.shot.precision,
            self.shot.anti_precision,
            distance,
            ballistics::projectile_dexterity(player, vitals, &gear),
        ) {
            if !self.path.streaming() {
                out.numbers.write(CombatNumber {
                    center: player.center(room),
                    kind: NumberKind::Miss(id),
                    amount: 0.,
                    time: now,
                });
            }
            return;
        }
        let hit = DirectHit {
            penetration: self.shot.effects.penetration,
            critical: self.shot.effects.critical.roll(),
            ..DirectHit::new(ballistics::damage_roll(self.shot.damage), self.shot.kind)
        };
        let at = self.path.pos;
        let (result, number) = ballistics::hit_player(
            (&id, player, vitals, bag, focus),
            &gear,
            hit,
            (at, self.path.dir, self.shot.knock),
            (now, room, &mut out.commands),
        );
        out.numbers.write(number);
        let mat = result.projectile_material();
        self.shot.contact(&mut out.commands, at, mat, None);
        if result.wound.allows_effects(vitals)
            && let Some(effect) = self.shot.effects.affliction
            && effect.triggered()
            && let Some(message) =
                vitals.ranged_effect(&world.data, &gear.after_hit(bag), effect.kind, effect.power)
        {
            focus.notify(message);
        }
        self.shot.damage = result.remaining_power(self.shot.damage, self.shot.pierce, vitals);
        if self.shot.damage <= 0. {
            self.contact_fx(mat, hit.raw, world);
        }
    }
}

#[test]
fn occupied_room_receives_the_unspent_sweep_and_can_hit_a_guest() {
    use bevy::ecs::system::RunSystemOnce;
    let east = [1, 0, 0];
    let mut room = crate::creature::tests::arena();
    room.player.height = 1.;
    let scene = |id: PlayerId, x| {
        let (mut world, _) = ballistics::empty_range();
        let mut time = Time::<Fixed>::default();
        time.advance_by(std::time::Duration::from_secs_f32(
            1. / crate::SIMULATION_HZ as f32,
        ));
        world.insert_resource(time);
        world.insert_resource(room.clone());
        world.init_resource::<crate::story::StoryState>();
        world.init_resource::<Messages<SpatialCue>>();
        world.init_resource::<Messages<CombatNumber>>();
        world.init_resource::<Messages<PulseFx>>();
        #[cfg(feature = "client")]
        world.init_resource::<Messages<HitFx>>();
        let actor = world
            .spawn((
                id,
                Player::new(vec2(x, 1.5)),
                Vitals::new(default()),
                Inventory::default(),
            ))
            .id();
        (world, actor)
    };
    let (mut from, _) = scene(PlayerId::HOST, 4.);
    let (mut to, guest) = scene(PlayerId(1), 1.);
    let mut journey = Journey::default();
    journey.land.region.rooms.insert(east, room);
    journey.set_occupied(east, true);
    from.insert_resource(journey);
    // Two tiles per step. Only the lower pellet hits during the remaining
    // 1.75 tiles. The other must travel exactly four tiles in two steps.
    for y in [2., 3.] {
        let muzzle = vec2(7.75, y);
        let mut path = Trajectory::launch(
            crate::pulse::Gunner::Fixed,
            "",
            &default(),
            muzzle,
            Vec2::X,
            1.,
            0,
        );
        path.span = 2. * crate::SIMULATION_HZ as f32 / REFERENCE_HZ;
        from.spawn(Projectile {
            room: [0; 3],
            evacuated: false,
            path,
            tail: None,
            shot: ballistics::test_shot(muzzle, muzzle, 2, Some(Group::Raiders), 0),
            travel: default(),
            destroy: 0.,
        });
    }
    from.run_system_once(advance_projectiles).unwrap();
    assert_eq!(from.query::<&Projectile>().iter(&from).count(), 0);
    let mut journey = from.remove_resource::<Journey>().unwrap();
    journey.scene.at = east;
    let mut active = journey.land.region.rooms.remove(&east).unwrap();
    journey.deliver(Some(&mut active), &mut to.commands());
    to.flush();
    to.insert_resource(journey);
    to.resource_mut::<crate::story::StoryState>().defeat = 1.;
    to.run_system_once(advance_projectiles).unwrap();
    assert!(to.get::<Vitals>(guest).unwrap().health < 100.);
    let survivor = to.query::<&Projectile>().single(&to).unwrap();
    assert!((survivor.path.distance_at(0.) - 4.).abs() < 1e-5);
}

#[test]
#[ignore = "requires the compiled weapon definitions"]
fn shots_follow_the_segment_and_only_a_nearer_shield_intercepts() {
    use crate::play::summon::Shield;
    use bevy::ecs::system::SystemState;
    let game = crate::content::test_game();
    let (catalog, data) = game.test_inventory();
    let mut world = World::new();
    world.insert_resource(data);
    world.insert_resource(catalog);
    world.init_resource::<CreatureData>();
    world.init_resource::<crate::story::StoryState>();
    world.init_resource::<Messages<SpatialCue>>();
    world.init_resource::<Messages<CombatNumber>>();
    world.init_resource::<Messages<PulseFx>>();
    let mut room = crate::creature::tests::arena();
    room.player.width = 1.;
    room.player.height = 1.;
    let mut journey = Journey::default();
    let mut contacts = SystemState::<(WorldContacts, ballistics::Victims)>::new(&mut world);
    let shoot = |world: &World| {
        let spec = &world.resource::<PipData>().ranged["rail"][0];
        let muzzle = vec2(1., 2.);
        Projectile {
            room: [0; 3],
            evacuated: false,
            tail: None,
            path: Trajectory::launch(
                crate::pulse::Gunner::Fixed,
                "",
                spec,
                muzzle,
                Vec2::X,
                1.,
                0,
            ),
            shot: Shot {
                damage: spec.damage,
                pierce: spec.pierce,
                knock: spec.knock,
                effects: crate::play::HitEffects::projectile(
                    0,
                    spec.penetration,
                    Critical::weapon(spec.crit, spec.crit_damage, 5.),
                    (None, 0., 0.),
                ),
                ..ballistics::test_shot(muzzle, muzzle, 2, Some(Group::Raiders), spec.kind)
            },
            travel: default(),
            destroy: spec.destroy,
        }
    };
    let victim = world
        .spawn((
            Player::new(vec2(3., 1.5)),
            Inventory::default(),
            Vitals::new(default()),
        ))
        .id();
    let mut advance = |round: &mut Projectile, world: &mut World, length: f32| {
        let (mut contacts, mut players) = contacts.get_mut(world).unwrap();
        round.travel(
            length / round.path.span,
            &room,
            &mut journey,
            &mut players,
            0.,
            &mut contacts,
        )
    };
    let mut round = shoot(&world);
    assert!(advance(&mut round, &mut world, 1.));
    assert!(world.resource::<Messages<CombatNumber>>().is_empty());
    world.get_mut::<Player>(victim).unwrap().feet.y = 2.5;
    assert!(advance(&mut round, &mut world, 2.));
    assert!(world.resource::<Messages<CombatNumber>>().is_empty());
    world.get_mut::<Player>(victim).unwrap().feet.y = 1.5;
    world.spawn(Shield::wall(PlayerId::HOST, vec2(4.5, 2.), 100.));
    let mut round = shoot(&world);
    round.shot.effects.critical.chance = 0.;
    // The rail round crosses the player before the rear shield. Trace
    // part of the way to make sure staying inside is not a second hit.
    assert!(advance(&mut round, &mut world, 2.));
    assert!(world.get::<Vitals>(victim).unwrap().health < 100.);
    assert!((round.shot.damage - 66. * 0.4).abs() < 1e-4);
    assert!(!advance(&mut round, &mut world, 3.));
    assert_eq!(
        world
            .resource_mut::<Messages<CombatNumber>>()
            .drain()
            .count(),
        1
    );
    assert_eq!(round.path.pos, vec2(4., 2.));
    let mut round = shoot(&world);
    round.shot.pierce = 0.;
    assert!(!advance(&mut round, &mut world, 5.));
    assert_eq!(round.path.pos, vec2(2.5, 2.));
    assert_eq!(
        world
            .resource_mut::<Messages<CombatNumber>>()
            .drain()
            .count(),
        1
    );
    // The continuation of a piercing shot may hit a different player on
    // the same segment, but neither crossing can register twice.
    world.entity_mut(victim).insert(Vitals::new(default()));
    let guest = world
        .spawn((
            PlayerId(1),
            Player::new(vec2(2., 1.5)),
            Inventory::default(),
            Vitals::new(default()),
        ))
        .id();
    let mut round = shoot(&world);
    round.shot.effects.critical.chance = 0.;
    advance(&mut round, &mut world, 5.);
    for target in [guest, victim] {
        assert!(world.get::<Vitals>(target).unwrap().health < 100.);
    }
    assert_eq!(
        world
            .resource_mut::<Messages<CombatNumber>>()
            .drain()
            .count(),
        2
    );
    world.despawn(guest);
    world.spawn(Shield::wall(PlayerId::HOST, vec2(2., 2.), 100.));
    let mut round = shoot(&world);
    assert!(!advance(&mut round, &mut world, 5.));
    assert!(world.resource::<Messages<CombatNumber>>().is_empty());
    assert_eq!(round.path.pos, vec2(1.5, 2.));
}

#[test]
#[ignore = "requires compiled creature mounts"]
fn firearm_mount_applies_the_barrel_once() {
    let data = &crate::content::CREATURES;
    let marker = vec2(28., 2.) / TILE;
    for (id, integrated) in [
        ("encl1", false),
        ("encl2", true),
        ("encl3", true),
        ("encl4", true),
        ("merc3", false),
        ("raider1", false),
    ] {
        let species = &data.entries[id];
        let mount = species.stats.weapon_mount();
        assert_eq!(mount == WeaponMount::Integrated, integrated, "{id}");
        for facing in [-1., 1.] {
            let brain = Brain {
                clip: Clip::Stay,
                facing,
                target: vec2(facing * 10., 4.),
                tracking: true,
                ..default()
            };
            let origin = brain.mount_pose(species, Vec2::ZERO).grip;
            let aim = vec2(facing, 0.);
            let shot = mount.muzzle(origin, aim, marker);
            let offset = if integrated {
                Vec2::ZERO
            } else {
                vec2(marker.x * facing, marker.y)
            };
            assert!(shot.distance(origin + offset) < 1e-5, "{id}");
            if integrated {
                assert_eq!(mount.muzzle(origin, brain.target - origin, marker), origin);
            }
        }
    }
}
