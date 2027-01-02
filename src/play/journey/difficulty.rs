//! Apply a difficulty card once, even while the Pip-Buck pauses simulation.
//! Archived regions store fractions and pick up the new scale on restore.
use super::*;
use crate::creature::{CreatureData, HealthScale};

impl HealthScale {
    // Dose already paid and outstanding breath damage are measured in HP.
    fn apply_health(self, hp: &mut Health, exposure: Option<&mut health::Susceptible>) {
        hp.0 = self.apply(hp.0);
        if let Some(subject) = exposure {
            subject.rescale(self);
        }
    }
}

impl SleepingCreature {
    pub(super) fn rescale(&mut self, obj: &Object, scale: HealthScale, data: &CreatureData) {
        scale.apply_health(&mut self.health, self.exposure.as_mut());
        self.brain.rescale(obj, &data.entries[&obj.id].stats, scale);
    }
}

impl Room {
    fn rescale_objects(&mut self, campaign: i8, scales: &mut Vec<Option<HealthScale>>) {
        scales.clear();
        scales.extend(
            self.objects
                .iter_mut()
                .map(|obj| obj.change_difficulty(campaign)),
        );
    }
}

impl LandState {
    pub(super) fn rescale_rooms(&mut self, campaign: i8, data: &CreatureData) {
        for prototype in self.region.encounters.values_mut() {
            if let Some(actor) = &mut prototype.actor {
                actor.campaign = campaign;
            }
        }
        let mut scales = Vec::new();
        for (key, room) in &mut self.region.rooms {
            room.rescale_objects(campaign, &mut scales);
            let update = |i: usize, unit: &mut SleepingCreature| {
                if let Some(scale) = scales[i] {
                    unit.rescale(&room.objects[i], scale, data);
                }
            };
            if let Some(rest) = self.rooms.get_mut(key) {
                // A ghoul rises with the same controller it had when it fell.
                for (i, unit, _) in rest.bodies_mut(true) {
                    update(i, unit);
                }
                for (&i, gun) in &mut rest.turrets {
                    if let Some(scale) = scales[i] {
                        gun.mount.rescale(&room.objects[i], &room.name, scale);
                    }
                }
            }
            if let Some(bosses) = self.bosses.get_mut(key) {
                for (&i, unit) in bosses {
                    update(i, unit);
                }
            }
        }
        self.traffic.rescale(campaign, data);
        if let Some(away) = &mut self.evacuation {
            away.rescale(campaign, data);
        }
    }
}

pub(crate) fn rescale_difficulty(world: &mut World) {
    let difficulty = world
        .query_filtered::<&Vitals, Without<crate::RemotePlayer>>()
        .single(world)
        .unwrap()
        .difficulty;
    // Update each live body before its room definition is rescaled as part
    // of the land. Otherwise change_difficulty sees an already updated actor.
    let apply = |world: &mut World, room: &mut Room| {
        world
            .run_system_cached_with(rescale_room, (room, difficulty))
            .unwrap();
    };
    #[cfg(feature = "coop")]
    active::for_each_room(world, apply);
    world.resource_scope(|world, mut room: Mut<Room>| apply(world, &mut room));
}

fn rescale_room(
    (InMut(room), In(difficulty)): (InMut<Room>, In<u8>),
    data: Res<CreatureData>,
    pip: Res<crate::pip_data::PipData>,
    mut guests: Query<&mut Vitals, With<crate::RemotePlayer>>,
    journey: Option<ResMut<Journey>>,
    mut live: Query<(
        &Prop,
        &mut Health,
        Option<&mut Brain>,
        Option<&mut Turret>,
        Option<&mut health::Susceptible>,
    )>,
) {
    for mut guest in &mut guests {
        guest.difficulty = difficulty;
        guest.recalculate(&pip);
    }
    let campaign = difficulty as i8 - 2;
    if let Some(mut journey) = journey {
        journey.land.rescale_rooms(campaign, &data);
    }
    let mut scales = Vec::new();
    room.rescale_objects(campaign, &mut scales);
    for (prop, mut hp, brain, gun, exposure) in &mut live {
        let Some(scale) = scales[prop.0] else {
            continue;
        };
        let obj = &room.objects[prop.0];
        scale.apply_health(&mut hp, exposure.map(Mut::into_inner));
        if let Some(mut brain) = brain {
            brain.rescale(obj, &data.entries[&obj.id].stats, scale);
        }
        if let Some(mut gun) = gun {
            gun.rescale(obj, &room.name, scale);
        }
    }
}

