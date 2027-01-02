//! An observer reads one visit. Only components used by the view cross the
//! boundary. A batch owns its values and remains usable after the room is gone.
use super::*;
use crate::{
    creature::{self, Brain, DeckGun, Droplet, Emergence, EnemyLift, Remains, Senses, Turret},
    hud::{CaptiveSpeech, NpcSpeech},
    input::Streamed,
    inventory::quick::{QuickItems, QuickSlot},
    play::{
        self, BarrelOf, Depth, Entering, Falling, HealBonus, Health, Pointer, Vitals,
        ranged::{Aim, Flights},
        sats::Sats,
        summon::{Shield, Wall, pet::Pet, wild::Wild},
        swing::Swing,
        toss::Toss,
        vision::Vision,
    },
    pulse::ObservedPaths,
    story::{Ally, Flight, Greeting, Revealed},
};
use bevy::ecs::{change_detection::Tick, entity::EntityHashMap};

#[derive(Default)]
pub(super) struct Ids(EntityHashMap<Entity>);

impl Ids {
    pub(super) fn get(&self, source: Entity) -> Entity {
        self.0.get(&source).copied().unwrap_or(Entity::PLACEHOLDER)
    }
}

type Subjects = QueryState<
    Entity,
    Or<(
        With<Player>,
        With<Prop>,
        With<Drop>,
        With<Toss>,
        With<BarrelOf>,
        With<Wild>,
        With<Shield>,
        With<Pet>,
        With<Wall>,
        With<Droplet>,
        With<HealBonus>,
    )>,
>;

#[derive(Default)]
struct Index {
    subjects: Option<Subjects>,
    live: EntityHashMap<Tick>,
    added: Vec<Entity>,
    removed: Vec<Entity>,
    last: Option<Tick>,
}

impl Index {
    fn collect(&mut self, source: &mut World, now: Tick) {
        let subjects = self.subjects.get_or_insert_with(|| source.query_filtered());
        for id in subjects.iter(source) {
            if self.live.insert(id, now).is_none() {
                self.added.push(id);
            }
        }
        self.live.retain(|&id, seen| {
            if *seen == now {
                return true;
            }
            self.removed.push(id);
            false
        });
    }

    fn apply(&mut self, view: &mut World, ids: &mut Ids) {
        for source in self.removed.drain(..) {
            let local = ids.0.remove(&source).unwrap();
            // A linked part may already have been retired with its owner.
            if let Ok(entity) = view.get_entity_mut(local) {
                entity.despawn();
            }
        }
        for source in self.added.drain(..) {
            ids.0.insert(source, view.spawn_empty().id());
        }
    }
}

struct Column<T: Component, U = T> {
    query: Option<QueryState<(Entity, Ref<'static, T>)>>,
    values: Vec<(Entity, U)>,
    seen: EntityHashMap<Tick>,
    removed: Vec<Entity>,
}

impl<T: Component, U> Default for Column<T, U> {
    fn default() -> Self {
        Self {
            query: None,
            values: vec![],
            seen: default(),
            removed: vec![],
        }
    }
}

impl<T: Component, U: Component> Column<T, U> {
    fn collect(&mut self, source: &mut World, index: &Index, now: Tick, project: impl Fn(&T) -> U) {
        let query = self.query.get_or_insert_with(|| source.query());
        for (id, value) in query.iter(source) {
            if !index.live.contains_key(&id) {
                continue;
            }
            let last = self.seen.insert(id, now);
            if last.is_none_or(|last| value.last_changed().is_newer_than(last, now)) {
                self.values.push((id, project(&value)));
            }
        }
        self.seen.retain(|&id, seen| {
            if *seen == now {
                return true;
            }
            if index.live.contains_key(&id) {
                self.removed.push(id);
            }
            false
        });
    }

