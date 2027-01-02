//! UnitPlayer.control distinguishes a released command from a held recall.
//! UnitPet.goto suspends target acquisition while flying to a point.
use super::*;
use crate::{
    creature::{Brain, CreatureData, Group, Intangible, Turret},
    pip_data::RangedSpec,
};

#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub(super) enum Order {
    #[default]
    Follow,
    Attack(Entity),
    Automatic(Entity),
    Go {
        center: Vec2,
        recall: bool,
    },
}

#[derive(Default, Clone)]
pub(super) struct Button {
    frames: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Signal {
    Point,
    Recall,
}

impl Button {
    fn step(&mut self, held: bool, pressed: bool, released: bool, frames: f32) -> Option<Signal> {
        // k_pet counts source frames, including the first. Fire once on
        // the 21st and swallow the corresponding release.
        const RECALL: f32 = 21.;
        if pressed {
            self.frames = 0.;
        }
        let prior = self.frames;
        if held {
            self.frames = (prior + frames).min(RECALL);
            (prior < RECALL && self.frames >= RECALL).then_some(Signal::Recall)
        } else {
            self.frames = 0.;
            (released && (pressed || prior > 0.) && prior < RECALL).then_some(Signal::Point)
        }
    }
}

impl Order {
    pub fn target(self) -> Option<Entity> {
        if let Self::Attack(entity) | Self::Automatic(entity) = self {
            Some(entity)
        } else {
            None
        }
    }

    pub fn destination(self) -> Option<Vec2> {
        if let Self::Go { center, .. } = self {
            Some(center)
        } else {
            None
        }
    }

    pub fn recalling(self) -> bool {
        matches!(self, Self::Go { recall: true, .. })
    }
}

type Candidate<'a> = (
    Entity,
    &'a Prop,
    (&'a Position, Option<&'a LowProfile>),
    Option<&'a Rotation>,
    &'a Health,
    Option<&'a Turret>,
);

/// Keep the actual damage box through acquisition, aim and the moon's sweep.
/// A crouch shifts its center without lifting the feet. A loose dummy rotates
/// around its center, including on ticks where it has no linear velocity.
#[derive(Clone, Copy)]
pub(super) struct Target {
    pub(super) entity: Entity,
    index: usize,
    pub(super) center: Vec2,
    size: Vec2,
    rotation: Option<Rotation>,
}

impl Target {
    pub(super) fn feet(self) -> Vec2 {
        let height = crate::physics::rotated_size(self.size, self.rotation.as_ref()).y;
        self.center - Vec2::Y * (height * 0.5)
    }

    fn crossing(self, from: Vec2, body: &Shield) -> Option<f32> {
        let local = |v| self.rotation.map_or(v, |angle| angle.inverse() * v);
        entry_fraction(
            local(from - self.center),
            local(body.center - from),
            body.half + self.size * 0.5,
        )
    }
}

fn opponent(room: &Room, (entity, prop, pose, rotation, hp, _): Candidate) -> Option<Target> {
    let obj = &room.objects[prop.0];
    // The practice target is neutral but accepts an explicit attack order.
    if !obj.enabled
        || obj.broken
        || (obj.kind != Kind::Training && !Group::Companions.rival(Group::of(obj)?))
    {
        return None;
    }
    let (center, size) = obj.impact_bounds(pose, Some(hp), None)?;
    Some(Target {
        entity,
        index: prop.0,
        center,
        size,
        rotation: rotation.copied(),
    })
}

pub(super) struct Owner<'a> {
    pub id: PlayerId,
    pub actor: &'a Player,
    pub sight: &'a vision::Vision,
    pub senses: Option<&'a crate::creature::Senses>,
    pub pet: Entity,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Orders<'w, 's> {
    targets: Query<'w, 's, Candidate<'static>, Without<Intangible>>,
    velocities: Query<'w, 's, &'static LinearVelocity>,
    brains: Query<'w, 's, &'static mut Brain>,
    creatures: Res<'w, CreatureData>,
    story: Res<'w, StoryState>,
}

