//! Combat inside a scheduled room. Targets are snapshots in this room's
//! coordinates. There is deliberately no player entity or position here.
use super::*;

#[derive(Clone, Copy)]
pub(crate) struct ResidentMark {
    pub index: usize,
    pub generation: u32,
    pub center: Vec2,
    pub half: Vec2,
    pub group: Group,
    pub vx: f32,
}

impl ResidentMark {
    pub(crate) fn resident(self) -> Offender {
        Offender::Resident(self.index, self.generation)
    }
}

pub(super) enum Aim {
    Rival,
    Exit,
}

pub(crate) struct ResidentField<'a, 'w, 's> {
    pub key: crate::room::RoomKey,
    pub room: &'a Room,
    pub species: &'a CreatureData,
    pub pip: &'a PipData,
    pub catalog: &'a Catalog,
    pub art: Option<&'a crate::pulse::PulseData>,
    pub commands: &'a mut Commands<'w, 's>,
    pub sound: &'a mut dyn FnMut(Vec2, &str),
    pub toss: &'a mut dyn FnMut(crate::play::toss::Toss),
    pub marks: &'a [ResidentMark],
}

impl Brain {
    // Unit.actions follows control. Drive these timers from the room pulse,
    // even if a pursuit starts or ends before the next movement step.
    pub(crate) fn finish_resident_action(&mut self) {
        self.stun = self.stun.saturating_sub(1);
        self.finish_shock(true, false);
        self.contact_immunity = self.contact_immunity.saturating_sub(1);
    }

    /// One AI frame. A route to an exit supplies only a last known direction,
    /// never a lock on a target across the seam.
    pub(crate) fn resident_action(
        &mut self,
        index: usize,
        center: Vec2,
        field: &mut ResidentField,
    ) -> Option<(usize, ResidentRound)> {
        let obj = &field.room.objects[index];
        let species = field.species.entries.get(&obj.id)?;
        let stats = &species.stats;
        self.inactive.closing = false;
        let previous = self.inactive.local_target.take();
        self.notice_delay = self.notice_delay.saturating_sub(1);
        self.combat.tick_weapon();
        if self.stun != 0
            || self.shock != 0
            || self.thrown != 0
            || self.anchor.is_some()
            || self.field.is_some()
            || self.intangible()
            || self.collapsing()
            || stats.slime
            || obj
                .actor
                .as_ref()
                .is_some_and(|a| a.no_agro && !self.combat.alerted)
        {
            return None;
        }
        let group = Group::of(obj)?;
        self.allegiance = Some(group);
        self.shooter_id = Some(obj.offender(index));
        self.advance_look();
        let body = self.resident_body(field.room, center, obj.size.into(), Some(stats));
        if stats.floating_weapon {
            self.follow_grip(species, body.feet, 0.2);
        }
        let observer = body.observer(stats, self.look_direction(), self.level, self.notice_delay);
        let preferred = self.retaliation_step();
        let eligible = |m: &ResidentMark| {
            m.index != index && group.can_attack(m.group, self.hostility.hostile_to(m.resident()))
        };
        let marks = field.marks;
        let rival = observer
            .select(
                field.room,
                preferred,
                previous,
                None,
                |who| {
                    marks
                        .iter()
                        .find(|m| m.resident() == who)
                        .copied()
                        .filter(eligible)
                        .map(|m| ((), m))
                },
                marks.iter().copied().filter(eligible).map(|m| ((), m)),
            )
            .map(|(_, m)| m);
        let aim = if let Some(enemy) = rival {
            self.stop_following();
            self.inactive.local_target = Some(enemy.resident());
            self.target = enemy.center;
            Some(Aim::Rival)
        } else {
            self.following()
                .filter(|route| {
                    self.pursuing_player().is_some()
                        && field.room.line_open(observer.eye, route.exit)
                })
                .map(|route| {
                    self.target = route.exit;
                    Aim::Exit
                })
        };
        if aim.is_some() && self.target.x != center.x && !self.combat.climbing() {
            self.facing = (self.target.x - center.x).signum();
        }
        let aiming = aim.is_some();
        if self.resident_weapon(species, &body, index, aim, field) || !aiming {
            return None;
        }
        if let Some(shot) = species
            .projectiles
            .first()
            .filter(|w| !w.punch && w.speed > 0.)
        {
            if self.combat.recovery == 0 && (rival.is_some() || fastrand::f32() < 0.03) {
                self.combat.recovery = shot.delay.max(1);
                let dir = (self.target - observer.eye).normalize_or_zero();
                flight::Volley::primary(species, self.shooter())
                    .fixed_aim()
                    .launch(
                        &mut self.demask,
                        field.commands,
                        field.key,
                        observer.eye,
                        dir,
                        false,
                    );
                (field.sound)(observer.eye, &shot.sound);
            }
            return None;
        }
        let enemy = rival?;
        let delta = enemy.center - observer.center;
        let reach = body.size * 0.5 + enemy.half;
        if delta.abs().cmpgt(reach).any() {
            self.inactive.closing = !stats.fixed;
            return None;
        }
        if self.combat.recovery != 0 || !field.room.line_open(observer.center, enemy.center) {
            return None;
        }
        let (damage, kind) = self.body_attack(stats, obj.actor.as_ref(), field.pip);
        if damage <= 0. {
            return None;
        }
        self.combat.recovery = REFERENCE_HZ as u16;
        let effects = crate::play::HitEffects::plain().rival_contact(obj.offender(index));
        let force = self.contact_force(stats, Contact::Body, enemy.vx);
        self.after_body_contact(stats.rig);
        Some((
            enemy.index,
            ResidentRound {
                wound: None,
                damage: damage * force,
                kind,
                effects,
                direction: delta.normalize_or_zero(),
                knock: 0.,
            },
        ))
    }
}

