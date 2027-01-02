//! The client view owns the HUD. The window shapes text and lays out
//! the same tree, including ordered spans and rows inserted while scrolling.
use crate::{
    client::{FlashFill, InkOutline, target::Target},
    pip::{FitLine, Silhouette},
};
use bevy::{
    ecs::{change_detection::Tick, entity::EntityHashMap},
    prelude::*,
    text::{FontHinting, LineHeight},
    ui::FocusPolicy,
};

#[derive(Default)]
pub(super) struct Interface {
    nodes: EntityHashMap<Widget>,
    lines: Vec<(Entity, FitLine)>,
}

struct Widget {
    entity: Entity,
    published: Option<Tick>,
}

impl Interface {
    pub(super) fn publish(
        &mut self,
        room: &mut World,
        shell: &mut World,
        local: Entity,
        camera: Entity,
    ) {
        let now = room.increment_change_tick();
        let mut roots = room
            .query_filtered::<(Entity, Option<&UiTargetCamera>), (With<Node>, Without<ChildOf>)>();
        for (root, target) in roots.iter(room) {
            // Only campaign captions, lessons and cutscenes have no explicit
            // target. They stay with the host, even if a guest arrived first.
            if target.map_or_else(
                || room.get::<super::GuestView>(local).is_none(),
                |t| t.0 == local,
            ) {
                self.publish_node(room, shell, root, Some(camera), now);
            }
        }

        // A row can refer to a sibling that was visited later.
        for (entity, mut line) in self.lines.drain(..) {
            if let Some((count, _)) = &mut line.trailing {
                *count = self.nodes[&*count].entity;
            }
            shell.entity_mut(entity).insert(line);
        }

        // Reparent surviving children before a removed subtree is despawned.
        self.nodes.retain(|_, node| {
            if node.published == Some(now) {
                return true;
            }
            if let Ok(entity) = shell.get_entity_mut(node.entity) {
                entity.despawn();
            }
            false
        });
    }

    fn publish_node(
        &mut self,
        room: &World,
        shell: &mut World,
        id: Entity,
        camera: Option<Entity>,
        now: Tick,
    ) -> Option<Entity> {
        let source = room.entity(id);
        if !source.contains::<Node>() && !source.contains::<TextSpan>() {
            return None;
        }
        let widget = self.nodes.entry(id).or_insert_with(|| Widget {
            entity: shell.spawn_empty().id(),
            published: None,
        });
        let entity = widget.entity;
        let last = widget.published.replace(now);
        let mut update = UpdateNode {
            source,
            target: shell.entity_mut(entity),
            last,
            now,
        };
        if let Some(camera) = camera {
            if update.target.contains::<ChildOf>() {
                update.target.remove::<ChildOf>();
            }
            if update.target.get::<UiTargetCamera>() != Some(&UiTargetCamera(camera)) {
                update.target.insert(UiTargetCamera(camera));
            }
        } else if update.target.contains::<UiTargetCamera>() {
            update.target.remove::<UiTargetCamera>();
        }
        update.copy::<Node>();
        update.copy::<UiTransform>();
        update.copy::<ScrollPosition>();
        update.copy::<Visibility>();
        update.copy::<ZIndex>();
        update.copy::<GlobalZIndex>();
        update.copy::<FocusPolicy>();
        update.copy::<BackgroundColor>();
        update.copy::<BorderColor>();
        update.copy::<BoxShadow>();
        update.copy::<ImageNode>();
        update.copy::<MaterialNode<FlashFill>>();
        update.copy::<MaterialNode<Target>>();
        update.copy::<MaterialNode<Silhouette>>();
        update.copy::<Text>();
        update.copy::<TextSpan>();
        update.copy::<TextLayout>();
        update.copy::<TextFont>();
        update.copy::<FontHinting>();
        update.copy::<TextColor>();
        update.copy::<LineHeight>();
        update.copy::<InkOutline>();
        if let Some(line) = update.changed::<FitLine>() {
            self.lines.push((entity, *line));
        }
        if let Some(children) = source.get_ref::<Children>() {
            let reorder = last.is_none_or(|tick| children.last_changed().is_newer_than(tick, now));
            let mut order = Vec::new();
            for &child in &*children {
                if let Some(child) = self.publish_node(room, shell, child, None, now)
                    && reorder
                {
                    order.push(child);
                }
            }
            if reorder {
                shell.entity_mut(entity).replace_children(&order);
            }
        }
        Some(entity)
    }

