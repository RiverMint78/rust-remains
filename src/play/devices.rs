//! Hidden room devices. Discovery gates the action, never contact.
use super::*;
use crate::{
    creature::{Alarm, Brain, CreatureData, Intangible, LowProfile},
    pip_data::PipData,
    room::{Device, DeviceKind, Object},
};

#[derive(Component, Clone, Default)]
pub(crate) struct Clock {
    contact: hazards::ContactClock,
    cooldown: f32,
    reloading: bool,
}

impl Device {
    pub(super) fn grenade_damage(&self, spec: &crate::pip_data::TossSpec) -> f32 {
        spec.damage * (1. + 0.05 * self.difficulty)
    }

    pub(super) fn generate(&mut self, rng: &mut fastrand::Rng) {
        let level = (self.difficulty * (1.1 - rng.f32() * 0.4)).round();
        self.rank = (level * 0.25 * (0.3 + rng.f32() * 0.7))
            .round()
            .clamp(1., 5.) as u8;
    }
}

// UnitDamager.setWeapon sizes a burst from the SATS queue. Its
// single-shot weapons have three rounds even without a normal magazine.
struct Gun<'a> {
    spec: &'a crate::pip_data::RangedSpec,
    ammo: &'a str,
    capacity: u32,
    burst: u8,
    single_reload: u16,
}

impl<'a> Gun<'a> {
    fn equipped(obj: &Object, data: &'a PipData) -> Option<Self> {
        let weapon = &obj.actor.as_ref()?.equipped.as_ref()?.id;
        let entry = data.entries.get(&GoodKind::Weapon)?.get(weapon)?;
        let shots = data.sats.get(weapon)?.first()?.shots;
        let single = entry.capacity == 1;
        Some(Self {
            spec: data.ranged.get(weapon)?.first()?,
            ammo: &entry.ammo,
            capacity: if single { 3 } else { entry.capacity },
            single_reload: if single { entry.reload_ticks } else { 0 },
            burst: if shots > 1 {
                shots.saturating_mul(2)
            } else {
                1
            },
        })
    }

    fn salvage(&self, data: &PipData, fired: u32) -> impl Iterator<Item = crate::room::LootSpec> {
        [
            ("frag", 1),
            (self.ammo, self.capacity.saturating_sub(fired)),
        ]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(id, count)| crate::room::LootSpec::item(data, id, count))
    }
}

impl Object {
    pub(super) fn timed_device(&self) -> bool {
        self.enabled
            && !self.broken
            && self
                .device
                .as_ref()
                .is_some_and(|d| d.kind != DeviceKind::Charge)
    }

    pub(super) fn lost_base(&self, room: &Room, center: Vec2) -> bool {
        room.lost_support(
            center - Vec2::Y * (self.size[1] * 0.5 + 1. / TILE),
            self.size[0],
        )
    }

    // A spent or dismantled mount already saves its final interaction and drops.
    // A live rack releases grenades from the end of its authored contents.
    pub(super) fn trap_shots(&self, base: &Object) -> Option<u32> {
        let device = self.device.as_ref()?;
        let fired = match device.kind {
            DeviceKind::Pulse => device.fired,
            DeviceKind::Burst => base.contents.len().checked_sub(self.contents.len())? as u32,
            _ => return None,
        };
        (self.enabled && fired > 0).then_some(fired)
    }

    pub(super) fn restore_trap_shots(
        &mut self,
        fired: u32,
        data: &PipData,
    ) -> Result<(), &'static str> {
        if !self.enabled || fired == 0 {
            return Err("invalid saved trap ammunition");
        }
        match self.device.as_deref().map(|d| d.kind) {
            Some(DeviceKind::Pulse)
                if Gun::equipped(self, data).is_some_and(|gun| fired < gun.capacity) =>
            {
                self.device.as_mut().unwrap().fired = fired;
            }
            Some(DeviceKind::Burst) if (fired as usize) < self.contents.len() => {
                self.contents.truncate(self.contents.len() - fired as usize);
            }
            _ => return Err("invalid saved trap ammunition"),
        }
        Ok(())
    }
}