    fn apply(&mut self, view: &mut World, ids: &Ids) {
        for id in self.removed.drain(..) {
            view.entity_mut(ids.get(id)).remove::<U>();
        }
        for (id, value) in self.values.drain(..) {
            view.entity_mut(ids.get(id)).insert(value);
        }
    }
}

macro_rules! columns {
    ($($name:ident: $ty:ty),+ $(,)?) => {
        #[derive(Default)]
        struct Columns {
            $($name: Column<$ty>,)+
        }

        impl Columns {
            fn collect(&mut self, source: &mut World, index: &Index, now: Tick) {
                $(self.$name.collect(source, index, now, Clone::clone);)+
            }

            fn apply(&mut self, view: &mut World, ids: &Ids) {
                $(self.$name.apply(view, ids);)+
            }
        }
    };
}

columns! {
    player_ids: PlayerId, players: Player, remote: crate::RemotePlayer,
    streamed: Streamed, inputs: crate::input::Controls, pointers: Pointer,
    inventory: Inventory, quick: QuickSlot, stats: Vitals, senses: Senses,
    aim: Aim, swings: Swing, sats: Sats, selectors: crate::pip::Selector,
    props: Prop, position: Position, rotation: Rotation, depth: Depth, health: Health,
    entering: Entering, devices: play::hazards::Clock, loot: Drop, bonuses: HealBonus,
    enemies: Brain, low: creature::LowProfile, emergence: Emergence, lifts: EnemyLift, remains: Remains,
    intangible: creature::Intangible, turrets: Turret, deck: DeckGun, barrels: BarrelOf,
    droplets: Droplet, tosses: Toss, tracks: play::platforms::Travel,
    walls: Wall, shields: Shield, pets: Pet, birds: Wild,
    revealed: Revealed, greetings: Greeting, allies: Ally, flights: Flight,
    captives: CaptiveSpeech, speakers: NpcSpeech,
}

#[derive(Default)]
pub(super) struct Observation {
    index: Index,
    columns: Columns,
    falling: Column<Falling>,
    motion: Column<coop::Client, LocalMotion>,
    inspecting: Option<(Entity, bool)>,
    vision: Option<(Entity, Vision)>,
    generation: Option<u64>,
    focus: Column<Focus>,
    boss: Option<Entity>,
    paths: ObservedPaths,
    projectiles: Option<QueryState<&'static creature::Projectile>>,
    phase: f32,
    effects: effects::Effects,
    continued: bool,
}

impl Observation {
    // Changing targets in a live room must not replay its current buffer.
    pub(super) fn follow(&mut self, previous: Self) {
        self.effects = previous.effects;
        self.continued = true;
    }

    fn content(source: &World, app: &mut World) {
        macro_rules! tables {
            ($($ty:ty),+) => {
                $(app.insert_resource(source.resource::<$ty>().clone());)+
            }
        }
        tables!(
            Catalog,
            crate::pip_data::PipData,
            crate::creature::CreatureData,
            crate::pulse::PulseData,
            QuickItems,
            crate::story::Content,
            play::save::Atlas,
            play::RoomVisit
        );
    }

    pub(super) fn collect(
        &mut self,
        source: &mut World,
        actor: Entity,
        frame: bool,
        view: &mut World,
    ) {
        let now = source.increment_change_tick();
        let first = self.index.last.is_none();
        if first {
            Self::content(source, view);
        }
        self.index.collect(source, now);
        self.columns.collect(source, &self.index, now);
        self.falling
            .collect(source, &self.index, now, Falling::observed);
        self.focus.collect(source, &self.index, now, Clone::clone);
        self.motion.collect(source, &self.index, now, |client| {
            let player = client.player();
            LocalMotion {
                previous: player.previous,
                feet: player.feet,
            }
        });
        let story = source.get_resource_ref::<StoryState>().unwrap();
        if self
            .index
            .last
            .is_none_or(|last| story.last_changed().is_newer_than(last, now))
        {
            story.observe(&mut view.get_resource_or_init::<StoryState>());
        }
        self.phase = creature::view::phase(source);
        let map = source.resource::<Journey>();
        self.boss = map.scene.boss;
        let room = source.resource::<Room>();
        if first {
            view.insert_resource(room.clone());
            view.init_resource::<Journey>();
        } else {
            room.observe(&mut view.resource_mut::<Room>());
        }
        if frame || first {
            let menu = view.resource::<crate::pip::Menu>();
            let (open, local_map) = (menu.open, menu.local_map());
            map.observe(&mut view.resource_mut::<Journey>(), first, open, local_map);
            view.resource_mut::<coop::Rules>()
                .set_if_neq(*source.resource::<coop::Rules>());
            view.insert_resource(source.resource::<play::debug::FullVision>().clone());
        }
        if frame {
            self.inspecting = Some((
                actor,
                source
                    .get::<coop::Client>(actor)
                    .is_some_and(coop::Client::inspecting),
            ));
            let vision = source.get::<Vision>(actor).unwrap();
            if let Some((stamp, sight)) = vision.observe(self.generation) {
                self.generation = Some(stamp);
                self.vision = Some((actor, sight));
            }
            let at = source.resource::<Journey>().scene.at;
            let hostile = self.projectiles.get_or_insert_with(|| source.query());
            let incoming = hostile.iter(source).filter_map(|p| p.visible_path(at));
            self.paths.0.extend(
                source
                    .resource::<Flights>()
                    .paths()
                    .chain(incoming)
                    .cloned(),
            );
        }
        self.effects.collect(source, first && !self.continued);
        self.index.last = Some(now);
    }

