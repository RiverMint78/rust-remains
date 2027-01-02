//! Unit.damage and visualNumb. Accumulate hits at the first visible contact.
use crate::{
    options::{DamageDisplay, GameOptions},
    pip_data::PipData,
    play::{CombatNumber, NumberKind, PlayerId, RoomVisit},
    room::{Language, REFERENCE_HZ, TILE},
};
use bevy::prelude::*;

use crate::client::{PlayerView, UiFont};

const LIFETIME: f64 = 60.;
const GROUP_FRAMES: f64 = 10.;
const CRITICAL_SCALE: f32 = 1.6;

struct Number {
    entity: Entity,
    kind: NumberKind,
    origin: Vec2,
    offset: Vec2,
    total: f32,
    born: f64,
    last: f64,
    contact: f64,
}

#[derive(PartialEq, Eq)]
enum Victim {
    Player(PlayerId),
    Creature(Entity),
}

impl NumberKind {
    fn style(self) -> &'static str {
        match self {
            Self::Creature { sneak: false, .. } => "numb1",
            Self::Creature { sneak: true, .. } | Self::Player(_) | Self::PlayerCritical(_) => {
                "numb2"
            }
            Self::Periodic => "numb3",
            Self::PinkCloud => "numb11",
            Self::Potion | Self::Regeneration => "numb4",
            Self::Status(..) => "numb5",
            Self::MagicHealth => "numb6",
            Self::Radiation => "numb7",
            Self::Experience(_) => "numb8",
            Self::Miss(_) | Self::CreatureMiss(_) => "numb10",
        }
    }

    fn icon(self) -> Option<&'static str> {
        match self {
            Self::Potion | Self::Regeneration => Some("numb4_icon"),
            Self::MagicHealth => Some("numb6_icon"),
            Self::Radiation => Some("numb7_icon"),
            _ => None,
        }
    }

    // Unit.damage keeps timed damage ticks independent of the normal hit
    // counter. UnitPlayer.heal and UnitPet.heal also have their own emitters.
    fn visible(self, mode: DamageDisplay) -> bool {
        mode != DamageDisplay::Hidden
            || !(self.direct_damage()
                || matches!(
                    self,
                    Self::Miss(_) | Self::CreatureMiss(_) | Self::Status(..)
                ))
    }

    fn direct_damage(self) -> bool {
        matches!(
            self,
            Self::Creature { .. } | Self::Player(_) | Self::PlayerCritical(_)
        )
    }

    fn victim(self) -> Option<Victim> {
        match self {
            Self::Creature { target, .. } | Self::CreatureMiss(target) => {
                Some(Victim::Creature(target))
            }
            Self::Player(id) | Self::PlayerCritical(id) => Some(Victim::Player(id)),
            _ => None,
        }
    }

    fn raises_counter(self, mode: DamageDisplay) -> bool {
        matches!(self, Self::CreatureMiss(_))
            || (self.direct_damage() && mode == DamageDisplay::Individual)
    }

    fn critical(self) -> bool {
        matches!(
            self,
            Self::Creature { critical: true, .. } | Self::PlayerCritical(_)
        )
    }
}

impl Number {
    fn new(entity: Entity, hit: &CombatNumber, jitter: Vec2, offset: Vec2) -> Self {
        Self {
            entity,
            kind: hit.kind,
            origin: hit.center + jitter / TILE,
            offset,
            total: hit.amount,
            born: hit.time,
            last: hit.time,
            contact: hit.time,
        }
    }

    fn point(&self, now: f64) -> Vec2 {
        // An emitter rises one pixel on the first frame with 0.98 drag.
        // A merged hit renews the lifetime without restarting the rise.
        let age = ((now - self.born) * f64::from(REFERENCE_HZ)) as f32;
        let rise = (1. - 0.98_f32.powf(age)) / 0.02;
        self.origin + Vec2::Y * (rise / TILE)
    }

