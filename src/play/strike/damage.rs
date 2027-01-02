//! Weapon and physical hits share one result after resistance and armor.
//! Each simulation owns delivery of feedback, loot and room events.
use super::*;
use crate::{
    creature::{Defense, FatalHit, Species, Stats, Turret, TurretSpec},
    pip_data::{CombatTarget, PipData},
};

/// Distinguish first exposure from subsequent damage. A cloud or slime
/// contact can provoke its victim and wear armor without striking metal.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Impact,
    Exposure,
    Tick,
}

impl HitEffects {
    fn delivery(self) -> Delivery {
        match self.periodic {
            Some(Periodic::Affliction(_) | Periodic::SlimeBurn(_) | Periodic::Environment) => {
                Delivery::Tick
            }
            Some(
                Periodic::PlayerCloud
                | Periodic::CreatureCloud(_)
                | Periodic::UnownedCloud
                | Periodic::SlimeContact(_),
            ) => Delivery::Exposure,
            _ => Delivery::Impact,
        }
    }

    pub(in crate::play) fn direct(self) -> bool {
        self.delivery() != Delivery::Tick
    }

    pub(in crate::play) fn material_impact(self) -> bool {
        self.delivery() == Delivery::Impact
    }

    pub(in crate::play) fn contact_sound(self) -> Option<&'static str> {
        matches!(self.periodic, Some(Periodic::SlimeContact(_)))
            .then_some(crate::creature::SLIME_SIZZLE)
    }

    pub(crate) fn credits_player(self) -> bool {
        self.companion.is_none()
            && self.resident_attacker.is_none()
            && matches!(
                self.periodic,
                None | Some(Periodic::Affliction(Some(_)) | Periodic::PlayerCloud)
            )
    }

    pub(super) fn ailment_owner(self) -> Option<PlayerId> {
        (!self.by_rival()).then_some(self.owner)
    }

    pub(in crate::play) fn by_rival(self) -> bool {
        matches!(
            self.periodic,
            Some(
                Periodic::Rival
                    | Periodic::RivalContact(_)
                    | Periodic::SlimeContact(_)
                    | Periodic::SlimeBurn(_)
                    | Periodic::Affliction(None)
                    | Periodic::CreatureBlast(_)
                    | Periodic::CreatureCloud(_)
            )
        )
    }

    // A sting can deal ordinary damage even where its Pink Cloud is
    // ineffective. Filter the payload in the room that received the hit.
    pub(in crate::play) fn for_unit(
        mut self,
        room: &Room,
        data: &PipData,
        kind: u8,
    ) -> Option<Self> {
        if room.unit_immunity(data, kind) {
            return None;
        }
        if matches!(self.affliction.map(|p| p.kind), Some(Affliction::PinkCloud))
            && room.unit_immunity(data, 19)
        {
            self.affliction = None;
        }
        Some(self)
    }

    pub(super) fn apply_status(
        self,
        target: &mut Ailments,
        stats: Option<(&Stats, u8)>,
        data: &PipData,
        absorbed: bool,
    ) -> Option<&'static str> {
        let mut label = None;
        if let Some(proc) = self.affliction
            && target.accepts_status(stats, proc.kind)
            && proc.triggered()
        {
            let key = target.weapon_effect(proc.kind, proc.power, self.ailment_owner(), data);
            // Only the player receives a notice for a new cut.
            label = (!matches!(proc.kind, Affliction::Cut)).then_some(key);
            if absorbed
                && matches!(proc.kind, Affliction::Chemburn)
                && let Some(Periodic::SlimeContact(source)) = self.periodic
            {
                target.blocked_splash(source, proc.power);
            }
        }
        // Incendiary ammunition can ignite even after another affliction.
        if let Some(power) = self.incendiary {
            label =
                Some(target.weapon_effect(Affliction::Burning, power, self.ailment_owner(), data));
        }
        label
    }

    // Bullet.explBullet rolls unowned blasts on contact. A weapon's roll
    // happens later, after resistance, alongside its species modifiers.
    pub(in crate::play) fn blast_scale(self, scale: f32) -> f32 {
        if scale > 0. && self.periodic.is_some() {
            crate::creature::damage_roll(scale)
        } else {
            scale
        }
    }
}

