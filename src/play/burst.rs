//! Shared area contact for a timed throw or a ranged impact.
//! Each blast opens terrain before testing pressure against the exposed bodies.
mod wave;
use super::{
    strike::{Blow, Contacts, HitArea, HitEffects, Impact},
    *,
};
pub(super) use wave::{Exposure, Splash, Wave};

use crate::{
    creature::{Rig, Secretion},
    pip_data::TossArea,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BlastFx {
    Standard,
    Custom(TrapVisual),
    /// The projectile already emitted its own impact clip.
    Impact,
}

impl BlastFx {
    pub(super) fn thrown(spec: &crate::pip_data::TossSpec) -> Self {
        if spec.sparkle {
            Self::Custom(TrapVisual::Sparkle)
        } else {
            Self::Standard
        }
    }
}

#[derive(Message, Clone, Copy)]
pub(super) struct Burst {
    pub area: TossArea,
    pub repeat: bool,
    pub visual: BlastFx,
    pub attached: Option<usize>,
    pub center: Vec2,
    pub radius: f32,
    pub damage: f32,
    pub knock: f32,
    pub force: f32,
    pub kind: u8,
    pub effects: HitEffects,
}

// Bullet.explRun starts at once. Later samples occur when the countdown
// reaches 1 modulo explPeriod. Despawn with this room's other terrain.
const PERIOD: f32 = 10.;

#[derive(Component, Clone)]
pub(super) struct Tail {
    next: f32,
    pub(super) left: u8,
    pub(super) burst: Burst,
}

impl Tail {
    pub(super) fn tick(&mut self, elapsed: f32) -> bool {
        if self.left == 0 {
            return false;
        }
        self.next -= elapsed;
        if self.next > 0. {
            return false;
        }
        self.left -= 1;
        self.next += PERIOD;
        true
    }
}

pub(super) fn linger(
    time: Res<Time<Fixed>>,
    mut commands: Commands,
    mut areas: Query<(Entity, &mut Tail)>,
    mut bursts: MessageWriter<Burst>,
) {
    for (entity, mut area) in &mut areas {
        if area.tick(time.delta_secs() * REFERENCE_HZ) {
            bursts.write(area.burst);
            if area.left == 0 {
                commands.entity(entity).despawn();
            }
        }
    }
}

pub(crate) fn creature_death(
    commands: &mut Commands,
    stats: &crate::creature::Stats,
    obj: &crate::room::Object,
    at: Vec2,
) {
    if let Some((burst, pulses)) = death_burst(stats, obj, at) {
        burst.queue(commands, pulses);
    }
}

/// Unit.explosion starts three pixels above the feet. Level and hero
/// modifiers come from the same placement in active and adjacent rooms.
pub(super) fn death_burst(
    stats: &crate::creature::Stats,
    obj: &crate::room::Object,
    at: Vec2,
) -> Option<(Burst, u8)> {
    let center = at - Vec2::Y * (obj.size[1] * 0.5 - 3. / TILE);
    if stats.ghoul_power == 8 {
        let damage = obj.contact_damage(stats.damage) * 0.4;
        return Some((unowned_cloud(center, damage, 150. / TILE, 19), 15));
    }
    let (kind, damage) = if stats.rig == Rig::Msp {
        (
            stats.contact,
            stats.damage * (1. + obj.encounter_level() * 0.2),
        )
    } else if stats.id == "roller2" {
        (6, obj.contact_damage(stats.damage * 4.))
    } else {
        return None;
    };
    Some((machine_blast(center, damage, kind), 1))
}

fn machine_blast(center: Vec2, damage: f32, kind: u8) -> Burst {
    let mut blast = super::traps::explosion(center, 150. / TILE, damage, 30., Periodic::Rival);
    blast.kind = kind;
    blast.knock = 20.;
    blast
}

/// The projectile already resolved any direct contact damage.
pub(crate) fn creature_blast(
    commands: &mut Commands,
    center: Vec2,
    spec: &Secretion,
    splash: f32,
    faction: i32,
    effects: HitEffects,
) {
    resident_blast(center, spec, splash, faction, effects).queue(commands, spec.pulses);
}

pub(super) fn resident_blast(
    center: Vec2,
    spec: &Secretion,
    splash: f32,
    faction: i32,
    mut effects: HitEffects,
) -> Burst {
    effects.periodic = Some(Periodic::CreatureBlast(faction));
    Burst {
        // Bullet.explRun uses a blast only on the first acid pulse.
        // Gas hits airborne targets on every pulse, acid residue does not.
        area: match (spec.pulses, spec.kind) {
            (0..=1, _) => TossArea::Blast,
            (_, 10) => TossArea::Spill,
            _ => TossArea::Cloud,
        },
        repeat: false,
        visual: match spec.model.as_str() {
            "ttweap4" => BlastFx::Custom(TrapVisual::ThunderheadBlast),
            "ttweap5" => BlastFx::Custom(TrapVisual::ThunderheadPlasma),
            _ => BlastFx::Standard,
        },
        attached: None,
        center,
        radius: spec.radius / TILE,
        damage: splash,
        knock: spec.knock,
        force: spec.destroy,
        kind: spec.kind,
        effects,
    }
}

// Unit.friendlyExpl only scales damage, not knockback or tile destruction.
pub(super) fn blast_multiplier(source: i32, target: i32, rig: Option<Rig>) -> f32 {
    if source != target || target == 100 {
        1.
    } else if matches!(rig, Some(Rig::Thunderhead | Rig::Ttur)) {
        0.
    } else {
        0.25
    }
}

// Unit.explosion has no weapon or source faction. Even an acid cloud
// from a ruptured creature can reach airborne occupants.
pub(crate) fn creature_cloud(
    commands: &mut Commands,
    center: Vec2,
    damage: f32,
    radius: f32,
    kind: u8,
    pulses: u8,
) {
    unowned_cloud(center, damage, radius, kind).queue(commands, pulses);
}

fn unowned_cloud(center: Vec2, damage: f32, radius: f32, kind: u8) -> Burst {
    let mut effects = HitEffects::plain();
    effects.periodic = Some(Periodic::Discharge);
    Burst {
        area: TossArea::Cloud,
        repeat: false,
        visual: BlastFx::Standard,
        attached: None,
        center,
        radius,
        damage,
        knock: 0.,
        force: 0.,
        kind,
        effects,
    }
}

impl Burst {
    fn queue(self, commands: &mut Commands, pulses: u8) {
        commands.write_message(self);
        self.schedule(pulses, commands);
    }

    pub(super) fn emit(
        self,
        pulses: u8,
        commands: &mut Commands,
        bursts: &mut MessageWriter<Self>,
    ) {
        bursts.write(self);
        self.schedule(pulses, commands);
    }

    fn schedule(self, pulses: u8, commands: &mut Commands) {
        if let Some(tail) = self.tail(pulses) {
            commands.spawn((Terrain, tail));
        }
    }

    pub(super) fn tail(self, pulses: u8) -> Option<Tail> {
        (pulses > 1).then(|| Tail {
            next: PERIOD - 1.,
            left: pulses - 1,
            burst: Self {
                repeat: true,
                ..self
            },
        })
    }

    pub(super) fn cloud(self) -> bool {
        self.area == TossArea::Cloud || self.residue()
    }

    fn residue(self) -> bool {
        self.area == TossArea::Spill && self.repeat
    }

    pub(super) fn hit_effects(self) -> HitEffects {
        if self.cloud() {
            // explGas calls Unit.damage directly. Keep source attribution
            // without reapplying a projectile's status or critical roll.
            let mut effects = HitEffects::plain();
            effects.owner = self.effects.owner;
            effects.resident_attacker = self.effects.resident_attacker;
            effects.periodic = match self.effects.periodic {
                None => Some(Periodic::PlayerCloud),
                Some(Periodic::CreatureBlast(side)) => Some(Periodic::CreatureCloud(side)),
                Some(Periodic::Discharge) => Some(Periodic::UnownedCloud),
                source => source,
            };
            effects
        } else {
            self.effects
        }
    }

    // Bullet.explBullet travels toward the body center but hits the near
    // face. Keep the center for pressure and direction, even for an inside hit.
    fn unit_impact(self, entity: Entity, center: Vec2, size: Vec2) -> Impact {
        let delta = center - self.center;
        let point = if self.cloud() {
            center
        } else {
            let t = crate::creature::entry_fraction(-delta, delta, size * 0.5).unwrap();
            self.center + delta * t
        };
        Impact::creature(entity, point, delta.normalize_or_zero())
    }

    pub(super) fn strength(self, room: &Room, at: Vec2, size: Vec2, standing: bool) -> f32 {
        if self.cloud() {
            // Gas uses the unit center alone. Liquid residue reaches only
            // grounded occupants; its first contact was an ordinary blast.
            if self.residue() && !standing {
                return 0.;
            }
            return (2. - 2. * self.center.distance(at) / self.radius).clamp(0., 1.);
        }
        let distance = self.center.distance(at) / (self.radius + size.x);
        let strength = (2. - distance * 2.).clamp(0., 1.);
        if strength > 0.
            && crate::pulse::dissipates_in_water(self.kind)
            && water_absorbs(
                self.center,
                Rect::from_center_size(at, size),
                self.radius + size.x,
                room.ray_blocker(self.center).is_some(),
                |p| room.wet(p),
            )
        {
            return 0.;
        }
        strength
    }

    // Bullet.explBullet derives impulse from velocity, independently of
    // damage falloff, damage variance and the recipient's allegiance.
    pub(super) fn speed(self, room: &Room, at: Vec2, width: f32) -> f32 {
        if !self.displaces(room) {
            return 0.;
        }
        let distance = self.center.distance(at) / (self.radius + width);
        self.knock * SPEED_UNIT / (1. + 4. * distance)
    }

    fn visual(self, wet: bool) -> Option<TrapVisual> {
        if let BlastFx::Custom(visual) = self.visual
            && (!wet || visual != TrapVisual::Sparkle)
        {
            return Some(visual);
        }
        let visual = TrapVisual::burst(self.kind, wet);
        if visual == TrapVisual::Fire && wet
            || self.repeat && !matches!(visual, TrapVisual::Gas | TrapVisual::PinkCloud)
        {
            return None;
        }
        Some(visual)
    }

    pub(super) fn feedback(
        self,
        room: &Room,
        sound: &mut impl FnMut(&str, f32),
    ) -> (Option<TrapEffect>, f32) {
        if self.visual == BlastFx::Impact {
            // The projectile owns the impact clip. Its blast still wakes listeners.
            return (None, 500.);
        }
        let Some(visual) = self.visual(room.wet(self.center)) else {
            return (None, 0.);
        };
        let (sample, reach) = if self.repeat {
            ("", 0.)
        } else {
            visual.feedback()
        };
        if !sample.is_empty() {
            sound(sample, 1.);
        }
        let effect = TrapEffect {
            center: self.center,
            visual,
            radius: self.radius,
            shake: self.knock,
        };
        (Some(effect), reach)
    }

    fn wall_contacts(self, size: IVec2, mut contact: impl FnMut(IVec2, Vec2)) {
        let extent = Vec2::splat(self.radius);
        let origin = self.center.floor().as_ivec2();
        let lo = (self.center - extent).floor().as_ivec2().max(IVec2::ZERO);
        let end = (self.center + extent).ceil().as_ivec2().min(size);
        // A ray to any cell crosses only earlier rows or earlier cells in
        // that row. Its impulse can therefore use the breaches already made.
        let outward = |lo: i32, at: i32, end: i32| (lo.max(at)..end).chain((lo..end.min(at)).rev());
        for y in outward(lo.y, origin.y, end.y) {
            for x in outward(lo.x, origin.x, end.x) {
                let cell = ivec2(x, y);
                let point = cell.as_vec2() + Vec2::splat(0.5);
                if point.distance_squared(self.center) < self.radius * self.radius {
                    contact(cell, point);
                }
            }
        }
    }
}

// Bullet.explBullet sends a three-frame projectile towards each body.
// Bullet.run still tests the body on the first wet sample, then stops.
fn water_absorbs(
    origin: Vec2,
    target: Rect,
    reach: f32,
    in_wall: bool,
    wet: impl Fn(Vec2) -> bool,
) -> bool {
    let delta = target.center() - origin;
    let dir = delta.normalize_or_zero();
    let frame = dir * (reach / 3.);
    let samples = swing::samples(Vec2::ZERO, frame);
    let step = frame / samples as f32;
    let mut p = origin;
    if in_wall && delta.length_squared() > (2. / TILE).powi(2) {
        p += dir * (26. / TILE);
    }
    for _ in 0..3 * samples {
        p += step;
        if target.contains(p) || (p - origin).dot(delta) >= delta.length_squared() {
            break;
        }
        if wet(p) {
            return true;
        }
    }
    false
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Feedback<'w, 's> {
    contact: hazards::Feedback<'w, 's>,
    walls: ResMut<'w, crate::breakable::WallChanges>,
    loose: wave::Loose<'w, 's>,
    bodies: toss::Bodies<'w, 's>,
    summoned: summon::AreaTargets<'w, 's>,
    sound: MessageWriter<'w, SpatialCue>,
    hits: MessageWriter<'w, Blow>,
    fx: MessageWriter<'w, TrapEffect>,
    noises: MessageWriter<'w, crate::creature::Alarm>,
}

pub(super) fn resolve(
    time: Res<Time<Fixed>>,
    mut room: ResMut<Room>,
    mut incoming: ResMut<Messages<Burst>>,
    targets: Contacts,
    residents: Query<&crate::creature::Brain>,
    mut players: Query<hazards::HitPlayer>,
    mut out: Feedback,
) {
    for ref item in incoming.drain() {
        let center = item.center;
        let effects = item.hit_effects();
        let (effect, reach) = item.feedback(&room, &mut |key, volume| {
            sound_at(&mut out.sound, center, key, volume);
        });
        if reach > 0. {
            out.noises.write(crate::creature::Alarm::at(center, reach));
        }
        if let Some(effect) = effect {
            out.fx.write(effect);
        }
        let wave = Wave::detonate(*item, &mut room, |room, hit| out.walls.strike(room, hit));
        out.loose.apply(&wave, *item, &room);
        out.summoned.hit_tiles(*item);
        for mut player in &mut players {
            let id = *player.id;
            let (middle, size) = player.actor.bounds(&room);
            let exposure = wave.contact(*item, &room, middle, size, player.actor.support.is_some());
            // Feedback::hurt handles room immunity. Unit.udarBullet still applies
            // knockback when the player takes no damage in training.
            if exposure.scale > 0. && player.stats.active() {
                let self_damage = if id == item.effects.owner
                    && matches!(
                        (item.effects.periodic, item.effects.weapon),
                        (None, Some(_)) | (Some(Periodic::CreatureBlast(100)), _)
                    ) {
                    player.stats.bonuses.value("autoExpl", 1.)
                } else {
                    1.
                };
                // Bullet.explBullet calls udarBullet separately for each hit.
                // Gas uses a direct damage pulse and has no weapon penetration.
                let hit = health::DirectHit::projectile(
                    crate::creature::damage_roll(item.damage * exposure.scale * self_damage),
                    item.kind,
                    effects,
                );
                let allows_effects = out
                    .contact
                    .hurt(&time, &room, &mut player, hit, None)
                    .allows_effects(&player.stats);
                if allows_effects
                    && let Some(proc) = effects.affliction
                    && proc.triggered()
                    && let Some(key) = player.stats.ranged_effect(
                        &out.contact.data,
                        &out.contact.protection(id, &player.bag),
                        proc.kind,
                        proc.power,
                    )
                {
                    player.focus.notify(key);
                }
                if allows_effects
                    && let Some(power) = effects.incendiary
                    && player.stats.incendiary_round(&out.contact.data, power)
                {
                    player.focus.notify("eff_start/burning");
                }
                out.contact
                    .protection(id, &player.bag)
                    .knockback(&mut player.actor, exposure.impulse);
            }
            let mut summoned = *item;
            if room.unit_immunity(&out.contact.data, item.kind) {
                // Tile destruction is independent of immunity to damage.
                summoned.damage = 0.;
            }
            out.summoned
                .hit_units(&room, (id, &mut player.stats), summoned, &effects, &wave);
        }
        for (entity, bounds, _) in toss::living(&out.bodies) {
            let point = bounds.center();
            let scale = wave.contact(*item, &room, point, bounds.size(), true).scale;
            if scale > 0. {
                out.hits.write(Blow {
                    target: Impact::creature(entity, point, Vec2::ZERO),
                    damage: item.damage * scale,
                    force: 0.,
                    impulse: Vec2::ZERO,
                    kind: item.kind,
                    audible: false,
                    effects: item.effects,
                });
            }
        }
        for candidate in &targets {
            let index = candidate.prop.0;
            let obj = &room.objects[index];
            let entity = candidate.entity;
            let switch = candidate.activates(obj, item.kind);
            if !switch && candidate.health.is_none() {
                continue;
            }
            let Some((target, exposure)) = wave.strike(
                *item,
                &room,
                index,
                switch,
                || candidate.bounds(obj, HitArea::Body),
                || {
                    residents
                        .get(entity)
                        .is_ok_and(crate::creature::Brain::standing)
                },
            ) else {
                continue;
            };
            let target = match target {
                Splash::Switch(at) => Impact::Switch(index, at),
                Splash::Container(at) => Impact::Container(entity, at),
                Splash::Unit { center, size } => item.unit_impact(entity, center, size),
            };
            let (effects, damage) = if obj.sticky_target {
                (HitEffects::plain(), 0.)
            } else {
                (effects, item.damage * exposure.scale)
            };
            out.hits.write(Blow {
                target,
                damage,
                force: item.force * exposure.scale,
                impulse: exposure.impulse,
                kind: item.kind,
                audible: false,
                effects,
            });
        }
    }
}

#[cfg(all(test, feature = "client"))]
fn blast_scene() -> (World, Schedule, Entity) {
    let (mut world, _, target, _) = strike::mortal_target();
    world.despawn(target);
    world.insert_resource(crate::creature::tests::arena());
    world.init_resource::<StoryState>();
    world.init_resource::<Messages<Burst>>();
    world.init_resource::<crate::breakable::WallChanges>();
    world.init_resource::<Messages<TrapEffect>>();
    world.init_resource::<Messages<crate::creature::HitFx>>();
    let id = world
        .query_filtered::<Entity, With<Player>>()
        .single(&world)
        .unwrap();
    world.get_mut::<Player>(id).unwrap().feet = vec2(4., 1.1);
    let mut schedule = Schedule::default();
    schedule.add_systems(resolve);
    (world, schedule, id)
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled player data"]
fn one_blast_hits_each_player_but_only_the_thrower_gets_self_protection() {
    use crate::progression::{Contribution, Operation, Step};
    let (mut world, mut schedule, host) = blast_scene();
    world.resource_mut::<Room>().tiles[3].hp = 100.;
    let guest = strike::spawn_guest(&mut world, vec2(2., 1.1));
    for actor in [host, guest] {
        world
            .get_mut::<Vitals>(actor)
            .unwrap()
            .bonuses
            .add_effect(Contribution {
                source: "test",
                target: "autoExpl",
                step: Step(Operation::Set, 0.),
            });
    }
    let hp = world.get::<Vitals>(host).unwrap().health;
    let mut blast = traps::explosion(vec2(3., 1.2), 3., 40., 30., Periodic::Discharge);
    blast.effects = HitEffects::plain();
    blast.effects.owner = PlayerId(1);
    blast.effects.weapon = Some(strike::PlayerWeapon::Projectile);
    world.write_message(blast);
    schedule.run(&mut world);
    assert_eq!(world.resource::<Room>().tiles[3].hp, 70.);
    assert_eq!(world.resource::<Messages<TrapEffect>>().len(), 1);
    assert!(world.get::<Player>(host).unwrap().velocity.x > 0.);
    assert!(world.get::<Player>(guest).unwrap().velocity.x < 0.);
    assert!(world.get::<Vitals>(host).unwrap().health < hp);
    assert_eq!(world.get::<Vitals>(guest).unwrap().health, hp);
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled player data"]
fn training_blasts_stack_without_hurting_the_player() {
    let (mut world, mut schedule, id) = blast_scene();
    world.resource_mut::<Room>().train = true;
    let hp = world.get::<Vitals>(id).unwrap().health;
    let blast = traps::explosion(vec2(3., 1.2), 3., 100., 30., Periodic::CreatureBlast(100));
    let mut previous = Vec2::ZERO;
    for _ in 0..2 {
        world.write_message(blast);
        schedule.run(&mut world);
        let velocity = world.get::<Player>(id).unwrap().velocity;
        assert!(velocity.x > previous.x && velocity.y > previous.y);
        assert_eq!(world.get::<Vitals>(id).unwrap().health, hp);
        previous = velocity;
    }
}

#[test]
fn blast_feedback_starts_where_the_wave_meets_the_body() {
    let hull = vec2(4110., 1740.) / TILE;
    let origin = vec2(100., 25.);
    let blast = traps::explosion(origin, 270. / TILE, 800., 30., Periodic::Discharge);
    for gap in [1_f32, -1.] {
        let center = origin + Vec2::X * (hull.x * 0.5 + gap);
        let Impact::Creature {
            contact, direction, ..
        } = blast.unit_impact(Entity::PLACEHOLDER, center, hull)
        else {
            unreachable!()
        };
        assert_eq!(contact, origin + Vec2::X * gap.max(0.));
        assert!(direction.x > 0.99);
    }
}

#[test]
fn water_stops_a_blast_only_before_the_body_is_reached() {
    let body = Rect::from_center_size(vec2(2.5, 0.), Vec2::ONE);
    let absorbed = |body, wall, water: std::ops::Range<f32>| {
        water_absorbs(Vec2::ZERO, body, 3., wall, |p| water.contains(&p.x))
    };
    assert!(absorbed(body, false, 1.0..2.0));
    assert!(!absorbed(body, false, 2.0..3.0));
    assert!(!absorbed(body, true, 0.0..0.5));
    let touching = Rect::from_center_size(vec2(0.5, 0.), Vec2::ONE);
    assert!(!absorbed(touching, false, 0.0..1.0));
}

#[test]
fn offscreen_blast_breaks_the_same_cells_and_only_sounds_once() {
    let mut room = crate::creature::tests::arena();
    // A dry plug with water above it. The side walls lie on the radius.
    let plug = room.columns as usize + 1;
    for tile in &mut room.tiles[plug - 1..=plug + 1] {
        tile.solid = true;
        tile.hp = 10.;
        tile.threshold = 10.;
    }
    room.tiles[plug + room.columns as usize].water = true;
    let blast = Burst {
        area: TossArea::Blast,
        repeat: false,
        visual: BlastFx::Standard,
        attached: None,
        center: vec2(1.5, 1.5),
        radius: 1.,
        damage: 1.,
        knock: 4.,
        force: 10.,
        kind: 4,
        effects: HitEffects::plain(),
    };
    let mut cues = Vec::new();
    let mut sound = |key: &str, volume| cues.push((key.to_owned(), volume));
    assert_eq!(blast.feedback(&room, &mut sound).0.unwrap().shake, 4.);
    Wave::detonate(blast, &mut room, |room, hit| {
        crate::breakable::apply_hit(room, &hit)
    });
    assert!(room.tiles[plug].broken);
    assert!(room.tiles[plug - 1].solid && room.tiles[plug + 1].solid);
    room.advance_water(1.);
    assert!(room.wet(blast.center));
    let echo = blast.tail(2).unwrap().burst;
    assert!(echo.feedback(&room, &mut sound).0.is_none());
    assert_eq!(blast.feedback(&room, &mut sound).0.unwrap().shake, 4.);
    assert_eq!(
        cues,
        [("expl_e".to_owned(), 1.), ("expl_uw".to_owned(), 1.)]
    );
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled species table"]
fn missiles_and_sticky_charges_emit_one_splash_separate_from_contact() {
    let data: crate::creature::CreatureData =
        crate::content::test_game().decode("creatures").unwrap();
    for (unit, model, visual) in [
        ("sentinel", "robomlau", TrapVisual::Flash),
        ("bossencl3", "mlau", TrapVisual::Flash),
        ("merc3", "mercgr", TrapVisual::Plasma),
        ("ttur", "ttweap4", TrapVisual::ThunderheadBlast),
        ("ttur", "ttweap5", TrapVisual::ThunderheadPlasma),
    ] {
        let species = &data.entries[unit];
        let spec = species
            .projectiles
            .iter()
            .find(|p| p.model == model)
            .unwrap();
        let mut world = World::new();
        world.init_resource::<Messages<Burst>>();
        let splash = spec.splash * 1.25;
        let critical = Critical::weapon(spec.crit, spec.crit_damage, 10.);
        let mut effects = HitEffects::secretion(spec, critical);
        let shooter = crate::creature::Offender::Resident(7, 12);
        effects.resident_attacker = Some(shooter);
        creature_blast(
            &mut world.commands(),
            Vec2::ZERO,
            spec,
            splash,
            species.stats.faction,
            effects,
        );
        world.flush();
        let mut events = world
            .resource::<Messages<Burst>>()
            .iter_current_update_messages();
        let blast = events.next().unwrap();
        assert!(events.next().is_none());
        assert!(!blast.repeat && !blast.cloud());
        assert_eq!(blast.damage, splash);
        assert_eq!(blast.effects.penetration, spec.penetration);
        assert_eq!(blast.effects.resident_attacker, Some(shooter));
        if model == "mlau" {
            assert_eq!(blast.effects.penetration, 20.);
        }
        assert_eq!(blast.visual(false), Some(visual));
        assert_eq!((blast.force, blast.knock), (spec.destroy, spec.knock));
        assert_eq!(blast.radius, spec.radius / TILE);
        // Bullet.explBullet zeros knockx and knocky only on the secondary
        // projectile. Damage is independent of the levitation permission.
        let mut room = crate::creature::tests::arena();
        let blast = Burst {
            center: vec2(2., 2.),
            ..*blast
        };
        let target = blast.center + Vec2::X;
        let strength = blast.strength(&room, target, Vec2::ONE, true);
        assert!(strength > 0.);
        assert_eq!(
            blast.speed(&room, blast.center, 1.),
            spec.knock * SPEED_UNIT
        );
        room.levit_off = true;
        assert_eq!(blast.speed(&room, target, 1.), 0.);
        assert_eq!(blast.strength(&room, target, Vec2::ONE, true), strength);
    }
}

#[test]
fn acid_switches_to_ground_contact_without_replaying_the_initial_burst() {
    let mut item = Burst {
        area: TossArea::Spill,
        repeat: false,
        visual: BlastFx::Standard,
        attached: None,
        center: Vec2::ZERO,
        radius: 2.,
        damage: 1.,
        force: 1.,
        knock: 0.,
        kind: 10,
        effects: HitEffects::plain(),
    };
    item.effects
        .inflict(Some(crate::pip_data::Affliction::Chemburn), 1., 8.);
    item.effects.periodic = Some(Periodic::CreatureBlast(3));
    let shooter = crate::creature::Offender::Resident(7, 12);
    item.effects.resident_attacker = Some(shooter);
    item.effects.critical = Critical::weapon(1., 0., 10.);
    assert!(item.hit_effects().material_impact());
    assert!(item.hit_effects().affliction.is_some());
    assert!((item.hit_effects().critical.chance - 0.2).abs() < 1e-6);
    assert_eq!(item.visual(false), Some(TrapVisual::Acid));
    assert!(!item.cloud());
    item.repeat = true;
    assert!(item.cloud());
    assert!(!item.hit_effects().material_impact());
    assert!(item.hit_effects().affliction.is_none());
    assert_eq!(item.hit_effects().critical.chance, 0.);
    assert_eq!(item.hit_effects().resident_attacker, Some(shooter));
    assert!(!item.hit_effects().credits_player());
    assert!(matches!(
        item.hit_effects().periodic,
        Some(Periodic::CreatureCloud(3))
    ));
    assert_eq!(item.visual(false), None);
    // A player-owned spill uses the same grounded contact for both sides.
    item.effects.periodic = None;
    item.effects.resident_attacker = None;
    let effects = item.hit_effects();
    assert!(matches!(effects.periodic, Some(Periodic::PlayerCloud)));
    assert!(effects.direct() && effects.credits_player());
    let room = crate::creature::tests::arena();
    item.center = vec2(3., 1.);
    let at = item.center + Vec2::Y * 0.5;
    let scale = item.strength(&room, at, Vec2::ONE, true);
    assert_eq!(scale, 1.);
    assert_eq!(item.strength(&room, at, Vec2::ONE, false), 0.);
    let mut stats = Vitals::new(crate::pip_data::Physiology::default());
    let before = stats.health;
    health::Protection::default().hit(
        &mut Player::new(item.center),
        &mut stats,
        health::DirectHit::projectile(20. * scale, item.kind, effects),
        &mut Inventory::default(),
        &mut Focus::default(),
    );
    assert_eq!(stats.health, before - 20.);
    assert!(item.tail(0).is_none() && item.tail(1).is_none());
    let mut tail = item.tail(12).unwrap();
    let samples = (1..=109).filter(|_| tail.tick(1.)).collect::<Vec<_>>();
    assert_eq!(samples, [9, 19, 29, 39, 49, 59, 69, 79, 89, 99, 109]);
    assert_eq!(tail.left, 0);
    assert_eq!(TrapVisual::Gas.feedback().1, 0.);
    assert_eq!(TrapVisual::Acid.feedback().1, 0.);
}

#[test]
fn pink_cloud_uses_a_single_onset_and_fourteen_visible_repeats() {
    let mut world = World::new();
    world.init_resource::<Messages<Burst>>();
    creature_cloud(&mut world.commands(), Vec2::ZERO, 14., 150. / TILE, 19, 15);
    world.flush();
    let onset = world
        .resource::<Messages<Burst>>()
        .iter_current_update_messages()
        .next()
        .unwrap();
    assert!(!onset.repeat);
    assert_eq!(onset.visual(false), Some(TrapVisual::PinkCloud));
    let tail = world.query::<&Tail>().single(&world).unwrap();
    assert_eq!(tail.left, 14);
    assert!(!tail.burst.hit_effects().material_impact());
    assert!(tail.burst.repeat && tail.burst.cloud());
    assert_eq!(tail.burst.visual(false), Some(TrapVisual::PinkCloud));
}

#[test]
fn machine_blast_uses_one_shock_and_audible_burst() {
    let mut world = World::new();
    world.init_resource::<Messages<Burst>>();
    let room = crate::creature::tests::arena();
    machine_blast(vec2(3., 3.), 20., 4).queue(&mut world.commands(), 1);
    world.flush();
    let mut messages = world.resource_mut::<Messages<Burst>>();
    let mut events = messages.drain();
    let blast = events.next().unwrap();
    assert!(events.next().is_none());
    assert!(matches!(blast.effects.periodic, Some(Periodic::Rival)));
    let mut sounds = Vec::new();
    let (effect, reach) = blast.feedback(&room, &mut |name, _| sounds.push(name.to_string()));
    assert_eq!(sounds, ["expl_e"]);
    assert_eq!(effect.unwrap().shake, 20.);
    assert_eq!((blast.force, blast.radius), (30., 150. / TILE));
    assert!(reach > 0.);
}