    // Damage and a later miss share the target's timer. A miss never
    // absorbs a subsequent hit. Stun messages have their own cooldown.
    fn groups(&self, hit: &CombatNumber) -> bool {
        use NumberKind::*;
        let age = (hit.time - self.contact) * f64::from(REFERENCE_HZ);
        match (self.kind, hit.kind) {
            (Creature { target: a, .. }, Creature { target: b, .. }) => {
                a == b && age <= GROUP_FRAMES
            }
            (Creature { target: a, .. } | CreatureMiss(a), CreatureMiss(b)) => {
                a == b && age < GROUP_FRAMES
            }
            (Status(a, _), Status(b, _)) => a == b && age < 45.,
            (Player(a) | PlayerCritical(a) | Miss(a), Miss(b)) => a == b && age < GROUP_FRAMES,
            (Player(a) | PlayerCritical(a), Player(b) | PlayerCritical(b)) => {
                a == b && age <= GROUP_FRAMES
            }
            _ => false,
        }
    }

    // A later critical can enlarge a label, but never changes the first
    // hit's frame (and therefore its normal or sneak color).
    fn accumulate(&mut self, hit: &CombatNumber, in_view: impl Fn(Vec2) -> bool) -> bool {
        // A moving target can keep a group alive after the first hit scrolls
        // away. Only a new visible hit can bring the total back on screen.
        if !in_view(self.point(hit.time)) && in_view(hit.center) {
            self.origin = hit.center;
            self.born = hit.time;
        }
        self.total += hit.amount;
        self.last = hit.time;
        self.contact = hit.time;
        if !hit.kind.critical() || self.kind.critical() {
            return false;
        }
        match &mut self.kind {
            NumberKind::Creature { critical, .. } => *critical = true,
            NumberKind::Player(id) => self.kind = NumberKind::PlayerCritical(*id),
            _ => return false,
        }
        true
    }
}

#[derive(Component, Default)]
pub(super) struct Labels {
    active: Vec<Number>,
    blocked: Vec<(Entity, f64)>,
}

impl Labels {
    // Unit.visDamDY resets each step. Individual hits and CreatureMiss
    // raise this victim's anchor; other particle bounds never do.
    fn hit_rise(&self, hit: &CombatNumber, mode: DamageDisplay) -> f32 {
        let Some(victim) = hit.kind.victim() else {
            return 0.;
        };
        let earlier = self
            .active
            .iter()
            .rev()
            .take_while(|n| n.born == hit.time)
            .filter(|n| n.kind.victim().as_ref() == Some(&victim) && n.kind.raises_counter(mode))
            .count();
        15. * (usize::from(hit.kind.raises_counter(mode)) + earlier) as f32
    }

    // Unit.damage restarts t_hitPart on full absorption. It does not
    // create a label, add damage, or renew the existing particle's life.
    fn suppressed(&mut self, hit: &CombatNumber, mode: DamageDisplay) -> bool {
        use NumberKind::*;
        if !hit.kind.visible(mode) {
            return true;
        }
        match hit.kind {
            CreatureMiss(target) if mode == DamageDisplay::Grouped => {
                self.blocked.iter().any(|&(id, when)| {
                    id == target && (hit.time - when) * f64::from(REFERENCE_HZ) < GROUP_FRAMES
                })
            }
            // A periodic tick has no hitPart and cannot extend a direct hit.
            Periodic | PinkCloud => hit.amount <= 0.5,
            kind if kind.direct_damage() && hit.amount <= 0.5 => {
                if mode == DamageDisplay::Grouped && hit.amount <= 0. {
                    if let Some(n) = self.active.iter_mut().rev().find(|n| n.groups(hit)) {
                        n.contact = hit.time;
                    } else if let Creature { target, .. } = hit.kind {
                        // A first, fully blocked hit also suppresses a miss.
                        self.blocked.push((target, hit.time));
                    }
                }
                true
            }
            _ => false,
        }
    }
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct View<'w> {
    visit: Res<'w, RoomVisit>,
    preferences: Res<'w, GameOptions>,
    clock: Res<'w, Time<Fixed>>,
    data: Res<'w, PipData>,
    art: Res<'w, crate::vector::Artwork>,
    font: Res<'w, UiFont>,
    language: Res<'w, Language>,
    menu: Res<'w, crate::pip::Menu>,
}