    pub(super) fn feedback(&self, room: &mut World, shell: &World) {
        for (&id, node) in &self.nodes {
            if let Some(layout) = shell.get::<ComputedNode>(node.entity)
                && let Some(mut target) = room.get_mut::<ComputedNode>(id)
            {
                target.set_if_neq(*layout);
            }
            if let Some(transform) = shell.get::<UiGlobalTransform>(node.entity)
                && let Some(mut target) = room.get_mut::<UiGlobalTransform>(id)
            {
                target.set_if_neq(*transform);
            }
            if let Some(visibility) = shell.get::<InheritedVisibility>(node.entity)
                && let Some(mut target) = room.get_mut::<InheritedVisibility>(id)
            {
                target.set_if_neq(*visibility);
            }
        }
    }

    pub(super) fn clear(&mut self, shell: &mut World) {
        for (_, node) in self.nodes.drain() {
            if let Ok(entity) = shell.get_entity_mut(node.entity) {
                entity.despawn();
            }
        }
    }
}

struct UpdateNode<'r, 's> {
    source: EntityRef<'r>,
    target: EntityWorldMut<'s>,
    last: Option<Tick>,
    now: Tick,
}

impl<'r> UpdateNode<'r, '_> {
    fn changed<C: Component>(&mut self) -> Option<&'r C> {
        let Some(value) = self.source.get_ref::<C>() else {
            if self.target.contains::<C>() {
                self.target.remove::<C>();
            }
            return None;
        };
        self.last
            .is_none_or(|tick| value.last_changed().is_newer_than(tick, self.now))
            .then(|| value.into_inner())
    }

    fn copy<C: Component + Clone>(&mut self) {
        if let Some(value) = self.changed::<C>() {
            self.target.insert(value.clone());
        }
    }
}

#[test]
fn window_keeps_hud_rows_and_returns_layout_to_their_room() {
    let mut room = World::new();
    let mut shell = World::new();
    let unrelated = shell.spawn(Node::default()).id();
    let cameras = [(); 2].map(|_| (room.spawn_empty().id(), shell.spawn_empty().id()));
    room.entity_mut(cameras[1].0)
        .insert(super::GuestView(crate::play::PlayerId(1)));
    let panel = room.spawn(Node::default()).id();
    let hud = room
        .spawn((Node::default(), UiTargetCamera(cameras[1].0)))
        .id();
    let label = room
        .spawn((
            ChildOf(hud),
            Text::new("Ammo"),
            FontHinting::Enabled,
            InkOutline,
        ))
        .id();
    let a = room.spawn((ChildOf(label), TextSpan::new("A"))).id();
    let b = room.spawn((ChildOf(label), TextSpan::new("B"))).id();
    let count = room.spawn((ChildOf(hud), Text::new("5"))).id();
    let mut line = FitLine::new(crate::pip_data::Align::Left);
    line.trailing = Some((count, 2.));
    room.entity_mut(label).insert(line);

    let mut ui = Interface::default();
    ui.publish(&mut room, &mut shell, cameras[1].0, cameras[1].1);
    assert!(!ui.nodes.contains_key(&panel));
    let row = ui.nodes[&hud].entity;
    let text = ui.nodes[&label].entity;
    let first = ui.nodes[&a].entity;
    let second = ui.nodes[&b].entity;
    assert_eq!(shell.get::<FontHinting>(text), Some(&FontHinting::Enabled));
    assert_eq!(shell.get::<UiTargetCamera>(row).unwrap().0, cameras[1].1);
    assert_eq!(
        shell.get::<FitLine>(text).unwrap().trailing,
        Some((ui.nodes[&count].entity, 2.))
    );
    assert_eq!(&shell.get::<Children>(text).unwrap()[..], &[first, second]);

    let size = vec2(45., 22.);
    let position = UiGlobalTransform::from_xy(90., 40.);
    shell.get_mut::<ComputedNode>(text).unwrap().size = size;
    shell
        .entity_mut(text)
        .insert((position, InheritedVisibility::VISIBLE));
    ui.feedback(&mut room, &shell);
    assert_eq!(room.get::<ComputedNode>(label).unwrap().size(), size);
    assert_eq!(room.get::<UiGlobalTransform>(label), Some(&position));
    assert!(room.get::<InheritedVisibility>(label).unwrap().get());

    room.entity_mut(label)
        .remove::<InkOutline>()
        .replace_children(&[b, a]);
    room.get_mut::<TextSpan>(b).unwrap().0 = "C".into();
    ui.publish(&mut room, &mut shell, cameras[1].0, cameras[1].1);
    assert_eq!(&shell.get::<Children>(text).unwrap()[..], &[second, first]);
    assert_eq!(shell.get::<TextSpan>(second).unwrap().0, "C");
    assert!(shell.get::<InkOutline>(text).is_none());

    ui.publish(&mut room, &mut shell, cameras[0].0, cameras[0].1);
    let root = ui.nodes[&panel].entity;
    assert!(shell.get_entity(text).is_err());
    assert!(shell.get_entity(root).is_ok());
    ui.clear(&mut shell);
    assert!(shell.get_entity(root).is_err());
    assert!(shell.get_entity(unrelated).is_ok());
}