#[test]
#[ignore = "requires the compiled device and weapon tables"]
fn linked_guns_use_real_bursts_and_only_return_unspent_rounds() {
    let region = crate::content::test_land("hql");
    let data = &crate::content::PIP;
    let mut obj = region
        .rooms
        .values()
        .flat_map(|r| &r.objects)
        .find(|o| o.id == "damshot")
        .unwrap()
        .clone();
    let choices = obj.actor.as_ref().unwrap().gear.clone();
    assert_eq!(choices.len(), 5);
    for (choice, (ammo, capacity, burst)) in choices.into_iter().zip([
        ("p20", 5, 1),
        ("p32", 5, 1),
        ("p556", 24, 6),
        ("dart", 3, 1),
        ("fuel", 200, 20),
    ]) {
        obj.actor.as_mut().unwrap().equipped = Some(choice.item);
        let gun = Gun::equipped(&obj, data).unwrap();
        assert_eq!((gun.ammo, gun.capacity, gun.burst), (ammo, capacity, burst));
        let mut clock = Clock::default();
        let mut fired = 0;
        for round in 1..=3 {
            if ammo == "dart" && round > 1 {
                assert!(!clock.cycle(&gun, &mut fired));
                assert_eq!((fired, clock.cooldown), (round - 1, 45.));
                clock.cooldown = 0.;
            }
            assert!(clock.cycle(&gun, &mut fired));
            assert_eq!((fired, clock.cooldown), (round, gun.spec.rapid));
            clock.cooldown = 0.;
        }
        let mut items = gun.salvage(data, u32::from(burst));
        assert_eq!(items.next().unwrap().id, "frag");
        let rounds = items.next().unwrap();
        assert_eq!(rounds.id, ammo);
        assert!(
            matches!(rounds.quantity, crate::room::Quantity::Fixed(n) if n == capacity - u32::from(burst))
        );
        assert_eq!(gun.salvage(data, capacity).count(), 1);
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled Falls Springs traps and projectile data"]
fn hitting_a_triggered_rack_detonates_only_the_grenades_still_mounted() {
    let region = crate::content::test_land("raiders");
    let mut rack = region
        .rooms
        .values()
        .flat_map(|room| &room.objects)
        .find(|obj| obj.id == "damgren")
        .unwrap()
        .clone();
    let (mut world, mut hit, entity, center) = strike::mortal_target();
    rack.center = center.to_array();
    assert!(trigger_payload(&mut rack));
    assert!(rack.has_health() && rack.combat_target());
    let device = rack.device.as_ref().unwrap();
    let damage = 110. * (1. + 0.05 * device.difficulty);
    let hp = rack.hp;
    world.resource_mut::<Room>().objects[0] = rack;
    world
        .entity_mut(entity)
        .remove::<Brain>()
        .insert((Health(hp), Clock::default()));
    world.init_resource::<Messages<burst::Burst>>();
    world.init_resource::<Messages<crate::creature::view::Metal>>();
    world.init_resource::<StoryState>();
    world.resource_mut::<StoryState>().control = true;
    let mut release = Schedule::default();
    release.add_systems(step);
    release.run(&mut world);
    assert_eq!(world.resource::<Room>().objects[0].contents.len(), 2);
    for _ in 0..2 {
        Periodic::Discharge.damage(&mut world.commands(), entity, center, hp * 2., 1);
        world.flush();
        hit.run(&mut world);
        release.run(&mut world);
    }
    let launched = world.query::<&toss::Toss>().single(&world).unwrap();
    let mut blasts = world
        .resource::<Messages<burst::Burst>>()
        .iter_current_update_messages();
    let blast = blasts.next().unwrap();
    assert_eq!((blast.center, blast.damage), (center, 2. * damage));
    assert!(blast.force > 0. && blasts.next().is_none());
    let spent = &world.resource::<Room>().objects[0];
    assert!(!spent.enabled && !spent.has_loot() && !spent.combat_target());
    // Only a grenade fired by the rack carries its weapon's friendly-fire reduction.
    let data = world.resource::<PipData>();
    let creatures = world.resource::<CreatureData>();
    let airborne = launched.burst(&data.toss["hgren"]);
    for (source, scale) in [(airborne, 0.25), (*blast, 1.)] {
        let attack =
            strike::Attack::against((spent, hp), source.kind, source.effects, data, creatures)
                .unwrap();
        assert_eq!(attack.faction_scale(), scale);
        assert!(source.effects.by_rival());
    }
}

pub(super) fn disarm(obj: &mut Object, stats: &Vitals, focus: &mut Focus, data: &PipData) -> bool {
    let Some(device) = &obj.device else {
        return false;
    };
    if !obj.enabled || !obj.interactive {
        return false;
    }
    if stats.progress.rank(&device.skill) < device.rank {
        focus.reward(
            "info/needSkill",
            format!("eff/{}", device.skill),
            u32::from(device.rank),
        );
        return false;
    }
    obj.interactive = false;
    obj.opened = false;
    if !device.kind.is_trigger() {
        if device.kind == DeviceKind::Pulse
            && let Some(gun) = Gun::equipped(obj, data)
        {
            obj.contents.extend(gun.salvage(data, device.fired));
        }
        if device.kind == DeviceKind::Charge {
            obj.sign = false;
            obj.broken = obj.terrain.is_some();
        }
        obj.enabled = false;
    } else {
        focus.notify("info/trapDisarm");
    }
    true
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Feedback<'w, 's> {
    contact: hazards::Feedback<'w, 's>,
    noises: MessageWriter<'w, Alarm>,
    sounds: MessageWriter<'w, SpatialCue>,
}

type Target<'a> = (
    Entity,
    &'a Prop,
    &'a Position,
    &'a Health,
    Option<&'a Brain>,
    Option<&'a LowProfile>,
    Option<&'a Rotation>,
    Option<&'a crate::creature::Remains>,
);

// UnitTrigger and UnitDamager both set noBox and acttrap=0.
pub(super) type Contacts<'w, 's> =
    Query<'w, 's, Target<'static>, (Without<Intangible>, Without<Clock>)>;

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Residents<'w, 's> {
    data: Res<'w, CreatureData>,
    actors: Contacts<'w, 's>,
}

impl Object {
    // A flying grenade samples its actual position, not a patch of ground.
    pub(super) fn intercepts_grenade(
        &self,
        data: &CreatureData,
        point: Vec2,
        faction: i32,
        (center, size): (Vec2, Vec2),
        rotation: Option<&Rotation>,
    ) -> bool {
        crate::physics::inside_rect(point - center, size, rotation)
            && self
                .fuse_profile(data)
                .is_some_and(|(side, _, _)| side != faction)
    }

    /// Mine.control and PhisBullet.sensor both use the unit's actual faction.
    /// Reprogramming a turret changes its side, not its trap sensitivity.
    pub(crate) fn fuse_profile(&self, data: &CreatureData) -> Option<(i32, u8, f32)> {
        if self.is_turret() {
            let emp = data
                .turrets
                .get(&self.id)
                .map_or(0., |gun| gun.damage_taken(1., 8));
            return Some((self.turret_faction()?, 1, emp));
        }
        match self.kind {
            Kind::Training => Some((1, 2, 1.)),
            Kind::Mine | Kind::Snare => self.movable_unit().map(|(side, _)| (side, 0, 0.)),
            _ => {
                let stats = &data.entries.get(&self.id)?.stats;
                Some((stats.faction_for(self), stats.acttrap, stats.emp))
            }
        }
    }
}

impl Residents<'_, '_> {
    // Both Mine.control and PhisBullet.sensor iterate loc.units. Turrets,
    // training dummies and other devices have no creature Brain in ECS.
    fn triggers(
        &self,
        room: &Room,
        mut trips: impl FnMut(&Object, Vec2, Vec2, Option<&Rotation>) -> bool,
    ) -> bool {
        self.actors
            .iter()
            .any(|(_, prop, pos, hp, brain, low, rotation, ..)| {
                let obj = &room.objects[prop.0];
                if !obj.combat_target() || !hp.alive() || brain.is_some_and(Brain::collapsing) {
                    return false;
                }
                let Some((center, size)) = obj.impact_bounds((pos, low), Some(hp), None) else {
                    return false;
                };
                trips(obj, center, size, rotation)
            })
    }

    pub(crate) fn contains_opponent<'a>(
        &self,
        room: &Room,
        point: Vec2,
        faction: i32,
        mut players: impl Iterator<Item = (&'a Player, &'a Vitals)>,
    ) -> bool {
        if faction != hazards::proximity::PLAYER
            && players.any(|(actor, stats)| stats.active() && actor.rect(room).contains(point))
        {
            return true;
        }
        self.triggers(room, |obj, center, size, rotation| {
            obj.intercepts_grenade(&self.data, point, faction, (center, size), rotation)
        })
    }

    pub(super) fn near_placement(
        &self,
        room: &Room,
        scan: &mut hazards::proximity::Scan<'_>,
    ) -> bool {
        self.triggers(room, |obj, center, size, rotation| {
            let feet = center - Vec2::Y * crate::physics::rotated_size(size, rotation).y * 0.5;
            scan.contains(room, feet)
                && obj
                    .fuse_profile(&self.data)
                    .is_some_and(|(side, tier, emp)| scan.trips(side, tier, emp))
        })
    }

    fn occupied(&self, room: &Room, area: Rect, device: &Device) -> bool {
        self.actors
            .iter()
            .any(|(_, prop, position, health, brain, low, _, remains)| {
                let obj = &room.objects[prop.0];
                device.detects(
                    area,
                    obj,
                    obj.impact_bounds((position, low), Some(health), remains),
                    brain,
                    remains.is_some(),
                    &self.data,
                )
            })
    }
}

impl Device {
    pub(super) fn detects(
        &self,
        area: Rect,
        obj: &Object,
        bounds: Option<(Vec2, Vec2)>,
        brain: Option<&Brain>,
        corpse: bool,
        data: &CreatureData,
    ) -> bool {
        if !obj.combat_target() || !bounds.is_some_and(|(at, size)| overlaps(area, at, size)) {
            return false;
        }
        let Some((side, tier, _)) = obj.fuse_profile(data) else {
            return false;
        };
        // Unit.die clears an intact body's faction, not its weight or sensitivity.
        let side = if corpse { 0 } else { side };
        side != self.faction
            && tier > 0
            && (self.kind != DeviceKind::Plate
                || tier > 1
                    && brain.is_some_and(Brain::standing)
                    && data.entries[&obj.id].stats.mass / 50. >= 0.5)
    }
}

#[test]
#[ignore = "requires compiled device, creature and turret data"]
fn wires_detect_intact_bodies_and_hacked_turrets_but_plates_require_weight_on_the_ground() {
    use bevy::ecs::system::SystemState;
    let game = crate::content::test_game();
    let units = &crate::content::LIBRARIES["random_plant"].encounters;
    let data: CreatureData = game.decode("creatures").unwrap();
    let mut room = crate::creature::tests::arena();
    room.objects = vec![units["raider1"].clone(), units["turret1"].clone()];
    let mut brain = Brain::default();
    let (mut body, mut pos, _) = crate::creature::Death::Physical
        .body_parts(vec2(4., 1.), &data.entries["raider1"], &mut brain, 0.)
        .unwrap();
    let area = Rect::from_center_size(pos.0, Vec2::splat(0.1));
    let mut world = World::new();
    let id = world.spawn((Prop(0), pos, Health(1.), brain.clone())).id();
    world.insert_resource(data);
    let mut state = SystemState::<Residents>::new(&mut world);
    let mut trips = |world: &mut World, room: &Room, kind: &str| {
        state
            .get_mut(world)
            .unwrap()
            .occupied(room, area, units[kind].device.as_ref().unwrap())
    };
    assert!(!trips(&mut world, &room, "trigridge"));
    world.entity_mut(id).insert((Health(0.), body));
    assert!(trips(&mut world, &room, "trigridge"));
    assert!(!trips(&mut world, &room, "trigplate"));
    brain.step_displaced_body(
        &room,
        &room.objects[0],
        &mut pos,
        &body,
        1.,
        world.resource(),
        &mut [],
    );
    world.entity_mut(id).insert((brain, pos));
    assert!(trips(&mut world, &room, "trigplate"));
    assert!(body.hit(1., 6, 50., false).is_some());
    world.entity_mut(id).insert(body);
    assert!(!trips(&mut world, &room, "trigridge"));

    world.despawn(id);
    world.spawn((Prop(1), pos, Health(1.)));
    assert!(!trips(&mut world, &room, "triglaser"));
    room.objects[1].actor.as_mut().unwrap().ai = "ally".into();
    assert!(trips(&mut world, &room, "triglaser"));
    assert!(!trips(&mut world, &room, "trigplate"));

    let laser = &units["triglaser"];
    let armed = laser.device.as_ref().unwrap().kind;
    let control = DeviceKind::ControlBeam;
    let area = |kind| contact_area(kind, pos.0, laser.size.into());
    assert_eq!(area(armed), area(control));
    assert!(matches!(
        trigger_alarm(armed, pos.0),
        Some(Alarm::Robot { .. })
    ));
    assert!(trigger_alarm(control, pos.0).is_none());
}

fn overlaps(area: Rect, center: Vec2, size: Vec2) -> bool {
    (center - area.center())
        .abs()
        .cmplt((size + area.size()) * 0.5)
        .all()
}

fn contact_area(kind: DeviceKind, center: Vec2, size: Vec2) -> Rect {
    let foot = center - Vec2::Y * size.y * 0.5;
    match kind {
        DeviceKind::Beam | DeviceKind::ControlBeam | DeviceKind::Link => {
            Rect::from_center_size(foot + Vec2::Y * (25. / TILE), Vec2::splat(10. / TILE))
        }
        DeviceKind::Plate => Rect::from_center_size(foot + Vec2::Y / TILE, vec2(size.x, 0.)),
        _ => Rect::from_center_size(center, size),
    }
}

pub(super) fn trigger_alarm(kind: DeviceKind, at: Vec2) -> Option<Alarm> {
    match kind {
        DeviceKind::Beam => Some(Alarm::robot(at, 1200., at)),
        DeviceKind::Noise => Some(Alarm::at(at, 1200.)),
        _ => None,
    }
}

impl Object {
    // A sensor's group command may outlive the sensor. Spawning is handled
    // on activation and never queued for a later visit.
    pub(super) fn signals_group(&self) -> bool {
        self.device.as_ref().is_some_and(|d| d.kind.is_trigger())
            && !self.group.is_empty()
            && !matches!(self.all_action.as_str(), "" | "spawn")
    }
}

pub(super) fn activate_group(
    room: &mut Room,
    source: usize,
    mut send: impl FnMut(Trigger),
) -> bool {
    let group = room.objects[source].group.clone();
    if group.is_empty() {
        return false;
    }
    if room.objects[source].signals_group() {
        send(Trigger::Use(source, PlayerId::HOST));
    }
    let mut started = false;
    for (index, obj) in room.objects.iter_mut().enumerate() {
        if index == source || obj.group != group || obj.broken || !obj.enabled {
            continue;
        }
        if obj.terrain.is_some() {
            send(Trigger::Detonate(index, PlayerId::HOST));
            started = true;
        } else {
            started |= trigger_payload(obj);
        }
    }
    started
}

/// Both UnitDamager.command("dam") and a linked plate can release the
/// payload. A disabled or disarmed device must not be rearmed by a script.
pub(super) fn trigger_payload(obj: &mut Object) -> bool {
    if !obj.interactive || obj.broken || !obj.enabled || !obj.is_trap_weapon() {
        return false;
    }
    obj.revealed = true;
    obj.opened = true;
    obj.interactive = false;
    true
}

pub(super) enum SpentDevice {
    Silent,
    Signal,
    Blast(burst::Burst),
    Scrap(Drop),
}

/// UnitDamager.dropLoot destroys the magazine. Only disarming the mount
/// recovers its ammunition. A grenade rack detonates its remaining rounds
/// together, leaving grenades already in flight on their own fuses.
pub(super) fn spent_device(
    obj: &mut Object,
    center: Vec2,
    data: &PipData,
    rng: &mut fastrand::Rng,
) -> SpentDevice {
    let Some(device) = obj.device.as_ref().filter(|_| obj.enabled && !obj.broken) else {
        return SpentDevice::Silent;
    };
    // UnitTrigger.die signals only while armed. A fired wire or disarmed
    // plate can be destroyed without sending the command again.
    let signal = obj.interactive && device.kind.is_trigger();
    obj.hp = 0.;
    obj.enabled = false;
    obj.opened = false;
    obj.interactive = false;
    obj.sign = false;
    if signal {
        obj.revealed = true;
        return SpentDevice::Signal;
    }
    if !obj.is_trap_weapon() {
        return SpentDevice::Silent;
    }
    let (items, _) = obj.take_loot();
    let device = obj.device.as_ref().unwrap();
    if device.kind == DeviceKind::Burst {
        let blast = items.first().map(|item| {
            let spec = &data.toss[&item.id];
            traps::explosion(
                center,
                spec.radius / TILE,
                device.grenade_damage(spec) * items.len() as f32,
                spec.force,
                Periodic::Rival,
            )
        });
        blast.map_or(SpentDevice::Silent, SpentDevice::Blast)
    } else {
        SpentDevice::Scrap(Drop::spill(
            crate::room::LootSpec::item(data, "frag", 1),
            center,
            rng,
        ))
    }
}

pub(super) enum Discharge<'a> {
    Grenade(toss::Toss, &'a str),
    Shot(crate::creature::WeaponAttack, f32),
}

impl Clock {
    // A wire latches once. Other sensors must sample an empty area before
    // another contact can fire them, even when the player has left the room.
    pub(super) fn press(
        &mut self,
        room: &mut Room,
        index: usize,
        center: Vec2,
        frames: f32,
        occupied: impl FnOnce(&Room, Rect, &Device) -> bool,
    ) -> bool {
        let obj = &room.objects[index];
        let device = obj.device.as_ref().unwrap();
        if !obj.interactive && (!obj.opened || device.kind == DeviceKind::Link)
            || !self.contact.due(frames)
        {
            return false;
        }
        let area = contact_area(device.kind, center, obj.size.into());
        let inside = occupied(room, area, device);
        if obj.opened == inside {
            return false;
        }
        let obj = &mut room.objects[index];
        obj.opened = inside;
        obj.interactive = !inside;
        obj.revealed |= inside;
        inside
    }

    // UnitDamager starts loaded. Weapon.attack chambers the next single
    // round only when the mount receives another activation.
    fn cycle(&mut self, gun: &Gun<'_>, fired: &mut u32) -> bool {
        if *fired > 0 && gun.single_reload > 0 && !self.reloading {
            self.reloading = true;
            self.cooldown += f32::from(gun.single_reload);
            return false;
        }
        self.reloading = false;
        self.cooldown += gun.spec.rapid;
        *fired += 1;
        true
    }

    // A room handoff changes where the shot goes, never the firing cycle.
    pub(super) fn discharge<'a>(
        &mut self,
        obj: &mut Object,
        frames: f32,
        control: bool,
        data: &'a PipData,
        catalog: &Catalog,
        mut salvage: impl FnMut(Drop),
    ) -> Option<Discharge<'a>> {
        if self.cooldown > 0. {
            self.cooldown -= frames;
        }
        if !obj.opened || self.cooldown > 0. || !control {
            return None;
        }
        let origin = Vec2::from(obj.center);
        let device = obj.device.as_ref().unwrap();
        if device.kind == DeviceKind::Burst {
            // WThrow uses the rack's one-frame delay, not the hand's.
            self.cooldown += 1.;
            let packet = obj.contents.pop();
            if obj.contents.is_empty() {
                obj.enabled = false;
                obj.opened = false;
            }
            let packet = packet?;
            let spec = &data.toss[&packet.id];
            let gear = catalog
                .find(GoodKind::Weapon, &packet.id, packet.variant)
                .expect("validated grenade weapon");
            let item = toss::Toss::from_trap(gear, spec, origin, device);
            return Some(Discharge::Grenade(item, &spec.sound));
        }
        let gun = Gun::equipped(obj, data)?;
        let device = obj.device.as_mut().unwrap();
        if !self.cycle(&gun, &mut device.fired) {
            return None;
        }
        let attack = crate::creature::mount_shot(
            (origin, obj.actor.as_ref().unwrap().facing, device.faction),
            gun.spec,
            device.difficulty,
        );
        if device.fired >= gun.capacity {
            obj.enabled = false;
            obj.opened = false;
            let mut rng = fastrand::Rng::new();
            for spec in gun.salvage(data, device.fired) {
                salvage(Drop::spill(spec, origin, &mut rng));
            }
        } else if device.fired.is_multiple_of(u32::from(gun.burst)) {
            obj.opened = false;
            obj.interactive = true;
        }
        Some(Discharge::Shot(attack, gun.spec.noise))
    }
}

