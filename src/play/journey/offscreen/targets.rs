//! Sound can bring a listener to the entrance without granting a player lock.
use super::*;
use crate::creature::{FatalHit, Offender};

impl Contact<'_> {
    fn pierce(&mut self, obj: &Object, wound: Option<strike::Wound>) -> bool {
        let Self::Shot(shot) = self else {
            return false;
        };
        let (armor, amount) = strike::Wound::penetration(wound);
        shot.pierce(armor, amount, obj.full_health())
    }

    // box_contact has already applied both masses and restitution.
    // Living creatures and remains receive this velocity change exactly once.
    fn transfer_momentum(&self, brain: &mut Brain) -> bool {
        if let Self::Box { velocity, .. } = self {
            if !brain.try_ram() {
                return false;
            }
            brain.take_box_velocity(*velocity);
        }
        true
    }

    fn entrance(&self) -> Option<Pursuit> {
        match self {
            Self::Burst { entrance, .. } => *entrance,
            Self::Shot(shot) => shot.entrance(),
            _ => None,
        }
    }

    fn sample(&self, at: Vec2, postmortem: bool) -> (f32, u8, HitEffects, Vec2, Vec2) {
        let environmental =
            |raw, kind, origin: Periodic| (raw, kind, origin.effects(), Vec2::ZERO, Vec2::ZERO);
        // A thrown box and a body thrown into a wall share the same source.
        // Further damage to remains is always unowned.
        let thrown = |raw, player: Option<PlayerId>| {
            let effects = HitEffects::thrown_by(player.filter(|_| !postmortem));
            (raw, 2, effects, Vec2::ZERO, Vec2::ZERO)
        };
        match self {
            Self::Resident(r) => (
                r.damage,
                r.kind,
                r.effects,
                r.direction,
                r.direction * r.knock * SPEED_UNIT,
            ),
            Self::Shot(shot) => (
                shot.damage,
                shot.kind,
                shot.effects,
                shot.direction(),
                shot.impulse(),
            ),
            Self::Burst { hit, exposure, .. } => {
                let effects = hit.hit_effects();
                let dir = (at - hit.center).normalize_or_zero();
                (
                    hit.damage * exposure.scale,
                    hit.kind,
                    effects,
                    dir,
                    exposure.impulse,
                )
            }
            Self::Hazard { raw, kind } => environmental(*raw, *kind, Periodic::Discharge),
            Self::Status { raw, kind, origin } => environmental(*raw, *kind, *origin),
            Self::Wall(wall) => thrown(wall.amount, wall.player_throw),
            Self::Box { raw, player, .. } => thrown(*raw, *player),
        }
    }
}

#[test]
fn a_thrown_box_transfers_momentum_once_even_when_hitting_remains() {
    let velocity = vec2(3., -1.);
    let impact = Contact::Box {
        raw: 9.,
        velocity,
        player: Some(PlayerId(1)),
    };
    for remains in [false, true] {
        let mut brain = Brain::default();
        brain.direct_hit(0., Vec2::Y);
        assert!(impact.transfer_momentum(&mut brain));
        let (damage, _, effects, _, extra) = impact.sample(Vec2::ZERO, remains);
        assert_eq!(damage, 9.);
        assert_eq!(effects.credits_player(), !remains);
        if !remains {
            assert_eq!(effects.owner, PlayerId(1));
        }
        assert_eq!(extra, Vec2::ZERO);
        assert!(!impact.transfer_momentum(&mut brain));
        assert_eq!(brain.velocity(), velocity);
    }
}

#[cfg(test)]
fn test_hits(mut world: World, mut room: Room, run: impl FnOnce(Targets, Outcome)) {
    world.init_resource::<Messages<CameraImpulse>>();
    let mut state = bevy::ecs::system::SystemState::<Effects>::new(&mut world);
    let mut effects = state.get_mut(&mut world).unwrap();
    let stats = effects.players.participants().next().unwrap().1.stats;
    let out = Outcome {
        triggers: &mut default(),
        material_sounds: &mut default(),
        sounds: &mut Vec::new(),
        ear_mult: stats.ear_mult(),
        hardcore: stats.difficulty == 4,
        effects: &mut effects,
        after: &mut default(),
        defeated: Vec::new(),
        floor: Vec::new(),
    };
    let targets = Targets {
        drops: &mut [],
        protected: false,
        earshot: Some(&Earshot {
            routes: smallvec::smallvec![Neighbour {
                key: [0; 3],
                offset: Vec2::X * 8.,
                main: true
            }],
            audio: None,
        }),
        room: &mut room,
        motion: &mut default(),
        units: &mut default(),
        guns: &mut default(),
        bosses: None,
    };
    run(targets, out);
}