pub(in crate::play) struct Attack<'a> {
    obj: &'a Object,
    hp: f32,
    data: &'a PipData,
    pub(in crate::play) species: Option<&'a Species>,
    pub(in crate::play) fixture: Option<&'a TurretSpec>,
    profile: Option<&'a CombatTarget>,
    effects: HitEffects,
    kind: u8,
}

/// The same components are borrowed from ECS or a parked resident.
pub(in crate::play) struct Victim<'a> {
    pub health: &'a mut Health,
    pub brain: Option<&'a mut Brain>,
    pub mount: Option<&'a mut Turret>,
    pub remains: Option<&'a mut Remains>,
    pub training: Option<&'a mut Ailments>,
}

impl Victim<'_> {
    // Only a reforming body can still pay out. The finisher supplies the
    // weapon, but the player who downed the ghoul keeps the kill.
    pub(in crate::play) fn pending_reward(&self, owner: PlayerId) -> Option<PlayerId> {
        self.remains.as_ref().filter(|body| body.reforming())?;
        Some(self.brain.as_ref().map_or(owner, |b| b.reward_owner))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Wound {
    pub(in crate::play) before_armor: f32,
    pub(crate) defense: Defense,
    pub(crate) amount: f32,
    kind: u8,
    delivery: Delivery,
    critical: bool,
    sneak: bool,
    disintegrate: bool,
}

/// A victim can react to a hit it cannot attribute. Witnesses need an
/// identifiable attacker, but can react even when the victim dies.
#[derive(Clone, Copy, Default)]
pub(in crate::play) struct Threat {
    pub alert: bool,
    pub search_player: bool,
    incident: Option<Provocation>,
}

impl Threat {
    pub(in crate::play) fn witnessed(self) -> Option<Provocation> {
        self.incident.filter(|_| self.alert)
    }

    pub(in crate::play) fn offender(self) -> Option<Offender> {
        self.incident.map(|event| event.who)
    }
}

impl Wound {
    pub(crate) fn physical(kind: u8, before_armor: f32, defense: Defense) -> Self {
        Self {
            kind,
            delivery: Delivery::Impact,
            before_armor,
            defense,
            amount: defense.amount,
            critical: false,
            sneak: false,
            disintegrate: false,
        }
    }

    /// Both room simulations trace through the full armor value even when
    /// it absorbs the hit. An immune target contributes neither armor nor loss.
    pub(in crate::play) fn penetration(hit: Option<Self>) -> (f32, f32) {
        hit.map_or((0., 0.), |h| (h.defense.armor, h.amount))
    }

    /// Armor may reduce loss to zero without suppressing the threat.
    pub(in crate::play) fn provokes(self) -> bool {
        self.delivery != Delivery::Tick && self.before_armor > 0.
    }

    fn absorbed_impact(self) -> bool {
        self.delivery == Delivery::Impact && self.defense.armor > 0. && self.amount == 0.
    }

    /// A blocked cloud may first hurt on a later tick. Attribute that first
    /// loss without restarting pursuit on every pulse.
    fn alerts(self, effects: HitEffects, who: Option<Offender>, brain: Option<&Brain>) -> bool {
        match effects.periodic {
            Some(Periodic::SlimeContact(_)) => self.amount > 0.,
            Some(Periodic::SlimeBurn(_) | Periodic::CreatureCloud(_)) => {
                self.amount > 0.
                    && matches!(who, Some(id @ Offender::Resident(..))
                        if brain.is_some_and(|b| !b.hostility.hostile_to(id)))
            }
            _ => self.provokes(),
        }
    }

    /// Once the source qualifies as a threat, a blocked player hit breaks
    /// neutrality. Only actual injury gives the victim a direction to search.
    fn register_threat(
        self,
        brain: &mut Brain,
        who: Option<Offender>,
        center: Vec2,
        direction: Vec2,
    ) {
        if self.amount > 0. {
            brain.register_hit(who, center, direction);
        } else if let Some(attacker @ Offender::Player(_)) = who {
            brain.hostility.remember(attacker, true);
        }
    }

    /// Contact already transferred momentum. Shock uses the full wound, but a
    /// thrown object provokes only when it actually lowered the victim's HP.
    pub(crate) fn apply_impact(
        self,
        (obj, species): (&Object, &Species),
        hp: &mut Health,
        brain: &mut Brain,
    ) -> (Option<FatalHit>, bool) {
        let before = hp.0;
        let death = self.hurt(obj, hp, Some(species));
        brain.direct_hit(self.amount / obj.full_health(), Vec2::ZERO);
        (death, hp.0 < before)
    }

    pub(crate) fn number(self, target: Entity, center: Vec2, time: f64) -> CombatNumber {
        CombatNumber {
            kind: if self.delivery == Delivery::Tick {
                NumberKind::Periodic
            } else {
                NumberKind::Creature {
                    target,
                    critical: self.critical,
                    sneak: self.sneak,
                }
            },
            center,
            amount: self.amount,
            time,
        }
    }

    #[cfg(feature = "client")]
    pub(crate) fn burst(
        self,
        (source, center, size): (Entity, Vec2, Vec2),
        (contact, direction): (Vec2, Vec2),
        death: Option<FatalHit>,
    ) -> crate::creature::Burst {
        crate::creature::Burst {
            source,
            center,
            size,
            contact,
            direction,
            wound: crate::creature::WoundFx {
                kind: self.kind,
                amount: self.amount,
                boosted: self.critical || self.sneak,
            },
            periodic: self.delivery != Delivery::Impact,
            death: death.map(|hit| hit.cause),
        }
    }

    fn hurt(self, obj: &Object, hp: &mut Health, species: Option<&Species>) -> Option<FatalHit> {
        // Wave spawns never leave a recoverable body, irrespective of the
        // source of damage or which side of a doorway the victim is on.
        let body_hp = species
            .filter(|s| s.stats.corpse && !obj.in_wave())
            .map(|_| obj.full_health());
        let death = FatalHit::wound(hp, self.amount, self.kind, body_hp, self.disintegrate)?;
        // UnitBossEncl.die overrides the result after Unit.damage rolls
        // disintegration. A box or stomp reaches the same override.
        if species.is_some_and(|s| s.stats.rig == crate::creature::Rig::Bossencl) {
            return Some(FatalHit::without_body(Death::Magic));
        }
        Some(death)
    }
}

#[test]
#[ignore = "requires the compiled boss challenge"]
fn enclave_pilots_disintegrate_on_physical_and_weapon_kills() {
    let (world, ..) = super::mortal_target();
    let obj = &super::challenge_actor("bossencl3");
    let attack = Attack::against(
        (obj, 10.),
        2,
        HitEffects::plain(),
        world.resource(),
        world.resource(),
    )
    .unwrap();
    let hit = Wound::physical(2, 5., Defense::new(5., 0., false));
    let mut hp = Health(10.);
    assert!(hit.hurt(obj, &mut hp, attack.species).is_none());
    assert_eq!(hp.0, 5.);

    let mut weapon_hp = hp;
    let impact = hit.hurt(obj, &mut hp, attack.species);
    let (weapon, _) = attack.apply(
        Victim {
            health: &mut weapon_hp,
            brain: None,
            mount: None,
            remains: None,
            training: None,
        },
        hit,
        default(),
        (Vec2::ZERO, Vec2::ZERO, Vec2::ZERO),
    );
    for death in [impact, weapon] {
        let death = death.unwrap();
        assert_eq!(death.cause, Death::Magic);
        assert!(
            death
                .on_death(
                    (Vec2::ZERO, Vec2::ZERO),
                    (obj, attack.species.unwrap()),
                    &mut Brain::default(),
                    (world.resource(), world.resource()),
                    |_, _, _| {},
                )
                .is_none()
        );
    }
    assert!(!hp.alive() && !weapon_hp.alive());
    assert!(hit.hurt(obj, &mut hp, attack.species).is_none());
}

#[test]
fn armor_blocks_directional_retaliation_but_remembers_the_player() {
    let blocked = Wound::physical(2, 5., Defense::new(5., 12., false));
    let hurt = Wound::physical(2, 5., Defense::new(5., 2., false));
    let actor = Offender::Resident(0, 0);
    for who in [None, Some(Offender::Player(PlayerId::HOST)), Some(actor)] {
        let mut brain = Brain::default();
        blocked.register_threat(&mut brain, who, Vec2::ZERO, Vec2::X);
        assert_eq!(
            brain.hostility.player(PlayerId::HOST),
            who == Some(Offender::Player(PlayerId::HOST))
        );
        assert!(!brain.hostility.hostile_to(actor));
        hurt.register_threat(&mut brain, who, Vec2::ZERO, Vec2::X);
        assert_eq!(brain.hostility.hostile_to(actor), who == Some(actor));
        assert_eq!(
            brain.hostility.player(PlayerId::HOST),
            who == Some(Offender::Player(PlayerId::HOST))
        );
        assert!(!brain.tracks_player());
    }
}

#[test]
fn blocked_contacts_still_provoke_but_only_direct_impacts_strike_metal() {
    let mut hit = Wound::physical(2, 5., Defense::new(5., 12., false));
    assert_eq!(Wound::penetration(Some(hit)), (12., 0.));
    assert_eq!(Wound::penetration(None), (0., 0.));
    let mut effects = HitEffects::plain();
    let slime = Offender::Resident(0, 0);
    for (source, provokes, impact) in [
        (Periodic::Discharge, true, true),
        (Periodic::CreatureBlast(1), true, true),
        (Periodic::PlayerCloud, true, false),
        (Periodic::SlimeContact(slime), true, false),
        (Periodic::SlimeBurn(slime), false, false),
        (Periodic::Environment, false, false),
    ] {
        effects.periodic = Some(source);
        hit.delivery = effects.delivery();
        assert_eq!(hit.provokes(), provokes);
        assert_eq!(effects.material_impact(), impact);
        assert_eq!(hit.absorbed_impact(), impact);
        let number = hit.number(Entity::PLACEHOLDER, Vec2::ZERO, 0.);
        assert_eq!(number.kind == NumberKind::Periodic, !provokes);
    }
}

#[test]
#[ignore = "requires compiled turret data"]
fn sneak_attack_accepts_a_patrolling_turret_without_a_creature_brain() {
    let (world, _, _, _) = super::mortal_target();
    let obj = &LIBRARIES["random_plant"].encounters["turret1"];
    let creatures = world.resource::<CreatureData>();
    let data = world.resource::<PipData>();
    let stats = Vitals::new(data.physiology);
    let mut mount = Turret::mounted(obj, &creatures.turrets["turret1"], "", obj.hp);
    let mut effects = HitEffects::plain();
    effects.sneak = 1.;
    let attack = Attack::against((obj, obj.hp), 0, effects, data, creatures).unwrap();
    let hit = attack
        .roll((100., Vec2::X), None, Some(&mut mount), Some(&stats))
        .unwrap();
    assert!(hit.sneak);
    assert_eq!(hit.amount, hit.defense.amount * 2.);
}

#[test]
#[ignore = "requires compiled creatures and their faction data"]
fn a_corpse_loses_friendly_fire_protection_from_blasts_and_clouds() {
    let (world, _, _, _) = super::mortal_target();
    let obj = &world.resource::<Room>().objects[0];
    let species = world.resource::<CreatureData>();
    let source = species.entries[&obj.id].stats.faction_for(obj);
    let data = world.resource::<PipData>();
    for periodic in [
        Periodic::CreatureBlast(source),
        Periodic::CreatureCloud(source),
    ] {
        let mut effects = HitEffects::plain();
        effects.periodic = Some(periodic);
        for (hp, scale) in [(1., 0.25), (0., 1.)] {
            let attack = Attack::against((obj, hp), 4, effects, data, species).unwrap();
            assert_eq!(attack.faction_scale(), scale);
        }
    }
}

impl CombatNumber {
    pub(crate) fn status(target: Entity, key: &'static str, center: Vec2, time: f64) -> Self {
        Self {
            kind: NumberKind::Status(target, key),
            center,
            amount: 0.,
            time,
        }
    }
}

impl crate::creature::Penetration<'_> {
    // A piercing shot must know the actual wound to spend the rest of
    // this segment. Attack::roll wears armor and absorbs shields, so pass
    // that same result on to the ordinary delivery and death handlers.
    pub(crate) fn through(
        self,
        room: &Room,
        (index, hp): (usize, f32),
        brain: Option<&mut Brain>,
        mount: Option<&mut Turret>,
        hit: &mut crate::creature::ResidentRound,
    ) -> f32 {
        let Some(effects) = hit.effects.for_unit(room, self.data, hit.kind) else {
            return 0.;
        };
        let obj = &room.objects[index];
        let Some(attack) = Attack::against((obj, hp), hit.kind, effects, self.data, self.actors)
        else {
            return 0.;
        };
        hit.wound = attack.roll((hit.damage, hit.direction), brain, mount, Some(self.stats));
        let (armor, amount) = Wound::penetration(hit.wound);
        ranged::remaining(self.power, self.pierce, armor, amount, obj.full_health())
    }

    pub(crate) fn through_charge(
        self,
        room: &Room,
        charge: &toss::Toss,
        hit: &crate::creature::ResidentRound,
    ) -> f32 {
        if room.unit_immunity(self.data, hit.kind) || !charge.vulnerable(hit.kind) {
            return 0.;
        }
        self.charge_remainder(charge, hit.damage)
    }

    pub(in crate::play) fn charge_remainder(self, charge: &toss::Toss, damage: f32) -> f32 {
        ranged::remaining(
            self.power,
            self.pierce,
            0.,
            damage,
            charge.charge_hp(self.data, self.catalog),
        )
    }
}