#[test]
#[cfg(feature = "client")]
#[ignore = "uses compiled creature and equipment tables"]
fn cached_rat_closes_and_bites_a_local_scorpion() {
    let game = crate::content::test_game();
    let (catalog, pip) = crate::content::inventory_tables();
    let region: crate::room::Region = game.decode("region").unwrap();
    let data = &crate::content::CREATURES;
    let mut room = super::tests::arena();
    let mut rat = region.encounters["molerat"].clone();
    rat.id = "rat".into();
    rat.enabled = true;
    rat.size = [1., 1.];
    rat.center = [1.5, 1.5];
    rat.actor.as_mut().unwrap().facing = 1;
    room.objects.push(rat);
    let obj = &room.objects[0];
    let mut pos = Position(obj.center.into());
    let (mut brain, mut resistance) = data.resident(&room, obj, &mut pos, Health(100.), false);
    brain.notice_delay = 0;
    let mut world = World::new();
    let mut field = ResidentField {
        key: [1, 0, 0],
        room: &room,
        species: data,
        pip,
        catalog,
        commands: &mut world.commands(),
        art: None,
        sound: &mut |_, _| {},
        toss: &mut |_| unreachable!(),
        marks: &[ResidentMark {
            generation: 0,
            index: 1,
            center: vec2(5., 1.5),
            half: Vec2::splat(0.5),
            group: data.entries["scorp1"].stats.group(),
            vx: 0.,
        }],
    };
    for _ in 0..120 {
        if let Some((target, hit)) = brain.resident_action(0, pos.0, &mut field) {
            assert_eq!(target, 1);
            assert!(pos.0.x >= 4. && hit.damage > 0.);
            return;
        }
        for _ in 0..4 {
            let step = brain.step_displaced(
                &room,
                obj,
                &mut pos,
                &mut resistance,
                field.key,
                0.25,
                data,
                &mut [],
            );
            assert!(step.exit.is_none());
        }
    }
    panic!("no contact from {:?}", pos.0);
}
