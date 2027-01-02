//! One E press chooses one layer. Time and skill are fixed until release.
use super::*;

/// The prompt and held action follow the live object. Only the initial
/// press captures skills and tools in WorkAction.
#[derive(Clone, Copy)]
pub(crate) enum WorkLayer<'a> {
    Trap(crate::room::Trap),
    Snare,
    Lock(&'a Object),
    Use,
}

impl Object {
    pub(crate) fn work_layer(&self, stats: &Vitals) -> WorkLayer<'_> {
        match self.active_trap() {
            Some(trap) => WorkLayer::Trap(trap),
            None if self.kind == Kind::Snare => WorkLayer::Snare,
            None if self.needs_unlock(stats) => WorkLayer::Lock(self),
            None => WorkLayer::Use,
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::play) enum WorkAction {
    Use,
    Lock(LockAccess),
    Trap(i32),
    Snare { opened: bool, rank: u8 },
}

pub(super) enum Subject<'a> {
    Feed(&'a summon::wild::Wild),
    Object(usize, Vec2, Vec2),
    Placed {
        foot: Vec2,
        skill: i32,
        trap: crate::room::Trap,
    },
}

fn pick_time(stats: &Vitals, level: i32, skill: Option<i32>) -> f32 {
    let frames = stats.bonuses.value("lockPickTime", 30.).trunc();
    let fast = skill.is_some_and(|skill| skill > level);
    (if fast { (frames * 0.6).trunc() } else { frames }) / REFERENCE_HZ
}

impl Work {
    pub(super) fn new(
        entity: Entity,
        started: std::time::Duration,
        duration: f32,
        action: WorkAction,
        sound: Option<&'static str>,
    ) -> Self {
        Self {
            entity,
            started,
            duration,
            remaining: duration,
            action,
            sound,
        }
    }

    pub(super) fn disarm(
        entity: Entity,
        started: std::time::Duration,
        trap: crate::room::Trap,
        stats: &Vitals,
        delay: f32,
    ) -> Self {
        // Even an alarm uses remine for timing and signal for the outcome.
        let timing = stats.bonuses.value("remine", 1.) as i32;
        let duration = delay + pick_time(stats, i32::from(trap.level), Some(timing));
        Self::new(
            entity,
            started,
            duration,
            WorkAction::Trap(trap.skill(stats)),
            Some("rem_act"),
        )
    }

    pub(in crate::play) fn begin(
        entity: Entity,
        started: std::time::Duration,
        obj: &Object,
        journey: &Journey,
        stats: &Vitals,
        bag: &Inventory,
        catalog: &Catalog,
    ) -> Option<Self> {
        let mut duration = obj.hold_duration(journey);
        let (action, sound) = match obj.work_layer(stats) {
            WorkLayer::Trap(trap) => {
                let delay = if obj.kind == Kind::Mine { 0. } else { duration };
                return Some(Self::disarm(entity, started, trap, stats, delay));
            }
            WorkLayer::Snare => (
                WorkAction::Snare {
                    opened: obj.opened,
                    rank: stats.progress.rank("repair"),
                },
                None,
            ),
            WorkLayer::Lock(obj) => {
                let access = obj.lock_access(stats, bag, catalog, journey)?;
                duration = match access {
                    LockAccess::Key => 20. / REFERENCE_HZ,
                    LockAccess::Requires(_) => 0.,
                    LockAccess::Attempt(skill) => {
                        duration + pick_time(stats, obj.lock.level, skill)
                    }
                };
                let sound = match obj.lock.kind {
                    0 | 1 => Some("lock_act"),
                    2 => Some("term_act"),
                    4 | 5 => Some("rem_act"),
                    _ => None,
                };
                (WorkAction::Lock(access), sound)
            }
            WorkLayer::Use => (
                WorkAction::Use,
                (obj.kind == Kind::Mine).then_some("rem_act"),
            ),
        };
        Some(Self::new(entity, started, duration, action, sound))
    }

    /// Keep the original subject while holding the button. A destroyed,
    /// remotely unlocked or out-of-reach object cancels the attempt.
    pub(super) fn target<'a>(
        self,
        props: &Props<'_, '_>,
        loose: &'a LooseItems,
        room: &Room,
        journey: &Journey,
        stats: &Vitals,
        check_from: Option<Vec2>,
    ) -> Option<Subject<'a>> {
        let in_reach =
            |feet| check_from.is_none_or(|from| from.distance_squared(feet) <= REACH * REACH);
        if let Ok((_, bird, hp)) = loose.birds.get(self.entity) {
            return (hp.alive() && in_reach(bird.feet)).then_some(Subject::Feed(bird));
        }
        if let WorkAction::Trap(skill) = self.action
            && let Ok((_, charge, hp)) = loose.flying.get(self.entity)
        {
            let trap = charge.mechanism(hp)?;
            let foot = charge.foot();
            return in_reach(foot).then_some(Subject::Placed { foot, skill, trap });
        }
        let (_, body, _) = props.get(self.entity).ok()?;
        let obj = &room.objects[body.prop.0];
        let foot = body.pose(obj)?.feet;
        (self.action.valid_for(obj, stats) && obj.offers_action(journey) && in_reach(foot))
            .then_some(Subject::Object(body.prop.0, body.position.0, foot))
    }
}