impl Orders<'_, '_> {
    fn neutral(&self, owner: &Owner, entity: Entity, turret: Option<&Turret>) -> bool {
        let Some(senses) = owner.senses else {
            return false;
        };
        let hostility = turret
            .map(|t| &t.hostility)
            .or_else(|| self.brains.get(entity).ok().map(|b| &b.hostility));
        senses.pacifies(hostility.is_some_and(|h| {
            h.player(owner.id) || h.hostile_to(crate::creature::Offender::Companion(owner.pet))
        }))
    }

    pub fn target(
        &self,
        room: &Room,
        owner: &Owner,
        body: &Shield,
        order: Order,
    ) -> Option<Target> {
        let candidate = self.targets.get(order.target()?).ok()?;
        let target = opponent(room, candidate)?;
        if matches!(order, Order::Automatic(_))
            && !room.objects[target.index].is_boss()
            && self.neutral(owner, candidate.0, candidate.5)
        {
            return None;
        }
        if self
            .brains
            .get(target.entity)
            .is_ok_and(|b| !b.visible_for_targeting())
        {
            return None;
        }
        tracks(room, owner.actor, owner.sight, body, target.center).then_some(target)
    }

    /// Test the whole path of the circular blade in the target's local
    /// frame. The centre can cross a thin target in one source frame.
    pub fn ram(
        &mut self,
        room: &Room,
        target: Target,
        body: &Shield,
        from: Vec2,
        velocity: &mut Vec2,
    ) -> Option<(Entity, Vec2, Vec2)> {
        let t = target.crossing(from, body)?;
        let entity = target.entity;
        let obj = &room.objects[target.index];
        let mut brain = self.brains.get_mut(entity).ok();
        if let Some(brain) = brain.as_mut()
            && !brain.try_ram()
        {
            return None;
        }
        // Unit.udarUnit exchanges momentum before the next recovery
        // step. Moon has mass 6, zero rebound and no ranged weapon.
        const MASS: f32 = 6. / 50.;
        let (mass, other) = if let Ok(speed) = self.velocities.get(entity) {
            (obj.mass, speed.0 / SPEED_UNIT)
        } else if let Some(species) = self.creatures.entries.get(&obj.id)
            && let Some(brain) = brain
        {
            (species.stats.mass / 50., brain.velocity() / SPEED_UNIT)
        } else {
            // An anchored target cannot recoil.
            *velocity = Vec2::ZERO;
            return Some((entity, from.lerp(body.center, t), Vec2::ZERO));
        };
        let relative = (*velocity - other) * (MASS / (mass + MASS));
        *velocity = other + relative;
        // The target's normal hit path applies inverse mass and knockback.
        Some((entity, from.lerp(body.center, t), relative * (2. * mass)))
    }

    pub fn command(
        &self,
        room: &Room,
        button: &mut Button,
        owner: &Owner,
        (input, pointer, selected): (&Controls, &Pointer, Option<Entity>),
        body: &Shield,
        step: f32,
    ) -> Option<Order> {
        use Action::Pet;
        if self
            .story
            .for_actor(owner.id)
            .is_some_and(StoryState::input_blocked)
        {
            *button = Button::default();
            return None;
        }
        let signal = button.step(
            input.held(Pet),
            input.pressed(Pet),
            input.released(Pet),
            step,
        )?;
        let recall = signal == Signal::Recall;
        if !recall
            && let Some(e) = selected
            && self.targets.get(e).is_ok_and(|(_, prop, ..)| {
                let obj = &room.objects[prop.0];
                obj.kind == Kind::Creature || obj.kind == Kind::Training || obj.is_turret()
            })
        {
            // A rejected attack never turns into a movement order.
            let order = Order::Attack(e);
            return self.target(room, owner, body, order).map(|_| order);
        }
        let point = if recall {
            owner.actor.feet + Vec2::Y
        } else {
            pointer.0?
        };
        (room.base || owner.sight.can_direct_pet(point)).then_some(Order::Go {
            // goto stores a foot position 20 source pixels below the cursor.
            center: point + Vec2::Y * (body.half.y - 20. / TILE),
            recall,
        })
    }