    pub(super) fn apply(&mut self, view: &mut World, ids: &mut Ids, frame: bool) {
        self.index.apply(view, ids);
        for (_, player) in &mut self.columns.players.values {
            player.remap_support(|id| ids.get(id));
        }
        for (_, barrel) in &mut self.columns.barrels.values {
            barrel.0 = ids.get(barrel.0);
        }
        for (_, sats) in &mut self.columns.sats.values {
            sats.rebind(|id| ids.0.get(&id).copied());
        }
        for (_, focus) in &mut self.focus.values {
            focus.selected = focus.selected.map(|id| ids.get(id));
            focus.carried = focus.carried.map(|id| ids.get(id));
            if let Some(work) = &mut focus.working {
                work.entity = ids.get(work.entity);
            }
        }
        self.columns.apply(view, ids);
        self.falling.apply(view, ids);
        self.focus.apply(view, ids);
        self.motion.apply(view, ids);
        if let Some((actor, vision)) = self.vision.take() {
            view.get_mut::<Vision>(ids.get(actor))
                .unwrap()
                .accept(vision);
        }
        view.resource_mut::<Journey>().scene.boss = self.boss.map(|id| ids.get(id));
        creature::view::set_phase(view, self.phase);
        if frame {
            let mut paths = view.get_resource_or_init::<ObservedPaths>();
            paths.0.clear();
            std::mem::swap(&mut *paths, &mut self.paths);
            let (actor, inspecting) = self.inspecting.take().unwrap();
            let mut actor = view.entity_mut(ids.get(actor));
            if inspecting {
                actor.insert_if_new(Inspecting);
            } else {
                actor.remove::<Inspecting>();
            }
        }
        self.effects.publish(view, ids);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_keeps_unchanged_parts_and_owns_the_last_step_after_disconnect() {
        let mut source = World::new();
        let actor = source.spawn((Prop(4), Position(Vec2::X), Health(8.))).id();
        let mut index = Index::default();
        let mut columns = Columns::default();
        let mut view = World::new();
        let unrelated = view.spawn(Health(50.)).id();
        let mut ids = Ids::default();
        let mut publish = |source: &mut World, view: &mut World, ids: &mut Ids| {
            let now = source.increment_change_tick();
            index.collect(source, now);
            columns.collect(source, &index, now);
            index.last = Some(now);
            index.apply(view, ids);
            columns.apply(view, ids);
        };
        publish(&mut source, &mut view, &mut ids);
        let local = ids.get(actor);
        assert_ne!(local, actor);
        let label = view.spawn(ViewOf(local)).id();
        view.clear_trackers();
        source.get_mut::<Position>(actor).unwrap().0 = Vec2::Y;
        source.entity_mut(actor).remove::<Health>();
        publish(&mut source, &mut view, &mut ids);
        assert!(!view.entity(local).get_ref::<Prop>().unwrap().is_changed());
        assert_eq!(view.get::<Position>(local).unwrap().0, Vec2::Y);
        assert!(view.get::<Health>(local).is_none());
        assert_eq!(view.get::<ViewOf>(label).unwrap().0, local);
        source.despawn(actor);
        let next = source.spawn((Prop(5), Position(Vec2::ONE))).id();
        publish(&mut source, &mut view, &mut ids);
        drop(source);
        assert!(view.get_entity(label).is_err());
        assert_eq!(ids.get(actor), Entity::PLACEHOLDER);
        assert_eq!(view.get::<Health>(unrelated).unwrap().0, 50.);
        assert_eq!(view.get::<Prop>(ids.get(next)).unwrap().0, 5);
    }
}