pub(super) fn draw(
    mut commands: Commands,
    mut hits: MessageReader<CombatNumber>,
    mut cameras: Query<(Entity, &Camera, &GlobalTransform, &PlayerView, &mut Labels)>,
    players: Query<&crate::play::vision::Vision>,
    view: View,
) {
    let hits = hits.read().collect::<smallvec::SmallVec<[_; 8]>>();
    for (entity, camera, tr, actors, mut labels) in &mut cameras {
        let sight = players.get(actors.owner).ok();
        let labels = &mut *labels;
        if view.visit.is_changed() {
            for number in labels.active.drain(..) {
                commands.entity(number.entity).despawn();
            }
            labels.blocked.clear();
        }
        let hz = f64::from(REFERENCE_HZ);
        let mode = view.preferences.damage;
        for &hit in &hits {
            if matches!(hit.kind, NumberKind::Experience(owner) if owner != actors.seat) {
                continue;
            }
            // Unit.udarBullet. A miss must not reveal a target to a player
            // who cannot see it, even when their teammate has line of sight.
            if matches!(hit.kind, NumberKind::CreatureMiss(_))
                && !sight.is_some_and(|sight| sight.sees_unit(hit.center))
            {
                continue;
            }
            if labels.suppressed(hit, mode) {
                continue;
            }
            if (mode == DamageDisplay::Grouped || matches!(hit.kind, NumberKind::Status(..)))
                && let Some(number) = labels.active.iter_mut().rev().find(|n| n.groups(hit))
            {
                if !hit.kind.direct_damage() {
                    continue;
                }
                let enlarge = number.accumulate(hit, |point| {
                    camera
                        .world_to_ndc(tr, point.extend(0.))
                        .is_some_and(|p| p.truncate().abs().max_element() <= 1.)
                });
                let mut label = commands.entity(number.entity);
                label.insert(Text::new(number.total.round().to_string()));
                if enlarge {
                    let style = &view.data.fields[number.kind.style()];
                    let [x, y, w, h] = style.rect.map(|v| v * CRITICAL_SCALE);
                    number.offset = vec2(x, y);
                    label.insert((
                        super::rect(0., 0., w, h),
                        view.font.text(style.size * CRITICAL_SCALE),
                    ));
                }
                continue;
            }
            let style = &view.data.fields[hit.kind.style()];
            let [r, g, b] = style.rgb;
            // Pers.expa scales the whole visualNumb clip about its origin.
            let amount = hit.amount.round();
            let (text, scale, alpha) = match hit.kind {
                NumberKind::Miss(_) | NumberKind::CreatureMiss(_) => {
                    (view.language.0["gui/miss"].0.clone(), 1., 0.5)
                }
                NumberKind::Status(_, key) => {
                    let Some((text, _)) = view.language.0.get(key) else {
                        continue;
                    };
                    (text.clone(), 1., 1.)
                }
                NumberKind::MagicHealth | NumberKind::Regeneration => {
                    (format!("+{amount}"), 1., 1.)
                }
                NumberKind::Experience(_) => (format!("+{amount}xp"), 1.5, 0.5),
                kind if kind.critical() => (amount.to_string(), CRITICAL_SCALE, 1.),
                _ => (amount.to_string(), 1., 1.),
            };
            let [x, y, w, h] = style.rect.map(|v| v * scale);
            let entity = super::spawn_readout(
                &mut commands,
                entity,
                (
                    super::rect(0., 0., w, h),
                    Text::new(text),
                    TextLayout::justify(Justify::Center),
                    view.font.text(style.size * scale),
                    TextColor(Color::srgb_u8(r, g, b).with_alpha(alpha)),
                    GlobalZIndex(-1),
                ),
            )
            .id();
            let jitter = || fastrand::f32() - 0.5;
            let offset = match hit.kind {
                // Unit.damage offsets independent labels before emitting them.
                NumberKind::Periodic | NumberKind::PinkCloud => vec2(jitter() * 40., 15.),
                kind if kind.direct_damage() || matches!(kind, NumberKind::CreatureMiss(_)) => {
                    Vec2::X * jitter() * 40.
                }
                _ => vec2(jitter(), jitter()) * 20.,
            };
            let offset = offset + Vec2::Y * labels.hit_rise(hit, mode);
            let number = Number::new(entity, hit, offset, vec2(x, y));
            if let Some(key) = hit.kind.icon() {
                let [x, y, w, h] = view.data.layout[key].map(|v| v * scale);
                commands.entity(entity).with_child((
                    super::rect(x - number.offset.x, y - number.offset.y, w, h),
                    ImageNode::new(view.art.load(format!("pip/{key}"))),
                ));
            }
            labels.active.push(number);
        }
        let now = view.clock.elapsed_secs_f64();
        labels
            .blocked
            .retain(|&(_, when)| (now - when) * hz < GROUP_FRAMES);
        labels.active.retain(|number| {
            if (now - number.last) * hz >= LIFETIME {
                commands.entity(number.entity).despawn();
                return false;
            }
            super::place_caption(
                commands.entity(number.entity),
                camera,
                tr,
                number.point(now),
                number.offset,
                super::camera_scale(camera),
                view.menu.open_for(actors.seat),
            );
            true
        });
    }
}