#[test]
#[ignore = "requires the compiled turret profiles"]
fn offscreen_shots_stop_at_the_barrel_or_pierce_through_to_the_sample() {
    let (world, ..) = strike::mortal_target();
    let mut room = crate::creature::tests::arena();
    let mut gun = crate::content::LIBRARIES["random_plant"].encounters["turret0"].clone();
    gun.enabled = true;
    gun.center = [4., 3.];
    gun.angle = 0.;
    gun.detach_turret();
    gun.set_barrel_angle(0.);
    gun.actor.as_mut().unwrap().mount.as_mut().unwrap().variant = Some(1);
    let center = Vec2::from(gun.center);
    let pivot = center + gun.barrel_pivot();
    // Both samples miss the narrow muzzle. The swept line strikes its top.
    let from = pivot + vec2(42., 4.) / TILE;
    let to = from - Vec2::Y * (8. / TILE);
    let entry = gun
        .outline_entry(center, Rotation::IDENTITY, from, to)
        .unwrap();
    let mut switch = world.resource::<Room>().objects[0].clone();
    switch.kind = Kind::Button;
    switch.actor = None;
    switch.enabled = true;
    switch.center = to.into();
    switch.size = [2. / TILE; 2];
    switch.impact = Some(crate::room::ImpactSwitch { damage_type: None });
    room.objects = vec![gun, switch];
    let mut shots = Vec::new();
    for (splash, pierce, damage) in [(10., 0., 0.), (0., 1., 10000.)] {
        let spec = crate::pip_data::RangedSpec {
            speed: 8.,
            wave: true,
            count: 1,
            damage,
            kind: 1,
            pierce,
            splash,
            ..default()
        };
        let mut flights = ranged::Flights::default();
        flights.companion(
            (PlayerId::HOST, Entity::PLACEHOLDER),
            "",
            &spec,
            from,
            -std::f32::consts::FRAC_PI_2,
        );
        flights.park(&mut shots);
    }
    test_hits(world, room, |mut targets, mut out| {
        let mut blasts = Vec::new();
        assert!(!targets.step_shot(&mut shots[0], 1., &mut blasts, &mut out));
        assert_eq!(blasts.len(), 1);
        assert!(blasts[0].hit.center.distance(from.lerp(to, entry)) < 1e-5);
        assert!(targets.motion.pending.is_empty());
        assert!(!targets.step_shot(&mut shots[1], 1., &mut blasts, &mut out));
        assert!(matches!(
            targets.motion.pending.last(),
            Some(Trigger::Use(1, _))
        ));
    });
}

#[test]
#[ignore = "requires the compiled creature and affliction tables"]
fn direct_and_lingering_cloud_damage_use_the_victims_room_on_both_paths() {
    let owner = PlayerId(1);
    for (region, immune) in [("random_plant", false), ("random_canter", true)] {
        let (mut world, mut step, target, at) = strike::mortal_target();
        let mut room = world.resource_mut::<Room>();
        room.region = region.into();
        let obj = &mut room.objects[0];
        obj.enabled = true;
        obj.center = at.into();
        obj.hp = 100.;
        obj.actor.as_mut().unwrap().spawn_hp = Some(obj.hp);
        let parked = room.clone();
        world
            .resource_mut::<CreatureData>()
            .entries
            .get_mut(&parked.objects[0].id)
            .unwrap()
            .stats
            .pink = 1.;
        world.entity_mut(target).insert(Health(100.));

        // The initial wound still provokes the victim in an immune room.
        let mut effects = Periodic::PlayerCloud.effects();
        effects.owner = owner;
        effects.inflict(Some(crate::pip_data::Affliction::PinkCloud), 1., 5.);
        let round = crate::creature::ResidentRound {
            damage: 10.,
            kind: 100,
            effects,
            direction: Vec2::X,
            knock: 0.,
            wound: None,
        };
        let mut data = world.resource_mut::<PipData>();
        data.timed_effects.get_mut("pinkcloud").unwrap().seconds = 2.;
        let data = data.clone();
        let tick = |brain: &mut Brain| {
            let mut wound = None;
            brain
                .ailments
                .tick_damage(false, &data, |origin, raw, kind| {
                    assert!(origin == Periodic::Affliction(Some(owner)));
                    assert_eq!((raw, kind), (5., 19));
                    wound = Some((origin, raw, kind));
                });
            assert_eq!(wound.is_some(), !immune);
            // In a protected room, also check a pulse queued before entry.
            wound.unwrap_or((Periodic::Affliction(Some(owner)), 5., 19))
        };
        round.deliver(&mut world.commands(), target, at);
        world.flush();
        step.run(&mut world);
        let (origin, raw, kind) = tick(&mut world.get_mut::<Brain>(target).unwrap());
        origin.damage(&mut world.commands(), target, at, raw, kind);
        world.flush();
        step.run(&mut world);
        let state = |hp: Health, brain: &Brain| {
            (
                hp.0,
                brain.hostility.player(owner),
                brain.ailments.needs_tick(),
            )
        };
        let active = state(
            *world.get::<Health>(target).unwrap(),
            world.get::<Brain>(target).unwrap(),
        );
        assert_eq!(active, (if immune { 90. } else { 85. }, true, !immune));
        test_hits(world, parked, |mut targets, mut out| {
            targets.resolve_hit(0, Contact::Resident(round), &mut out);
            let (origin, raw, kind) = tick(&mut targets.units.get_mut(&0).unwrap().brain);
            targets.resolve_hit(0, Contact::Status { raw, kind, origin }, &mut out);
            let unit = &targets.units[&0];
            assert_eq!(state(unit.health, &unit.brain), active);
        });
    }
}