    // UnitPet.findCel compares the nominal damage against marmor + skin.
    // Armor coverage, random damage and directional shields are hit-time
    // checks. An explicit UnitPet.atk order bypasses this estimate.
    fn can_engage(
        &self,
        room: &Room,
        owner: &Owner,
        target: Target,
        turret: Option<&Turret>,
        round: Option<&RangedSpec>,
    ) -> bool {
        let obj = &room.objects[target.index];
        // UnitPet.findCel skips doop actors. An explicit attack order
        // goes through UnitPet.atk and can keep striking a practice target.
        let brain = self.brains.get(target.entity).ok();
        if obj.kind == Kind::Training
            || !obj.is_boss() && self.neutral(owner, target.entity, turret)
            || brain.is_some_and(|b| !b.visible_for_targeting())
        {
            return false;
        }
        let data = &self.creatures;
        let (shot, damage, rating) = if let Some(mount) = turret {
            let Some(spec) = data.turrets.get(&obj.id) else {
                return true;
            };
            if spec.body == 5 {
                return false;
            }
            let Some(shot) = round else { return true };
            let (level, _) = mount.armor_state();
            (
                shot,
                spec.damage_taken(shot.damage, shot.kind),
                spec.magic_armor * (1. + level * 0.1),
            )
        } else {
            let Some(species) = data.entries.get(&obj.id) else {
                return true;
            };
            let stats = &species.stats;
            if !stats.tracks_targets() {
                return false;
            }
            let Some(shot) = round else { return true };
            let damage = stats.incoming_damage(obj, brain, shot.damage, shot.kind);
            let level = brain.map_or_else(|| obj.encounter_level(), Brain::combat_level);
            let skin = stats.scaled_skin(level, obj.hero_type());
            let plate = if brain.is_none_or(|b| b.armor_health().is_some()) {
                stats.magic_armor * stats.armor_scale(level)
            } else {
                0.
            };
            (shot, damage, plate + skin)
        };
        damage >= rating + 1. - shot.penetration
    }

    pub fn scan(
        &self,
        room: &Room,
        owner: &Owner,
        body: &Shield,
        current: Option<Target>,
        kind: pet::Kind,
        damage: f32,
    ) -> Option<Target> {
        // Keep a commanded target until disabled, allied, dead or occluded.
        // Range, water and turret deployment only affect autonomous search.
        if current.is_some() {
            return current;
        }
        // UnitPlayer.controlOff prevents new autonomous targets while
        // retaining an existing, visible opponent.
        if self.story.controls(owner.id) {
            return None;
        }
        let round = attack::Weapon::round(kind, damage);
        let feet = body.center - Vec2::Y * body.half.y;
        self.targets
            .iter()
            .filter_map(|candidate @ (.., turret)| {
                let target = opponent(room, candidate)?;
                let obj = &room.objects[target.index];
                let enemy_feet = target.feet();
                (turret.is_none_or(Turret::in_combat)
                    && !obj.actor.as_ref().is_some_and(|a| a.no_agro)
                    && enemy_feet.distance_squared(feet) <= (800. / TILE).powi(2)
                    && !room.wet(target.center + (target.center - enemy_feet) * 0.5)
                    && self.can_engage(room, owner, target, turret, round.as_ref())
                    && tracks(room, owner.actor, owner.sight, body, target.center))
                .then_some(target)
            })
            .min_by_key(|t| (t.index, t.entity))
    }
}

fn tracks(room: &Room, owner: &Player, sight: &vision::Vision, body: &Shield, point: Vec2) -> bool {
    // Shared sight permits pursuit. Firing and starting a blade dash
    // still require the companion's own unobstructed path.
    sees(room, body, point)
        || Group::Player.shares_sight_with(Group::Companions) && sight.observes(room, owner, point)
}