#[test]
fn blocked_damage_extends_the_group_without_repainting_a_sneak_hit() {
    let target = Entity::PLACEHOLDER;
    let hit = |frame: f64, amount, sneak, critical| CombatNumber {
        kind: NumberKind::Creature {
            target,
            critical,
            sneak,
        },
        center: Vec2::ZERO,
        amount,
        time: frame / f64::from(REFERENCE_HZ),
    };
    let mut labels = Labels::default();
    let first = hit(0., 5., true, false);
    labels.active.push(Number::new(
        Entity::PLACEHOLDER,
        &first,
        Vec2::ZERO,
        Vec2::ZERO,
    ));
    // A positive but sub-threshold hit is not a fully blocked hit.
    let next = hit(17., 4., false, true);
    assert!(labels.suppressed(&hit(8., 0.5, false, false), DamageDisplay::Grouped));
    assert!(!labels.active[0].groups(&next));
    assert!(labels.suppressed(&hit(9., 0., false, true), DamageDisplay::Grouped));
    let number = &mut labels.active[0];
    assert_eq!(number.last, first.time);
    assert_eq!(number.kind, first.kind);
    assert!(number.groups(&next));
    assert!(number.accumulate(&next, |_| true));
    assert_eq!(number.total, 9.);
    assert_eq!(number.kind.style(), "numb2");

    labels.active.clear();
    assert!(labels.suppressed(&hit(0., 0., false, false), DamageDisplay::Grouped));
    let miss = |frame| CombatNumber {
        kind: NumberKind::CreatureMiss(target),
        ..hit(frame, 0., false, false)
    };
    assert!(labels.suppressed(&miss(9.), DamageDisplay::Grouped));
    assert!(!labels.suppressed(&miss(10.), DamageDisplay::Grouped));
    assert!(!labels.suppressed(&miss(9.), DamageDisplay::Individual));
    assert!(labels.suppressed(&hit(0., 3., false, false), DamageDisplay::Hidden));
    assert!(NumberKind::Experience(PlayerId::HOST).visible(DamageDisplay::Hidden));
    assert!(NumberKind::Regeneration.visible(DamageDisplay::Hidden));
    assert!(NumberKind::PinkCloud.visible(DamageDisplay::Hidden));
    assert!(labels.active.is_empty());
}