impl WorkAction {
    pub(in crate::play) fn valid_for(self, obj: &Object, stats: &Vitals) -> bool {
        match (self, obj.work_layer(stats)) {
            (Self::Trap(_), WorkLayer::Trap(_)) | (Self::Use, WorkLayer::Use) => true,
            (Self::Snare { opened, .. }, WorkLayer::Snare) => opened == obj.opened,
            (Self::Lock(access), WorkLayer::Lock(obj)) => {
                matches!(access, LockAccess::Key) || obj.lock.level < 100
            }
            _ => false,
        }
    }
}

#[test]
#[ignore = "requires compiled objects and inventory"]
fn held_work_stops_when_another_layer_takes_priority() {
    let game = crate::content::test_game();
    let region: crate::room::Region = game.decode("region").unwrap();
    let mut door = region
        .rooms
        .values()
        .flat_map(|room| &room.objects)
        .find(|obj| obj.kind == Kind::Door)
        .unwrap()
        .clone();
    let (catalog, _) = crate::content::inventory_tables();
    let stats = Vitals::new(default());
    let mut bag = Inventory::default();
    bag.add_stack(catalog.find(GoodKind::Item, "pin", 0).unwrap(), 1);
    let begin = |obj: &Object| {
        Work::begin(
            Entity::PLACEHOLDER,
            default(),
            obj,
            &default(),
            &stats,
            &bag,
            catalog,
        )
        .unwrap()
    };

    door.trap = None;
    door.lock_key.clear();
    door.lock.kind = 1;
    door.lock.mastery = 0;
    door.lock.level = 1;
    let pick = begin(&door);
    assert!(matches!(
        pick.action,
        WorkAction::Lock(LockAccess::Attempt(None))
    ));
    assert!(pick.duration > 0. && pick.action.valid_for(&door, &stats));

    door.trap = Some(crate::room::Trap::mine(2));
    assert!(!pick.action.valid_for(&door, &stats));
    door.lock_key = "pin".into();
    door.lock.level = 100;
    let disarm = begin(&door);
    assert!(matches!(disarm.action, WorkAction::Trap(_)));
    door.trap = None;
    assert!(!disarm.action.valid_for(&door, &stats));
    assert!(!pick.action.valid_for(&door, &stats));
    let key = begin(&door);
    assert!(matches!(key.action, WorkAction::Lock(LockAccess::Key)));
    assert!(key.action.valid_for(&door, &stats));
    door.lock.level = 0;
    assert!(!key.action.valid_for(&door, &stats));
}

pub(in crate::play) struct Recovery {
    pub(in crate::play) item: Option<crate::room::LootSpec>,
    copies: usize,
}

impl Object {
    /// A completed standalone interaction removes the prop. The reward
    /// stays on the floor until picked up, even across a save and reload.
    pub(in crate::play) fn finish_recovery(
        &mut self,
        training: bool,
        data: &crate::pip_data::PipData,
    ) -> Option<Recovery> {
        if self.kind != Kind::Mine
            || !self.enabled
            || !self.interactive
            || self.opened
            || self.broken
        {
            return None;
        }
        let reward = Recovery::mine(&self.id, training, data)?;
        self.retire_mine(self.center.into());
        Some(reward)
    }
}

impl Recovery {
    pub(super) fn mine(id: &str, training: bool, data: &crate::pip_data::PipData) -> Option<Self> {
        Self::recover(id, 1, training, data)
    }

    pub(super) fn charge(training: bool, data: &crate::pip_data::PipData) -> Option<Self> {
        Self::recover("dinamit", 3, training, data)
    }

    fn recover(
        id: &str,
        copies: usize,
        training: bool,
        data: &crate::pip_data::PipData,
    ) -> Option<Self> {
        let item = if training {
            None
        } else {
            Some(crate::room::LootSpec::try_item(data, id, 1)?)
        };
        Some(Self { item, copies })
    }

    // LootGen.lootCont("bomb") ejects three independent sticks, each
    // with its own trajectory and pickup. A standalone mine returns one.
    fn drops(self, foot: Vec2, rng: &mut fastrand::Rng) -> impl Iterator<Item = Drop> {
        std::iter::repeat_n(self.item, self.copies)
            .flatten()
            .map(move |spec| Drop::spill(spec, foot, rng))
    }

    pub(super) fn spill(self, foot: Vec2, commands: &mut Commands, tick: &mut loot::LootContext) {
        for item in self.drops(foot, &mut tick.rolls.rng()) {
            commands.spawn(item);
        }
        sound_at(&mut tick.spatial, foot, "mine_dem", 1.);
    }
}

#[test]
#[ignore = "requires compiled explosives"]
fn disarmed_charge_returns_three_dynamite() {
    let data = crate::content::test_game().decode("pip").unwrap();
    let mut rng = fastrand::Rng::with_seed(1);
    let drops: Vec<_> = Recovery::charge(false, &data)
        .unwrap()
        .drops(Vec2::ZERO, &mut rng)
        .collect();
    assert_eq!(drops.len(), 3);
    assert!(drops.iter().all(|d| d.id == "dinamit" && d.count == 1));
    assert!(
        drops
            .windows(2)
            .all(|pair| pair[0].velocity != pair[1].velocity)
    );
    assert_eq!(
        Recovery::charge(true, &data)
            .unwrap()
            .drops(Vec2::ZERO, &mut rng)
            .count(),
        0
    );
}