pub(super) fn step(
    (time, mut room): (Res<Time<Fixed>>, ResMut<Room>),
    (mut journey, mut rolls): (ResMut<Journey>, ResMut<LootRolls>),
    mut devices: Query<(&Prop, &Position, &Health, &mut Clock)>,
    mut players: Query<(&PlayerId, &Player, &Vitals, &mut Focus)>,
    residents: Residents,
    mut out: Feedback,
) {
    let frames = time.delta_secs() * REFERENCE_HZ;
    let can_trip = players
        .iter()
        .any(|(&id, _, stats, _)| stats.active() && !out.contact.story.controls(id));
    for (prop, pos, hp, mut clock) in &mut devices {
        let index = prop.0;
        let obj = &room.objects[index];
        let Some(kind) = obj.device.as_ref().map(|d| d.kind) else {
            continue;
        };
        if !obj.enabled || obj.broken {
            continue;
        }
        if kind == DeviceKind::Charge {
            if !hp.alive() {
                out.contact
                    .commands
                    .write_message(Trigger::Detonate(index, PlayerId::HOST));
            }
            continue;
        }
        let lost_support = kind == DeviceKind::Noise && obj.lost_base(&room, pos.0);
        let nearest = |room: &Room, area: Option<Rect>| {
            players
                .iter()
                .filter(|(id, actor, stats, _)| {
                    stats.active()
                        && !out.contact.story.controls(**id)
                        && area.is_none_or(|area| {
                            let (middle, size) = actor.bounds(room);
                            let tier = stats.trap_tier();
                            tier > 0
                                && (kind != DeviceKind::Plate
                                    || tier > 1 && actor.support.is_some())
                                && overlaps(area, middle, size)
                        })
                })
                .min_by_key(|(id, actor, ..)| hazards::proximity::priority(**id, actor, pos.0))
                .map(|(_, actor, ..)| actor.feet)
        };
        let mut activator = None;
        if !hp.alive() || lost_support {
            #[cfg(feature = "client")]
            out.contact
                .commands
                .write_message(crate::creature::view::Metal(pos.0));
            match spent_device(
                &mut room.objects[index],
                pos.0,
                &out.contact.data,
                &mut rolls.rng(),
            ) {
                SpentDevice::Silent => continue,
                SpentDevice::Signal => {}
                SpentDevice::Blast(blast) => {
                    out.contact.commands.write_message(blast);
                    continue;
                }
                SpentDevice::Scrap(drop) => {
                    out.contact.commands.spawn(drop);
                    continue;
                }
            }
        } else if obj.is_trap_weapon() {
            let shot = clock.discharge(
                &mut room.objects[index],
                frames,
                out.contact.story.control || can_trip,
                &out.contact.data,
                &out.contact.catalog,
                |drop| {
                    out.contact.commands.spawn(drop);
                },
            );
            match shot {
                Some(Discharge::Grenade(item, sample)) => {
                    out.contact.commands.spawn((Terrain, item));
                    if !sample.is_empty() {
                        sound_at(&mut out.sounds, pos.0, sample, 1.);
                    }
                }
                Some(Discharge::Shot(attack, noise)) => {
                    out.contact.commands.write_message(attack);
                    out.noises.write(Alarm::at(pos.0, noise));
                }
                None => {}
            }
            continue;
        } else if !can_trip
            || !clock.press(&mut room, index, pos.0, frames, |room, area, device| {
                activator = nearest(room, Some(area));
                activator.is_some() || residents.occupied(room, area, device)
            })
        {
            continue;
        }
        // UnitTrigger.activate returns immediately for spawn. In particular
        // this is not an alarm, nor a command to other devices in its group.
        if room.objects[index].all_action == "spawn" {
            let report = activator.or_else(|| nearest(&room, None));
            encounters::spawn_reinforcement(
                &mut room,
                &mut journey,
                &mut out.contact.commands,
                &mut rolls.rng(),
                ReserveCall::Report(report.unwrap_or(pos.0)),
            );
            continue;
        }
        sound_at(&mut out.sounds, pos.0, &room.objects[index].open_sound, 1.);
        let alarm = trigger_alarm(kind, pos.0);
        if let Some(call) = alarm {
            out.noises.write(call);
        }
        if kind == DeviceKind::Noise {
            out.contact.commands.write_message(crate::creature::Ripple {
                source: None,
                unseen: None,
                name: "noise",
                feet: pos.0,
                alpha: 1.,
            });
        }
        let active = activate_group(&mut room, index, |event| {
            out.contact.commands.write_message(event);
        });
        if active || alarm.is_some() {
            for (_, _, stats, mut focus) in &mut players {
                if stats.active() {
                    focus.notify("info/trapActivate");
                }
            }
        }
    }
}

#[test]
#[ignore = "requires compiled charge placements"]
fn placed_charge_is_removed_once_without_triggering_terrain() {
    let region = crate::content::test_land("hql");
    let data = &crate::content::PIP;
    let mut obj = region
        .rooms
        .values()
        .flat_map(|r| &r.objects)
        .find(|o| {
            o.device
                .as_ref()
                .is_some_and(|d| d.kind == DeviceKind::Charge)
        })
        .unwrap()
        .clone();
    obj.device.as_mut().unwrap().rank = 0;
    let mut focus = Focus::default();
    let stats = Vitals::new(default());
    assert!(disarm(&mut obj, &stats, &mut focus, data));
    assert!(!obj.enabled && !obj.interactive && !obj.sign && obj.broken);
    assert!(!disarm(&mut obj, &stats, &mut focus, data));
}