#[test]
fn a_player_critical_enlarges_the_same_damage_group_only_once() {
    use NumberKind::{Miss, Player, PlayerCritical};
    let id = PlayerId::HOST;
    let hit = |kind, frame: f64| CombatNumber {
        kind,
        center: Vec2::ZERO,
        amount: 5.,
        time: frame / f64::from(REFERENCE_HZ),
    };
    let first = hit(Player(id), 0.);
    let mut number = Number::new(Entity::PLACEHOLDER, &first, Vec2::ZERO, Vec2::ZERO);
    assert!(!number.groups(&hit(PlayerCritical(PlayerId(1)), 0.)));
    assert!(!number.groups(&hit(Miss(PlayerId(1)), 0.)));
    for (kind, frame, enlarge) in [
        (PlayerCritical(id), 8., true),
        (Player(id), 16., false),
        (PlayerCritical(id), 24., false),
    ] {
        let next = hit(kind, frame);
        assert!(number.groups(&next));
        assert_eq!(number.accumulate(&next, |_| true), enlarge);
        assert!(number.kind.critical());
        assert_eq!(number.kind.style(), "numb2");
    }
    assert_eq!(number.total, 20.);
    assert!(number.groups(&hit(Miss(id), 32.)));
    assert!(!number.groups(&hit(Player(id), 35.)));
}

#[test]
fn a_visible_hit_recovers_an_offscreen_total_without_tracking_each_shot() {
    let mut hit = CombatNumber {
        kind: NumberKind::Creature {
            target: Entity::PLACEHOLDER,
            critical: false,
            sneak: false,
        },
        center: vec2(150., 30.),
        time: 0.,
        amount: 800.,
    };
    let mut number = Number::new(Entity::PLACEHOLDER, &hit, Vec2::ZERO, Vec2::ZERO);
    let visible = |p: Vec2| p.x < 144.;
    for x in [149., 120., 115.] {
        hit.time += 0.2;
        hit.center.x = x;
        hit.amount = 20.;
        assert!(number.groups(&hit));
        number.accumulate(&hit, visible);
    }
    assert_eq!(number.origin.x, 120.);
    assert_eq!(number.total, 860.);
}

#[test]
fn individual_damage_only_offsets_simultaneous_hits_on_one_target() {
    let mut labels = Labels::default();
    let mut hit = CombatNumber {
        kind: NumberKind::Player(PlayerId::HOST),
        center: Vec2::ZERO,
        amount: 4.,
        time: 0.,
    };
    let mode = DamageDisplay::Individual;
    assert_eq!(labels.hit_rise(&hit, mode), 15.);
    labels.active.push(Number::new(
        Entity::PLACEHOLDER,
        &hit,
        Vec2::ZERO,
        Vec2::ZERO,
    ));
    hit.kind = NumberKind::PlayerCritical(PlayerId(1));
    assert_eq!(labels.hit_rise(&hit, mode), 15.);
    hit.kind = NumberKind::PlayerCritical(PlayerId::HOST);
    assert_eq!(labels.hit_rise(&hit, mode), 30.);
    hit.time += 1. / 128.;
    assert_eq!(labels.hit_rise(&hit, mode), 15.);
    assert_eq!(labels.hit_rise(&hit, DamageDisplay::Grouped), 0.);
}

#[test]
fn grouped_damage_stays_at_contact_except_after_a_same_step_miss_on_its_victim() {
    let mut world = World::new();
    let first = world.spawn_empty().id();
    let second = world.spawn_empty().id();
    let mut labels = Labels::default();
    let mut hit = CombatNumber {
        kind: NumberKind::CreatureMiss(first),
        center: Vec2::ZERO,
        amount: 0.,
        time: 1.,
    };
    let grouped = DamageDisplay::Grouped;
    assert_eq!(labels.hit_rise(&hit, grouped), 15.);
    labels.active.push(Number::new(
        Entity::PLACEHOLDER,
        &hit,
        Vec2::Y * 15.,
        vec2(-80., -20.),
    ));
    assert_eq!(labels.hit_rise(&hit, DamageDisplay::Individual), 30.);
    let damage = |target| NumberKind::Creature {
        target,
        critical: true,
        sneak: false,
    };
    hit.kind = damage(second);
    hit.amount = 40.;
    // Coincident hit positions don't matter for either display mode.
    assert_eq!(labels.hit_rise(&hit, grouped), 0.);
    assert_eq!(labels.hit_rise(&hit, DamageDisplay::Individual), 15.);
    hit.kind = damage(first);
    assert_eq!(labels.hit_rise(&hit, grouped), 15.);
    hit.time += 1. / 128.;
    assert_eq!(labels.hit_rise(&hit, grouped), 0.);
}