#[test]
#[ignore = "requires the compiled creature and affliction tables"]
fn offscreen_body_keeps_separate_sources_for_fatal_and_followup_wounds() {
    let (world, ..) = strike::mortal_target();
    let mut room = crate::creature::tests::arena();
    room.region = "random_canter".into();
    let mut enemy = world.resource::<Room>().objects[0].clone();
    enemy.enabled = true;
    enemy.center = [4.5, 1.5];
    enemy.hp = 10.;
    enemy.actor.as_mut().unwrap().spawn_hp = Some(100.);
    enemy.actor.as_mut().unwrap().alarm = "hit".into();
    room.objects.push(enemy);
    test_hits(world, room, |mut targets, mut out| {
        let round = |damage, effects| {
            Contact::Resident(crate::creature::ResidentRound {
                damage,
                effects,
                kind: 2,
                direction: Vec2::X,
                knock: 0.,
                wound: None,
            })
        };
        let mut fire = HitEffects::plain();
        fire.owner = PlayerId(1);
        fire.incendiary = Some(5.);
        targets.resolve_hit(0, round(30., fire), &mut out);
        assert!(out.triggers.remove("hit"));
        let mut cut = HitEffects::plain().rival();
        cut.bleed = 4.;
        cut.inflict(Some(crate::pip_data::Affliction::PinkCloud), 1., 10.);
        targets.resolve_hit(0, round(10., cut), &mut out);
        let mut ticks = Vec::new();
        let body = &mut targets.motion.corpses[0].1;
        body.brain
            .ailments
            .tick_damage(false, &out.effects.data, |source, _, kind| {
                let Periodic::Affliction(owner) = source else {
                    panic!("expected a lingering wound");
                };
                ticks.push((kind, owner));
            });
        assert_eq!(ticks, [(3, Some(PlayerId(1))), (13, None)]);
        assert!(!out.triggers.contains("hit"));
        assert_eq!(out.defeated.len(), 1);
        assert_eq!(out.defeated[0].2, PlayerId(1));
    });
}

#[test]
#[ignore = "requires the compiled creature tables"]
fn a_remote_kill_defers_the_alarm_and_loot_until_revival_is_impossible() {
    let (world, ..) = strike::mortal_target();
    let mut room = crate::creature::tests::arena();
    let mut ghoul = world.resource::<Room>().objects[0].clone();
    ghoul.id = "zombie9".into();
    ghoul.enabled = true;
    ghoul.hp = 1.;
    ghoul.actor.as_mut().unwrap().alarm = "hit".into();
    ghoul.actor.as_mut().unwrap().spawn_hp = Some(100.);
    room.objects.push(ghoul);
    test_hits(world, room, |mut targets, mut out| {
        let contact = |raw, origin| Contact::Status {
            raw,
            kind: 100,
            origin,
        };
        let owner = PlayerId(1);
        targets.resolve_hit(0, contact(2., Periodic::Affliction(Some(owner))), &mut out);
        assert!(targets.corpse(0).unwrap().1.reforming());
        assert!(!out.triggers.contains("hit") && out.defeated.is_empty());
        targets.resolve_hit(0, contact(1000., Periodic::Discharge), &mut out);
        assert!(out.triggers.remove("hit"));
        targets.resolve_hit(0, contact(1000., Periodic::Discharge), &mut out);
        assert!(!out.triggers.contains("hit"));
        assert_eq!(out.defeated.len(), 1);
        assert_eq!(out.defeated[0].2, owner);
        assert!(matches!(
            targets.motion.pending.as_slice(),
            [Trigger::Destroy(0, _)]
        ));
    });
}

#[test]
#[ignore = "requires the compiled creature tables"]
fn thrown_box_provokes_witnesses_on_a_kill_but_not_on_loss_rounded_to_zero() {
    use crate::creature::{BOX_DAMAGE_SPEED2, box_damage};

    let (mut world, ..) = strike::mortal_target();
    let mut room = crate::creature::tests::arena();
    let mut rat = world.resource::<Room>().objects[0].clone();
    rat.enabled = true;
    rat.hp = 100.;
    let mut data = world.resource_mut::<CreatureData>();
    let stats = &mut data.entries.get_mut(&rat.id).unwrap().stats;
    stats.skin = 0.;
    stats.armor = 0.;
    stats.phis = 1.;
    stats.overlook = true;
    stats.vision = 1.;
    for x in [3.5, 5.5] {
        rat.center = [x, 1.5];
        room.objects.push(rat.clone());
    }
    test_hits(world, room, |mut targets, mut out| {
        // The smallest speed sample above the threshold produces positive
        // damage that rounds away when subtracted from 100 HP.
        let graze = box_damage(1., BOX_DAMAGE_SPEED2.next_up());
        assert!(graze > 0.);
        for (raw, fatal) in [(graze, false), (200., true)] {
            targets.units.clear();
            targets.wake(1, &out);
            let thrown = Contact::Box {
                raw,
                velocity: Vec2::X,
                player: Some(PlayerId::HOST),
            };
            targets.resolve_hit(0, thrown, &mut out);
            assert_eq!(
                targets.units[&1].brain.hostility.player(PlayerId::HOST),
                fatal
            );
            if fatal {
                assert!(!targets.units.contains_key(&0));
            } else {
                let victim = &targets.units[&0];
                assert_eq!(victim.health.0, 100.);
                assert!(!victim.brain.hostility.player(PlayerId::HOST));
            }
        }
    });
}