#[test]
#[ignore = "requires compiled actors and rooms"]
fn difficulty_change_preserves_live_wounds_but_reload_heals() {
    use crate::play::vision::Vision;
    use bevy::ecs::system::RunSystemOnce;
    let pack = crate::content::test_game();
    let base: Region = pack.decode("region").unwrap();
    let data: CreatureData = pack.decode("creatures").unwrap();
    let (mut journey, mut room) = Journey::enter(pack.decode("region").unwrap(), None).unwrap();
    let (&key, index) = journey
        .land
        .region
        .rooms
        .iter()
        .find_map(|(k, r)| {
            r.objects
                .iter()
                .position(|o| o.kind == Kind::Creature && o.hp > 0. && o.actor.is_some())
                .map(|i| (k, i))
        })
        .unwrap();
    let other = &journey.land.region.rooms[&key];
    let mut unit = SleepingCreature::new(other, &other.objects[index], &data, false);
    let original = unit.health.0;
    unit.health.0 *= 0.75;
    // The missing quarter is already accounted for by radiation. Changing
    // difficulty outside the field must not charge the same dose again.
    let mut irradiated = crate::creature::tests::arena();
    irradiated.radiation.air = original * 0.25;
    let mut field = health::ExposureField::default();
    field.refresh(&irradiated, std::iter::empty());
    let sample = |mut subject: health::Susceptible, field: &health::ExposureField, max: f32| {
        for _ in 0..31 {
            subject.expose(
                &irradiated,
                field,
                (Vec2::ONE, Vec2::ONE),
                (max * 0.75, max),
                |_, damage| assert!(damage < 1e-4),
            );
        }
        subject
    };
    unit.exposure = Some(sample(default(), &field, original));
    journey
        .land
        .rooms
        .entry(key)
        .or_default()
        .creatures
        .insert(index, unit);
    journey.land.region.rooms.get_mut(&key).unwrap().objects[index]
        .remember_health(original * 0.75);
    let saved = JourneySave::snapshot_on_entry(&base, &journey, &room, &Vision::default()).unwrap();
    let mut easy: Region = pack.decode("region").unwrap();
    for obj in easy
        .rooms
        .values_mut()
        .flat_map(|r| &mut r.objects)
        .chain(easy.encounters.values_mut())
    {
        if let Some(a) = &mut obj.actor {
            a.campaign = -2;
        }
    }
    let (catalog, pip) = pack.test_inventory();
    let (restored, ..) = saved.restore(easy, &catalog, &pip).unwrap();
    let loaded = &restored.land.region.rooms[&key].objects[index];
    assert_eq!(loaded.hp, loaded.full_health());
    assert!(loaded.full_health() < original);
    let mut rat = base.encounters["rat"].clone();
    rat.initialize_unit(Some(0.));
    let live = SleepingCreature::new(&room, &rat, &data, false);
    let slot = room.objects.len();
    room.objects.extend([rat.clone(), rat]);
    let mut world = World::new();
    let player = world.spawn(Vitals::new(default())).id();
    let enemy = world.spawn((Prop(slot), live.brain, Health(12.))).id();
    let dead = world.spawn((Prop(slot + 1), Health(0.))).id();
    #[cfg(feature = "coop")]
    let (away, guest, away_enemy) = {
        let away = [90, 0, 0];
        let mut remote = World::new();
        remote.insert_resource(data.clone());
        remote.insert_resource(pip.clone());
        remote.insert_resource(RoomState {
            at: away,
            ..default()
        });
        let guest = remote
            .spawn((crate::RemotePlayer, Vitals::new(pip.physiology)))
            .id();
        let away_enemy = remote.spawn((Prop(slot), Health(12.))).id();
        journey.land.region.rooms.insert(away, room.clone());
        let mut rooms = active::Rooms::default();
        rooms.live.insert(away, remote);
        world.insert_resource(rooms);
        (away, guest, away_enemy)
    };
    world.insert_resource(pip);
    world.insert_resource(room);
    world.insert_resource(data);
    world.insert_resource(journey);
    for difficulty in [0, 4, 1, 2, 2] {
        world.get_mut::<Vitals>(player).unwrap().difficulty = difficulty;
        world.run_system_once(rescale_difficulty).unwrap();
        let room = world.resource::<Room>();
        let obj = &room.objects[slot];
        assert!((world.get::<Health>(enemy).unwrap().0 / obj.full_health() - 0.8).abs() < 1e-5);
        assert_eq!(world.get::<Health>(dead).unwrap().0, 0.);
        assert_eq!(
            world.get::<Brain>(enemy).unwrap().combat_level(),
            obj.encounter_level()
        );
        #[cfg(feature = "coop")]
        {
            let remote = &world.resource::<active::Rooms>().live[&away];
            assert_eq!(remote.get::<Vitals>(guest).unwrap().difficulty, difficulty);
            assert_eq!(
                remote.get::<Health>(away_enemy).unwrap().0,
                world.get::<Health>(enemy).unwrap().0
            );
        }
        let journey = world.resource::<Journey>();
        let sleeping = &journey.land.rooms[&key].creatures[&index];
        let obj = &journey.land.region.rooms[&key].objects[index];
        assert!((sleeping.health.0 / obj.full_health() - 0.75).abs() < 1e-5);
        sample(sleeping.exposure.unwrap(), &default(), obj.full_health());
        assert_eq!(sleeping.brain.combat_level(), obj.encounter_level());
    }
}