impl<'a> Attack<'a> {
    pub(in crate::play) fn against(
        (obj, hp): (&'a Object, f32),
        kind: u8,
        effects: HitEffects,
        data: &'a PipData,
        creatures: &'a CreatureData,
    ) -> Option<Self> {
        if hp <= 0. && (effects.body_contact() || kind == 7) {
            return None;
        }
        Some(Self {
            obj,
            hp,
            data,
            species: creatures.entries.get(&obj.id),
            fixture: if obj.is_turret() {
                creatures.turrets.get(&obj.id)
            } else {
                None
            },
            profile: data.targets.get(obj.combat_profile()),
            effects,
            kind,
        })
    }

    fn traits(&self) -> &[String] {
        self.profile
            .map_or(&[][..], |profile| profile.traits.as_slice())
    }

    pub(in crate::play) fn faction_scale(&self) -> f32 {
        let obj = self.obj;
        // Unit.die clears the faction. In the active room only ECS health
        // reflects the death, even if the room's saved object is still alive.
        if self.hp <= 0. {
            return 1.;
        }
        let source = match self.effects.periodic {
            Some(Periodic::CreatureBlast(source)) => source,
            // Clouds get the same friendly-fire reduction on living units,
            // without the special blast immunity of some machines.
            Some(Periodic::CreatureCloud(source)) => {
                return self.species.map_or(1., |s| {
                    burst::blast_multiplier(source, s.stats.faction_for(obj), None)
                });
            }
            _ => return 1.,
        };
        let target = match obj.kind {
            Kind::Mine => Some(obj.mine_faction()),
            _ if obj.is_turret() => obj.turret_faction(),
            _ => obj
                .device
                .as_ref()
                .map(|device| device.faction)
                .or_else(|| self.species.map(|s| s.stats.faction_for(obj))),
        };
        target.map_or(1., |target| {
            burst::blast_multiplier(source, target, self.species.map(|s| s.stats.rig))
        })
    }

    // Reject immune factions and repeated body contact before rolling defense.
    pub(in crate::play) fn strength(&self, raw: f32, brain: Option<&mut Brain>) -> Option<f32> {
        let scale = self.faction_scale();
        if scale == 0. || self.effects.body_contact() && brain.is_some_and(|b| !b.try_ram()) {
            return None;
        }
        Some(raw * scale)
    }

    /// Immunity short-circuits before armor. A fully absorbed hit still
    /// wears protection and refreshes the on-screen target indicator.
    pub(in crate::play) fn roll(
        &self,
        (mut amount, direction): (f32, Vec2),
        mut brain: Option<&mut Brain>,
        mut mount: Option<&mut Turret>,
        stats: Option<&Vitals>,
    ) -> Option<Wound> {
        let obj = self.obj;
        let hp = self.hp;
        let kind = self.kind;
        let effects = self.effects;
        if obj.kind == Kind::Mine && kind == 7 || brain.as_deref().is_some_and(Brain::collapsing) {
            return None;
        }
        // Console executions bypass resistance but still run actor-specific
        // collapse, corpse, XP, loot and quest handling exactly once.
        #[cfg(feature = "client")]
        if matches!(effects.periodic, Some(Periodic::Execute)) {
            return Some(Wound::physical(kind, hp, Defense::new(hp, 0., false)));
        }
        if let Some(spec) = self.fixture {
            amount = spec.damage_taken(amount, kind);
            if amount == 0. {
                return None;
            }
        }
        if let Some(s) = self.species {
            amount = s.stats.incoming_damage(obj, brain.as_deref(), amount, kind);
        }
        if let Some(resistance) = self.profile.and_then(|p| p.mechanism.as_ref()) {
            amount *= resistance.multiplier(kind);
            if amount == 0. {
                return None;
            }
        }
        if effects.periodic.is_none() {
            amount = crate::creature::damage_roll(amount);
            if let Some(stats) = stats {
                amount *= effects.species_multiplier(stats, self.traits());
            }
        }
        if kind == 9
            && (brain.as_deref().is_some_and(Brain::airborne)
                || mount.as_deref().is_some_and(Turret::airborne))
        {
            amount *= 0.5;
        }
        let before_armor = amount;
        let delivery = effects.delivery();
        let direct = delivery != Delivery::Tick;
        let defense = if amount <= 0. {
            Defense::new(0., 0., false)
        } else if let (Some(species), Some(brain)) = (self.species, &mut brain) {
            brain.defend(
                &species.stats,
                amount,
                effects.armor,
                kind,
                effects.penetration,
                !direct,
            )
        } else if direct && let (Some(spec), Some(mount)) = (self.fixture, mount.as_deref_mut()) {
            mount.defend(
                spec,
                amount,
                kind,
                direction,
                effects.armor,
                effects.penetration,
            )
        } else if direct
            && (self.species.is_some()
                || (obj.kind == Kind::Training || obj.is_turret() || obj.mechanical_trap())
                    && matches!(kind, 0..=6 | 9..=11 | 14 | 18))
        {
            let rating = self.species.map_or_else(
                || obj.passive_skin(),
                |s| {
                    s.stats
                        .protection(kind, true, obj.encounter_level(), obj.hero_type())
                },
            );
            Defense::new(
                amount,
                (rating * effects.armor - effects.penetration).max(0.),
                false,
            )
        } else {
            Defense::new(amount, 0., false)
        };
        let bonus = effects.critical.roll();
        amount = defense.amount * bonus.unwrap_or(1.);
        // Unit.damage compares the actual target, even in combat with another unit.
        let sneak = effects.sneak > 0.
            && !self
                .species
                .is_some_and(|s| s.stats.slime || s.stats.rig == crate::creature::Rig::Necros)
            && (brain.is_some_and(|b| b.tracked_player() != Some(effects.owner))
                || mount.is_some_and(|t| t.tracked_player() != Some(effects.owner)))
            && fastrand::f32() < effects.sneak;
        if sneak {
            amount *= 2.;
        }
        // Unit.damage rolls disintegration after the critical and sneak bonuses.
        let disintegrate = effects.disintegrate > 0.
            && matches!(kind, 5 | 6)
            && hp <= amount * 10.
            && fastrand::f32() < effects.disintegrate;
        if disintegrate {
            amount *= 12.;
        }
        Some(Wound {
            kind,
            delivery,
            before_armor,
            defense,
            amount,
            critical: bonus.is_some(),
            sneak,
            disintegrate,
        })
    }

    pub(in crate::play) fn living(&self) -> bool {
        self.hp > 0. && !self.obj.mechanical_trap()
    }

    pub(in crate::play) fn threat(
        &self,
        hit: Wound,
        (index, at): (usize, Vec2),
        source: Option<(Offender, Group)>,
        brain: Option<&Brain>,
    ) -> Threat {
        if !self.living() {
            return Threat::default();
        }
        let incident = Provocation::new(index, self.obj, at, source);
        let who = incident.map(|h| h.who);
        let alert = hit.alerts(self.effects, who, brain);
        let search_player = alert && hit.amount > 0. && matches!(who, Some(Offender::Player(_)));
        Threat {
            alert,
            search_player,
            incident,
        }
    }

    // Apply a rolled weapon wound once, whether the room owns ECS entities
    // or sleeping bodies. Remains can ignite and move but cannot fight back.
    pub(in crate::play) fn apply(
        &self,
        victim: Victim,
        hit: Wound,
        threat: Threat,
        (center, direction, impulse): (Vec2, Vec2, Vec2),
    ) -> (Option<FatalHit>, Option<&'static str>) {
        let Victim {
            health: hp,
            brain,
            mount,
            remains,
            training,
        } = victim;
        // Mines keep their casings until the fuse step. Traps never bleed
        // or leave corpses.
        if self.obj.mechanical_trap() {
            hp.hurt(hit.amount);
            return (None, None);
        }
        if self.obj.kind == Kind::Training {
            // Training targets recover from lethal hits without clearing statuses.
            hp.hurt(hit.amount);
            if !hp.alive() {
                hp.0 = self.obj.full_health();
            }
            let label = training
                .filter(|_| hit.amount > 0.)
                .and_then(|status| self.effects.apply_status(status, None, self.data, false));
            return (None, label);
        }
        if self.obj.is_turret() {
            return self.hit_turret(hp, hit, mount, threat.offender(), impulse);
        }
        let postmortem = remains.is_some();
        let death = match remains {
            Some(body) => body
                .hit(
                    hit.amount,
                    hit.kind,
                    self.obj.full_health(),
                    hit.disintegrate,
                )
                .map(FatalHit::without_body),
            None => hit.hurt(self.obj, hp, self.species),
        };
        let Some(brain) = brain else {
            return (death, None);
        };
        let effects = self.effects;
        let alive = hp.alive();
        // A physical kill carries its effects into the new body.
        if !alive && death.is_none_or(|d| d.cause == Death::Physical) {
            self.apply_ailments(brain, hit.amount);
        }
        if postmortem {
            brain.direct_hit(0., self.knockback(impulse));
            return (death, None);
        }
        if hit.amount > 0. {
            brain.reward_owner = effects.owner;
        }
        if !alive {
            brain.killed_by_rival = effects.by_rival();
        }
        let living = self.species.filter(|_| alive);
        let mut label = living
            .and_then(|s| self.react(hit, brain, &s.stats))
            .or((alive && hit.defense.broken).then_some("gui/abr"));
        let impulse = self.knockback(impulse);
        if let Some(s) = living
            && effects.stun > 0
            && !s.stats.robot
            && !s.stats.mechanism
            && (effects.stun_chance >= 1. || fastrand::f32() < effects.stun_chance)
            && fastrand::f32() < hit.amount / self.obj.full_health()
        {
            brain.stun(effects.stun);
            if effects.incendiary.is_none() {
                label = Some("gui/stun");
            }
        }
        if effects.direct() {
            brain.direct_hit(hit.amount / self.obj.full_health(), impulse);
        }
        if alive && threat.alert {
            hit.register_threat(brain, threat.offender(), center, direction);
        }
        (death, label)
    }

    fn robot(&self) -> bool {
        self.species.map_or_else(
            || self.traits().iter().any(|t| t == "damRobot"),
            |s| s.stats.robot,
        )
    }

    fn shorts(&self, amount: f32) -> bool {
        matches!(self.kind, 8 | 9)
            && amount > 0.
            && self.robot()
            && fastrand::f32() < amount / self.obj.full_health()
    }

    fn hit_turret(
        &self,
        hp: &mut Health,
        hit: Wound,
        mount: Option<&mut Turret>,
        offender: Option<Offender>,
        impulse: Vec2,
    ) -> (Option<FatalHit>, Option<&'static str>) {
        let obj = self.obj;
        let death = hit.hurt(obj, hp, self.species);
        let Some(mount) = mount else {
            return (death, None);
        };
        mount.death = death.map(|hit| hit.cause);
        if obj.severed() {
            return (death, None);
        }
        if hit.amount > 0.
            && let Some(who) = offender
            && !matches!(who, Offender::Player(_))
        {
            mount.attacked_by(who);
        }
        // UnitTurret.alarma leaves the armored frontal mount in its own
        // patrol state. Other powered mounts scan even on a deflection.
        if hit.absorbed_impact() && self.fixture.is_some_and(|spec| spec.body != 3) {
            mount.hit_alarm = true;
        }
        if hit.provokes() {
            if self.effects.credits_player() {
                mount.provoke_player(self.effects.owner);
            }
            mount.expose(200.);
        }
        if self.effects.direct()
            && impulse != Vec2::ZERO
            && let Some(spec) = self.fixture
        {
            mount.impulse(impulse, spec, obj);
        }
        if hp.alive() && self.shorts(hit.amount) {
            mount.short_circuit();
            return (death, Some("gui/kz"));
        }
        (death, None)
    }

    // Unit.damage has one status label per hit. Update the actor even when
    // it has no screen entity. Only the caller decides where to draw it.
    fn apply_ailments(&self, brain: &mut Brain, amount: f32) -> Option<&'static str> {
        let stats = &self.species?.stats;
        let effects = self.effects;
        if amount <= 0. && !effects.body_contact() {
            return None;
        }
        if effects.direct() && amount > 0. && stats.bleed > 0.1 && effects.bleed > 0. {
            brain.ailments.bleed(effects.bleed, effects.ailment_owner());
        }
        effects.apply_status(
            &mut brain.ailments,
            Some((stats, self.obj.hero_type())),
            self.data,
            amount <= 0.,
        )
    }