#[test]
#[ignore = "requires the compiled creature tables"]
fn blocked_blast_remembers_the_player_without_searching_and_a_blocked_box_does_neither() {
    let (mut world, ..) = strike::mortal_target();
    let mut room = crate::creature::tests::arena();
    let mut enemy = world.resource::<Room>().objects[0].clone();
    enemy.enabled = true;
    enemy.center = [4.5, 1.5];
    enemy.hp = 100.;
    world
        .resource_mut::<CreatureData>()
        .entries
        .get_mut(&enemy.id)
        .unwrap()
        .stats
        .skin = 10.;
    room.objects.push(enemy);
    test_hits(world, room, |mut targets, mut out| {
        // Resolve just the hit. A loud explosion can independently attract listeners.
        for (raw, hurt) in [(1., false), (40., true)] {
            let mut hit = traps::explosion(vec2(3.5, 1.5), 2., raw, 0., Periodic::Discharge);
            hit.effects = HitEffects::plain();
            let blast = Contact::Burst {
                hit,
                exposure: burst::Exposure {
                    scale: 1.,
                    impulse: Vec2::ZERO,
                },
                entrance: Some(Pursuit::through([0; 3], vec2(0., 1.5))),
            };
            let thrown = Contact::Box {
                raw,
                velocity: Vec2::X,
                player: Some(PlayerId::HOST),
            };
            for (contact, hostile, search) in [(blast, true, hurt), (thrown, hurt, false)] {
                targets.units.clear();
                targets.resolve_hit(0, contact, &mut out);
                let unit = &targets.units[&0];
                assert_eq!(unit.health.0 < 100., hurt);
                assert_eq!(unit.brain.hostility.player(PlayerId::HOST), hostile);
                assert_eq!(unit.brain.investigating(), search);
                assert!(!unit.brain.tracks_player());
            }
        }
        let mut attacker = targets.room.objects[0].clone();
        attacker.id = "slime".into();
        attacker.actor.as_mut().unwrap().generation = 4;
        let source = attacker.offender(1);
        targets.room.objects.push(attacker);
        for (live, generation) in [(true, 4), (true, 5), (false, 4)] {
            targets.units.clear();
            let occupant = &mut targets.room.objects[1];
            occupant.hp = if live { 50. } else { 0. };
            occupant.actor.as_mut().unwrap().generation = generation;
            let mut hit = traps::explosion(vec2(3.5, 1.5), 2., 40., 0., Periodic::Rival);
            hit.effects.resident_attacker = Some(source);
            let splash = Contact::Burst {
                hit,
                exposure: burst::Exposure {
                    scale: 1.,
                    impulse: Vec2::ZERO,
                },
                entrance: None,
            };
            targets.resolve_hit(0, splash, &mut out);
            let victim = &targets.units[&0];
            assert!(victim.health.0 < 100.);
            let brain = &victim.brain;
            assert_eq!(brain.hostility.hostile_to(source), live && generation == 4);
            assert!(!brain.hostility.hostile_to(Offender::Resident(1, 5)));
            assert!(!brain.hostility.player(PlayerId::HOST) && !brain.tracks_player());
        }
    });
}