pub(super) fn sees(room: &Room, body: &Shield, at: Vec2) -> bool {
    let eye = body.center + Vec2::Y * (30. / TILE - body.half.y);
    room.line_open(eye, at)
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled creature tables"]
fn companion_aim_and_moon_sweep_follow_crouches_and_tipped_dummies() {
    let (mut world, _, entity, at) = strike::mortal_target();
    let mut room = world.resource_mut::<Room>();
    let obj = &mut room.objects[0];
    obj.enabled = true;
    obj.actor = None;
    obj.size = [1., 3.];
    let target = |room: &Room, low: Option<&LowProfile>, angle: Option<&Rotation>| {
        opponent(
            room,
            (
                entity,
                &Prop(0),
                (&Position(at), low),
                angle,
                &Health(1.),
                None,
            ),
        )
        .unwrap()
    };
    let crosses = |subject: Target, height: f32| {
        let line = at + Vec2::Y * height;
        let blade = Shield {
            owner: PlayerId::HOST,
            center: line + Vec2::X * 3.,
            half: Vec2::splat(19. / TILE),
            power: None,
        };
        subject.crossing(line - Vec2::X * 3., &blade).is_some()
    };
    let standing = target(&room, None, None);
    let crouched = target(&room, Some(&LowProfile(1.)), None);
    assert_eq!(standing.feet(), crouched.feet());
    assert_eq!(crouched.center, at - Vec2::Y);
    assert!(crosses(standing, 0.5) && !crosses(crouched, 0.5));
    assert!(crosses(crouched, -1.));

    room.objects[0].kind = Kind::Training;
    let angle = Rotation::radians(std::f32::consts::FRAC_PI_2);
    let tipped = target(&room, None, Some(&angle));
    assert_eq!(tipped.center, at);
    assert!(crosses(tipped, 0.) && !crosses(tipped, 1.25));
}

#[test]
fn pet_uses_the_owners_current_view_but_needs_a_clear_shot_of_its_own() {
    let mut room = crate::creature::tests::arena();
    room.sight.clear = true;
    let mut owner = Player::new(vec2(5., 1.));
    let mut vision = vision::Vision::default();
    vision.enter(&room, [0; 3], &owner);
    for y in 0..room.rows {
        room.tiles[(y * room.columns + 3) as usize].solid = true;
    }
    let shield = Shield {
        owner: PlayerId::HOST,
        center: vec2(1., 2.),
        half: Vec2::splat(19. / TILE),
        power: None,
    };
    let target = vec2(6., 2.);
    assert!(!sees(&room, &shield, target));
    assert!(tracks(&room, &owner, &vision, &shield, target));
    owner.feet.x = 1.;
    // The entire room is explored. A remembered tile is not a live report.
    assert!(vision.sees_unit(target));
    assert!(!tracks(&room, &owner, &vision, &shield, target));
    assert!(tracks(&room, &owner, &vision, &shield, vec2(2., 2.)));
}

#[test]
fn pet_recall_is_a_single_command_and_skips_release() {
    for hz in [30, 128] {
        let dt = REFERENCE_HZ / hz as f32;
        let mut key = Button::default();
        let fired: Vec<_> = (1..=hz)
            .filter_map(|i| key.step(true, i == 1, false, dt).map(|signal| (i, signal)))
            .collect();
        assert_eq!(fired, [((21. / dt).ceil() as i32, Signal::Recall)]);
        assert_eq!(key.step(false, false, true, dt), None);
        assert_eq!(key.step(false, true, true, dt), Some(Signal::Point));
        assert_eq!(key.step(true, true, false, dt), None);
        assert_eq!(key.step(false, false, true, dt), Some(Signal::Point));
        assert_eq!(key.step(false, false, true, dt), None);
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled creatures"]
fn companion_respects_socks_until_ordered_or_provoked() {
    let (mut world, _, enemy, at) = strike::mortal_target();
    world.init_resource::<StoryState>();
    let mut room = world.remove_resource::<Room>().unwrap();
    room.tiles.fill(default());
    room.objects[0].enabled = true;
    let owner = Owner {
        id: PlayerId::HOST,
        actor: &Player::new(at - Vec2::X),
        sight: &vision::Vision::default(),
        senses: Some(&crate::creature::Senses::with_socks()),
        pet: Entity::PLACEHOLDER,
    };
    let body = Shield {
        owner: PlayerId::HOST,
        center: at,
        half: Vec2::splat(0.4),
        power: None,
    };
    let mut state = bevy::ecs::system::SystemState::<Orders>::new(&mut world);
    let mut orders = state.get_mut(&mut world).unwrap();
    let aim = |orders: &Orders, order| orders.target(&room, &owner, &body, order).is_some();
    assert!(!aim(&orders, Order::Automatic(enemy)));
    assert!(aim(&orders, Order::Attack(enemy)));
    assert!(
        orders
            .scan(&room, &owner, &body, None, pet::Kind::Moon, 100.)
            .is_none()
    );
    orders
        .brains
        .get_mut(enemy)
        .unwrap()
        .provoke_player(PlayerId::HOST);
    assert!(aim(&orders, Order::Automatic(enemy)));
}