    fn knockback(&self, impulse: Vec2) -> Vec2 {
        match self.species {
            Some(s) if impulse != Vec2::ZERO => {
                impulse * s.stats.knockback(0.8 + fastrand::f32() * 0.4)
            }
            _ => impulse,
        }
    }

    fn react(&self, hit: Wound, brain: &mut Brain, stats: &Stats) -> Option<&'static str> {
        let effects = self.effects;
        let amount = hit.amount;
        if !effects.direct()
            || effects.by_rival()
            || effects.companion.is_some()
            || effects.resident_attacker.is_some()
        {
            brain.exclude_periodic_loss(amount);
        }
        // No loss for the health observer to see, or the loss is
        // from an uncredited hit. Neither supplies a player lock.
        if hit.absorbed_impact() {
            brain.notice_blocked_hit(stats);
        } else if amount > 0.
            && effects.direct()
            && !effects.credits_player()
            && !matches!(effects.periodic, Some(Periodic::CreatureCloud(_)))
            && brain.rival.is_none()
        {
            brain.hit_alarm = true;
        }
        let mut label = None;
        if self.shorts(amount) {
            brain.short_circuit();
            label = Some("gui/kz");
        }
        if self.kind == 4
            && (amount > 0. || effects.body_contact())
            && !stats.robot
            && stats.susceptible_to_disruption()
            && fastrand::f32() < amount / self.obj.full_health()
        {
            brain.ailments.concuss(self.data);
            label = Some("eff/contusion");
        }
        self.apply_ailments(brain, amount).or(label)
    }
}