impl Targets<'_> {
    pub(super) fn apply(&mut self, Blast { hit, entrance }: Blast, out: &mut Outcome) {
        if let Some(listener) = self.earshot {
            let (effect, reach) = hit.feedback(self.room, &mut |sample, volume| {
                listener.play(out.sounds, hit.center, sample, volume)
            });
            if let Some(fx) = effect
                && fx.shake > 0.
            {
                let impulse = vec2(fastrand::f32() * 8. - 4., 0.8) * fx.shake;
                for route in &listener.routes {
                    route.send(out.effects, CameraImpulse(impulse));
                }
            }
            if !hit.repeat && hit.effects.credits_player() {
                self.investigate(hit.center, reach, entrance, out);
            }
        }
        let wave = burst::Wave::detonate(hit, self.room, |room, attack| {
            self.motion.hit_wall(room, &attack)
        });
        wave.push_cached(hit, self.room, self.motion, self.drops);
        let damage_units = !self.room.unit_immunity(&out.effects.data, hit.kind);
        if damage_units {
            for ParkedToss {
                item: charge, hp, ..
            } in &mut self.motion.projectiles
            {
                let Some(hp) = hp else { continue };
                charge.hit_charge(hp, hit.kind, || {
                    let rect = charge.bounds();
                    hit.damage
                        * wave
                            .contact(hit, self.room, rect.center(), rect.size(), true)
                            .scale
                });
            }
        }
        for index in 0..self.room.objects.len() {
            let obj = &self.room.objects[index];
            let switch =
                obj.impact.is_some_and(|s| s.accepts(obj, hit.kind)) && obj.spawns_entity();
            let vulnerable = match obj.kind {
                Kind::Container => obj.hp > 0.,
                _ => damage_units && !obj.shielded_offscreen(self.protected),
            };
            if !switch && !vulnerable {
                continue;
            }
            let Some((target, exposure)) = wave.strike(
                hit,
                self.room,
                index,
                switch,
                || self.bounds(index, &out.effects.species, strike::HitArea::Body),
                || self.brain(index).is_some_and(Brain::standing),
            ) else {
                continue;
            };
            match target {
                burst::Splash::Switch(_) => self
                    .motion
                    .pending
                    .push(Trigger::Use(index, hit.effects.owner)),
                burst::Splash::Container(_) => {
                    self.container(index, hit.force * exposure.scale, hit.effects.owner, out)
                }
                burst::Splash::Unit { .. } => {
                    self.resolve_hit(
                        index,
                        Contact::Burst {
                            hit,
                            exposure,
                            entrance,
                        },
                        out,
                    );
                }
            }
        }
    }

    pub(super) fn check_supports(&mut self, out: &mut Outcome) {
        for index in 0..self.room.objects.len() {
            let obj = &self.room.objects[index];
            if obj.kind == Kind::Spikes
                && obj.enabled
                && let Some(hazard) = &obj.hazard
                && hazards::spike_unsupported(self.room, obj.center.into(), hazard.side)
            {
                self.room.objects[index].enabled = false;
                continue;
            }
            if !obj.enabled || obj.broken || obj.hp <= 0. {
                continue;
            }
            let cans = obj
                .device
                .as_ref()
                .is_some_and(|d| d.kind == crate::room::DeviceKind::Noise);
            if !cans && !crate::creature::nest::is_nest(&obj.id) {
                continue;
            }
            let center = self.center(index);
            if obj.lost_base(self.room, center) {
                self.defeat(index, center, None, None, HitEffects::default(), out);
            }
        }
    }

    pub(super) fn investigate(
        &mut self,
        at: Vec2,
        pixels: f32,
        entrance: Option<Pursuit>,
        out: &Outcome,
    ) {
        let Some(route) = entrance else { return };
        let Some(neighbour) = self.earshot.and_then(|ear| ear.route(route.to)) else {
            return;
        };
        if pixels <= 0.
            || self.protected
            || self.room.player_only_exits()
            || self.room.trial.is_some()
        {
            return;
        }
        let sound = crate::creature::Alarm::at(at, pixels);
        for (&i, unit) in self.units.iter_mut() {
            let obj = &self.room.objects[i];
            if !obj.combat_target()
                || !unit.health.alive()
                || unit.brain.following().is_some()
                || !obj.is_boss() && out.effects.pacified(Some(neighbour), Some(&unit.brain))
            {
                continue;
            }
            let stats = &out.effects.species.entries[&obj.id].stats;
            let feet = unit.position.0 - Vec2::Y * obj.size[1] * 0.5;
            if !stats.fixed
                && let Some(heard) =
                    unit.brain
                        .hear((sound, None), (i, obj), stats, feet, out.ear_mult)
            {
                unit.brain.respond_to_siren(
                    obj,
                    route,
                    route.exit + neighbour.offset + (heard - at),
                );
            }
        }
    }

    fn wake(&mut self, index: usize, out: &Outcome) -> (&Object, Option<&mut Brain>) {
        let unit = wake_resident(
            self.room,
            index,
            &out.effects.species,
            out.hardcore,
            self.units,
            self.guns,
            self.bosses.as_deref_mut(),
        );
        (&self.room.objects[index], unit.map(|u| &mut u.brain))
    }

    fn unit(&self, index: usize) -> Option<&SleepingCreature> {
        self.units
            .get(&index)
            .or_else(|| self.bosses.as_ref()?.get(&index))
    }

    fn corpse(&self, index: usize) -> Option<(&SleepingCreature, &Remains)> {
        let (_, unit, body) = &self.motion.corpses[self.motion.corpse_slot(index)?];
        Some((unit, body))
    }

    pub(super) fn brain(&self, index: usize) -> Option<&Brain> {
        self.unit(index)
            .or_else(|| self.corpse(index).map(|(unit, _)| unit))
            .map(|unit| &unit.brain)
    }

    fn center(&self, index: usize) -> Vec2 {
        self.unit(index)
            .map(|u| u.position.0)
            .or_else(|| self.guns.get(&index).map(|u| u.position.0))
            .unwrap_or_else(|| self.room.objects[index].center.into())
    }

    pub(super) fn bounds(
        &self,
        index: usize,
        species: &CreatureData,
        area: strike::HitArea,
    ) -> Option<(Vec2, Vec2)> {
        let obj = &self.room.objects[index];
        if !obj.spawns_entity() {
            let (unit, remains) = self.corpse(index)?;
            return unit.bounds(obj, species, area, Some(remains));
        }
        match self.unit(index) {
            Some(unit) if unit.brain.intangible() => None,
            Some(unit) => unit.bounds(obj, species, area, None),
            None => Some((self.center(index), obj.size.into())),
        }
    }

    pub(super) fn step_shot(
        &mut self,
        shot: &mut ranged::IncomingShot,
        frames: f32,
        blasts: &mut Vec<Blast>,
        out: &mut Outcome,
    ) -> bool {
        use ranged::{ShotStep, ShotTarget};
        let mut arc = ranged::Segment::new(shot, frames);
        let entrance = shot.entrance();
        let blast_from_shot = |hit| Blast { hit, entrance };
        loop {
            let kind = shot.kind;
            let step = shot.step(self.room, &mut arc, |previous, point, passed| {
                if let Some((i, charge)) = self.motion.live_charges().find(|(_, item)| {
                    item.bounds().contains(point)
                        && !passed.contains(&Passed::Body(toss::Body::Charge(item.id)))
                }) {
                    return Some(ShotTarget::Charge(i, charge.id));
                }
                self.room.objects.iter().enumerate().find_map(|(i, obj)| {
                    let switch = obj.impact.is_some_and(|s| s.accepts(obj, kind));
                    if !obj.intercepts_round(i, passed, switch, Some(&Health(obj.hp)))
                        || !switch && obj.shielded_offscreen(self.protected)
                    {
                        return None;
                    }
                    let (center, size) =
                        self.bounds(i, &out.effects.species, strike::HitArea::Silhouette)?;
                    let at = obj.hit_shape(size).contact(
                        center,
                        Some(&Rotation::radians(obj.angle)),
                        previous,
                        point,
                    )?;
                    Some(if switch {
                        ShotTarget::Switch(i)
                    } else {
                        ShotTarget::Object(i, at)
                    })
                })
            });
            let (target, distance) = match step {
                ShotStep::Flying => return true,
                ShotStep::Wall(cell, at) => {
                    let blow = shot.blow(strike::Impact::Wall(cell, at));
                    let material = self.room.tile(cell.x, cell.y).mat;
                    if let Some(listener) = self.earshot
                        && let Some((sample, gain, _)) =
                            out.material_sounds.contact(&blow, material)
                    {
                        listener.play(out.sounds, at, sample, gain);
                        if shot.effects.credits_player() {
                            self.investigate(
                                at,
                                crate::creature::Alarm::impact_radius(gain),
                                entrance,
                                out,
                            );
                        }
                    }
                    self.motion.hit_wall(
                        self.room,
                        &crate::breakable::WallHit {
                            impulse: bevy::prelude::Vec2::ZERO,
                            cell,
                            damage: shot.force,
                            decal: shot.effects.decal,
                            audible: false,
                            point: None,
                        },
                    );
                    return false;
                }
                ShotStep::Stopped(blast) => {
                    blasts.extend(blast.map(blast_from_shot));
                    return false;
                }
                ShotStep::Candidate(target, distance) => (target, distance),
            };
            if let ShotTarget::Object(index, at) = target
                && self.room.objects[index].hp > 0.
            {
                let (obj, brain) = self.wake(index, out);
                if brain.as_ref().is_some_and(|b| b.intangible()) {
                    continue;
                }
                let response = strike::Reaction::assess(
                    obj,
                    brain,
                    &out.effects.data,
                    &out.effects.species,
                    shot.kind,
                    shot.direction(),
                    shot.incoming(false),
                );
                let retracted = self
                    .guns
                    .get(&index)
                    .is_some_and(|gun| gun.mount.retracted(&self.room.objects[index]));
                if shot.connect(at, distance, &response, retracted).is_none() {
                    continue;
                }
            }
            if let Some(blast) = shot.detonate_here() {
                blasts.push(blast_from_shot(blast));
                // Only the splash activates switches. Bodies can take a direct hit too.
                if shot.damage <= 0. || matches!(target, ShotTarget::Switch(_)) {
                    return false;
                }
            }
            let penetrated = match target {
                ShotTarget::Switch(index) => {
                    self.motion
                        .pending
                        .push(Trigger::Use(index, shot.effects.owner));
                    return false;
                }
                ShotTarget::Object(index, _) => self.resolve_hit(index, Contact::Shot(shot), out),
                ShotTarget::Charge(i, _) => {
                    let charge = &mut self.motion.projectiles[i];
                    charge.hit_round(self.room, &out.effects.data, shot.kind, shot.damage)
                        && shot.pierce(
                            0.,
                            shot.damage,
                            charge
                                .item
                                .charge_hp(&out.effects.data, &out.effects.catalog),
                        )
                }
            };
            if !penetrated {
                return false;
            }
        }
    }

    /// A corpse retains its resistance and penetration rules but has no
    /// faction. Its motion belongs to the cached body, never a new spawn.
    /// Returns true only for a round that still has penetration left.
    pub(super) fn resolve_hit(
        &mut self,
        index: usize,
        mut contact: Contact,
        out: &mut Outcome,
    ) -> bool {
        let obj = &self.room.objects[index];
        if obj.shielded_offscreen(self.protected) {
            return false;
        }
        let (at, corpse) = if obj.hp <= 0. {
            let Some(slot) = self.motion.corpse_slot(index) else {
                return false;
            };
            let unit = &mut self.motion.corpses[slot].1;
            let at = unit.position.0;
            // A physical shove has already exchanged momentum even if the
            // remains resist its damage or the room suppresses the attack.
            if !contact.transfer_momentum(&mut unit.brain) {
                return false;
            }
            (at, Some(slot))
        } else {
            if !matches!(contact, Contact::Shot(_)) {
                self.wake(index, out);
            }
            (self.center(index), None)
        };
        let obj = &self.room.objects[index];
        let (raw, kind, effects, direction, impulse) = contact.sample(at, corpse.is_some());
        let source = effects.source_in_room(self.room, at, |i| {
            let shooter = &self.room.objects[i];
            (i != index && shooter.enabled && shooter.hp > 0.).then(|| self.center(i))
        });
        let data = &out.effects.data;
        let Some(mut effects) = effects.for_unit(self.room, data, kind) else {
            return false;
        };
        let (mut unit, remains) = if let Some(slot) = corpse {
            let (_, unit, body) = &mut self.motion.corpses[slot];
            (Some(unit), Some(body))
        } else {
            let unit = self
                .units
                .get_mut(&index)
                .or_else(|| self.bosses.as_deref_mut()?.get_mut(&index));
            (unit, None)
        };
        let hp = if remains.is_some() {
            0.
        } else {
            let hp = unit.as_ref().map_or(obj.hp, |u| u.health.0);
            if hp <= 0. {
                return false;
            }
            hp
        };
        let Some(attack) =
            strike::Attack::against((obj, hp), kind, effects, data, &out.effects.species)
        else {
            return false;
        };
        let mut remaining = Health(hp);
        let mut brain = unit.as_mut().map(|u| &mut u.brain);
        let physical = remains.is_none()
            && matches!(
                contact,
                Contact::Box { .. } | Contact::Wall(_) | Contact::Hazard { .. }
            );
        let (death, threat, pending, more) = if physical {
            let (Some(brain), Some(species)) = (brain, attack.species) else {
                return false;
            };
            if !contact.transfer_momentum(brain) {
                return false;
            }
            let impact = brain.impact_defense(&species.stats, raw, kind).map(|hit| {
                let (death, injured) = hit.apply_impact((obj, species), &mut remaining, brain);
                if !injured {
                    return (death, default());
                }
                brain.reward_owner = effects.owner;
                let threat = attack.threat(hit, (index, at), source, Some(brain));
                if remaining.alive()
                    && let Some(Offender::Player(owner)) = threat.offender()
                {
                    brain.provoke_player(owner);
                }
                (death, threat)
            });
            // As in ImpactTarget::hit_wall, even an immune survivor can be stunned.
            if let Contact::Wall(wall) = &contact {
                wall.try_stun(brain, remaining, obj.full_health());
            }
            let Some((death, threat)) = impact else {
                return false;
            };
            (death, threat, None, false)
        } else {
            let mut mount = self.guns.get_mut(&index).map(|t| &mut t.mount);
            let hit = if let Contact::Resident(round) = &contact
                && round.wound.is_some()
            {
                round.wound
            } else {
                let Some(amount) = attack.strength(raw, brain.as_deref_mut()) else {
                    return false;
                };
                attack.roll(
                    (amount, direction),
                    brain.as_deref_mut(),
                    mount.as_deref_mut(),
                    out.effects
                        .players
                        .participants()
                        .find(|(_, p)| *p.id == effects.owner)
                        .map(|(_, p)| p.stats),
                )
            };
            let more = contact.pierce(obj, hit);
            let Some(hit) = hit else { return more };
            let threat = attack.threat(hit, (index, at), source, brain.as_deref());
            let victim = strike::Victim {
                health: &mut remaining,
                brain,
                mount,
                remains,
                training: None,
            };
            let pending = victim.pending_reward(effects.owner);
            let (death, _) = attack.apply(victim, hit, threat, (at, direction, impulse));
            (death, threat, pending, more)
        };
        if let Some(slot) = corpse {
            let Some(death) = death else { return more };
            if let Some(listener) = self.earshot {
                for sample in death.cause.sounds(attack.species, true) {
                    listener.play(out.sounds, at, sample, 1.);
                }
            }
            let (_, mut unit, _) = self.motion.corpses.swap_remove(slot);
            if let Some(owner) = pending {
                unit.brain
                    .record_health_loss(unit.health, obj, out.triggers);
                effects.owner = owner;
                self.finish_defeat(index, at, effects, out);
            }
            self.room.objects[index].remember_health(0.);
            return more;
        }
        if let Some(sample) = effects.contact_sound()
            && let Some(ear) = self.earshot
        {
            ear.play(out.sounds, at, sample, 1.);
        }
        if let Some(u) = unit {
            u.health = remaining;
            let b = &mut u.brain;
            // Consume local alarms here so the next visit cannot replay them.
            b.hit_alarm = false;
            if remaining.alive() {
                // An entrance gives a search direction, never a sighting.
                if threat.search_player
                    && let Some(source) = contact.entrance()
                    && let Some(neighbour) = self.earshot.and_then(|ear| ear.route(source.to))
                {
                    b.respond_to_siren(obj, source, source.exit + neighbour.offset);
                }
                b.record_health_loss(remaining, obj, out.triggers);
            }
        } else if remaining.alive() {
            self.room.objects[index].remember_health(remaining.0);
        }
        if let Some(hit) = threat.witnessed() {
            let room = &*self.room;
            hit.notify(
                room,
                &out.effects.species,
                self.units
                    .iter_mut()
                    .chain(self.bosses.iter_mut().flat_map(|b| b.iter_mut()))
                    .map(|(&i, u)| (i, u.position.0, u.health, &mut u.brain)),
                self.guns.iter_mut().map(|(&i, gun)| {
                    (
                        i,
                        gun.position.0,
                        Health(room.objects[i].hp),
                        &mut gun.mount,
                    )
                }),
            );
        }
        if !remaining.alive() {
            self.defeat(index, at, death, contact.entrance(), effects, out);
        }
        more
    }

    fn container(&mut self, index: usize, force: f32, owner: PlayerId, out: &mut Outcome) {
        if self.room.camp_base() {
            return;
        }
        let obj = &mut self.room.objects[index];
        let mut hp = Health(obj.hp);
        let result = obj.damage_container(&mut hp, force);
        obj.hp = hp.0;
        let strike::ContainerHit::Broken = result else {
            return;
        };
        let center = Vec2::from(obj.center);
        out.defeated.push((index, center, owner));
        self.motion
            .pending
            .extend([Trigger::Use(index, owner), Trigger::Destroy(index, owner)]);
    }

    fn break_device(
        &mut self,
        index: usize,
        at: Vec2,
        entrance: Option<Pursuit>,
        out: &mut Outcome,
    ) {
        let obj = &mut self.room.objects[index];
        if obj.terrain.is_some() {
            self.signal_device(index, at, entrance, out);
            return;
        }
        let spent = devices::spent_device(obj, at, &out.effects.data, &mut out.effects.rolls.rng());
        match spent {
            devices::SpentDevice::Signal => self.signal_device(index, at, entrance, out),
            devices::SpentDevice::Blast(hit) => out.after.next.push(Blast::local(hit)),
            devices::SpentDevice::Scrap(drop) => out.floor.push(drop),
            devices::SpentDevice::Silent => {}
        }
    }

    pub(super) fn signal_device(
        &mut self,
        index: usize,
        at: Vec2,
        entrance: Option<Pursuit>,
        out: &mut Outcome,
    ) {
        let obj = &self.room.objects[index];
        let mut pending = std::collections::VecDeque::new();
        if obj.terrain.is_some() {
            pending.push_back(Trigger::Detonate(index, PlayerId::HOST));
        } else {
            if obj.all_action == "spawn" {
                return;
            }
            let kind = obj.device.as_ref().unwrap().kind;
            if let Some(listener) = self.earshot {
                listener.play(out.sounds, at, &obj.open_sound, 1.);
            }
            devices::activate_group(self.room, index, |event| pending.push_back(event));
            if let Some(alarm) = devices::trigger_alarm(kind, at) {
                if let crate::creature::Alarm::Sound { radius, .. } = alarm
                    && entrance.is_some()
                {
                    self.investigate(at, radius * TILE, entrance, out);
                } else {
                    broadcast(
                        self.room,
                        &out.effects.species,
                        out.ear_mult,
                        self.units,
                        self.guns,
                        (alarm, None),
                    );
                }
            }
        }
        // Only campaign links wait for re-entry. Each explosion belongs to
        // its source room even if it was triggered by a shot from outside.
        while let Some(event) = pending.pop_front() {
            match event {
                Trigger::Detonate(i, owner) => {
                    if let Some(blast) = events::detonate(self.room, i, owner, &mut pending) {
                        out.after.next.push(Blast::local(blast));
                    }
                }
                Trigger::Destroy(i, _) if self.room.objects[i].on_die.is_empty() => {}
                link => self.motion.pending.push(link),
            }
        }
    }

    fn defeat(
        &mut self,
        index: usize,
        at: Vec2,
        death: Option<FatalHit>,
        entrance: Option<Pursuit>,
        hit: HitEffects,
        out: &mut Outcome,
    ) {
        let effects = &mut out.effects;
        let obj = &mut self.room.objects[index];
        // A mine at zero HP keeps its casing until the fuse step.
        if obj.kind == Kind::Snare || obj.is_turret() && (obj.has_body() || obj.anchored_turret()) {
            self.motion.remove_body(index);
        }
        if obj.kind == Kind::Snare {
            hazards::retire(obj, at);
            return;
        }
        if obj.kind == Kind::Creature {
            obj.remember_corpse();
        } else {
            obj.remember_health(0.);
        }
        if obj.kind == Kind::Mine {
            return;
        }
        if obj.terrain.is_some() || obj.device.is_some() {
            self.break_device(index, at, entrance, out);
            return;
        }
        self.guns.remove(&index);
        let species = effects.species.entries.get(&obj.id);
        if let (Some(listener), Some(death)) = (self.earshot, death) {
            for sample in death.cause.sounds(species, false) {
                listener.play(out.sounds, at, sample, 1.);
            }
        }
        if let Some(mut unit) = self
            .units
            .remove(&index)
            .or_else(|| self.bosses.as_deref_mut()?.remove(&index))
            && let Some(death) = death
            && let Some(species) = species
        {
            let feet = at - Vec2::Y * obj.size[1] * 0.5;
            let parts = death.on_death(
                (at, feet),
                (obj, species),
                &mut unit.brain,
                (&effects.data, &effects.catalog),
                |item, origin, sample| {
                    self.motion.add_projectile(item, None, None);
                    if let Some(listener) = self.earshot {
                        listener.play(out.sounds, origin, sample, 1.);
                    }
                },
            );
            // The foreground health observer records the same loss once,
            // deferring alarm scripts while the corpse can still rise.
            let reforming = parts.as_ref().is_some_and(|(body, ..)| body.reforming());
            if !reforming {
                unit.brain
                    .record_health_loss(unit.health, obj, out.triggers);
            }
            if let Some((body, pos, resistance)) = parts {
                self.motion
                    .keep_body(Prop(index), pos, unit.brain, resistance, body);
                if reforming {
                    return;
                }
            }
        }
        self.finish_defeat(index, at, hit, out);
    }

    fn finish_defeat(&mut self, index: usize, at: Vec2, hit: HitEffects, out: &mut Outcome) {
        let obj = &self.room.objects[index];
        // A reforming ghoul releases its cloud only on final defeat.
        if let Some(species) = out.effects.species.entries.get(&obj.id)
            && let Some((hit, pulses)) = burst::death_burst(&species.stats, obj, at)
        {
            out.after.explode(hit, pulses, None);
        }
        self.motion.pending.push(Trigger::award_defeat(
            &mut out.effects.commands,
            index,
            obj,
            hit.owner,
            None,
            hit.source_gear,
        ));
        out.defeated.push((index, at, hit.owner));
    }
}
