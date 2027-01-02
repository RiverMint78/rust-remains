//! Mirror the observed room in the render world, preserving local transforms.
use crate::{
    client::{
        ACTOR_STRIDE, AvatarLayers, AvatarView, SWING_TRAIL_Z, Screen, ViewParts, WEAPON_Z,
        glow::{Aura, Dash},
        paint::SprayCan,
        player_bar_layer, player_layer,
        screen::FlashBlend,
    },
    play::{PlayerId, vision::Shade},
};
use bevy::{
    camera::visibility::NoFrustumCulling,
    ecs::{
        archetype::ArchetypeId, change_detection::Tick, entity::EntityHashMap, query::QueryData,
    },
    prelude::*,
    sprite::Anchor,
};

#[derive(QueryData)]
struct Primitive {
    id: Entity,
    transform: Ref<'static, Transform>,
    visibility: Option<Ref<'static, Visibility>>,
    parent: Option<Ref<'static, ChildOf>>,
    sprite: Option<Ref<'static, Sprite>>,
    anchor: Option<Ref<'static, Anchor>>,
    screen: Option<Ref<'static, SpriteMaterial<Screen>>>,
    flash: Option<Ref<'static, SpriteMaterial<FlashBlend>>>,
    dash: Option<Ref<'static, SpriteMaterial<Dash>>>,
    mesh: Option<Ref<'static, Mesh2d>>,
    paint: Option<Ref<'static, MeshMaterial2d<ColorMaterial>>>,
    glow: Option<Ref<'static, MeshMaterial2d<Aura>>>,
    shade: Option<Ref<'static, MeshMaterial2d<Shade>>>,
    uncull: Option<Ref<'static, NoFrustumCulling>>,
}

type Primitives = QueryState<Primitive, Or<(With<Sprite>, With<Mesh2d>, With<Children>)>>;
type Players = QueryState<(
    &'static PlayerId,
    &'static AvatarView,
    &'static ViewParts,
    Option<&'static SprayCan>,
)>;

#[derive(Default)]
pub(super) struct Sprites {
    query: Option<Primitives>,
    players: Option<Players>,
    copies: EntityHashMap<Proxy>,
}

struct Proxy {
    entity: Entity,
    archetype: ArchetypeId,
    published: Option<Tick>,
}

impl Sprites {
    pub(super) fn publish(&mut self, room: &mut World, shell: &mut World, target: PlayerId) {
        let now = room.increment_change_tick();
        let query = self.query.get_or_insert_with(|| room.query_filtered());
        query.update_archetypes(room);
        let mut frame = Frame {
            room,
            shell,
            query,
            copies: &mut self.copies,
            now,
        };
        for source in query.iter_manual(room) {
            if source.sprite.is_some() || source.mesh.is_some() {
                frame.draw(source);
            }
        }
        // All surviving children now have their new parents.
        self.copies.retain(|_, proxy| {
            if proxy.published == Some(now) {
                return true;
            }
            if let Ok(entity) = shell.get_entity_mut(proxy.entity) {
                entity.despawn();
            }
            false
        });
        // The local actor draws in front. Adjust only the copy used for rendering.
        let players = self.players.get_or_insert_with(|| room.query());
        for (&owner, avatar, parts, can) in players.iter(room) {
            let body = AvatarLayers(room.get::<Transform>(avatar.body).unwrap().translation.z);
            for part in parts.iter().chain(can.into_iter().flat_map(SprayCan::iter)) {
                let Some(proxy) = self.copies.get(&part) else {
                    continue;
                };
                let z = room.get::<Transform>(part).unwrap().translation.z;
                let depth = player_key(owner, target, body, z);
                let mut transform = shell.get_mut::<Transform>(proxy.entity).unwrap();
                if transform.translation.z != depth {
                    transform.translation.z = depth;
                }
            }
        }
    }

    pub(super) fn clear(&mut self, shell: &mut World) {
        self.query = None;
        self.players = None;
        for (_, proxy) in self.copies.drain() {
            if let Ok(entity) = shell.get_entity_mut(proxy.entity) {
                entity.despawn();
            }
        }
    }
}

fn player_key(owner: PlayerId, target: PlayerId, body: AvatarLayers, z: f32) -> f32 {
    // Retained mesh items can survive a change of spectator target.
    // Always start from the authored transform, including for the local player.
    if owner == target || z == 0. {
        return z;
    }
    // Stack other players just below the local player, lowest ID in front.
    // Keep covered bodies behind furniture and weapons in the open.
    let stride = ACTOR_STRIDE as u32;
    let front = AvatarLayers::from_cover(None).crystal().to_bits();
    let weapon = player_layer(WEAPON_Z, owner);
    let trail = player_layer(SWING_TRAIL_Z, owner);
    let part = if (body.inhibitor()..=body.crystal()).contains(&z) {
        z.to_bits() - owner.0 * stride
    } else if z == weapon.next_down() {
        front + 1
    } else if z == weapon {
        front + 2
    } else if (trail..=player_bar_layer(owner, true)).contains(&z) {
        front + 3 + (z.to_bits() - trail.to_bits())
    } else {
        // In particular, the glow of a lifted object follows the object.
        return z;
    };
    f32::from_bits(part - (owner.0 + 1) * stride)
}

struct Frame<'a> {
    room: &'a World,
    shell: &'a mut World,
    query: &'a Primitives,
    copies: &'a mut EntityHashMap<Proxy>,
    now: Tick,
}

impl Frame<'_> {
    fn draw(&mut self, source: PrimitiveItem<'_, '_>) -> Entity {
        if let Some(proxy) = self.copies.get(&source.id)
            && proxy.published == Some(self.now)
        {
            return proxy.entity;
        }
        // Keep local transforms, including the tiny Z scale used to order
        // child passes. Only ancestors of actual drawables need a proxy.
        let query = self.query;
        let room = self.room;
        let parent = source
            .parent
            .as_ref()
            .and_then(|link| query.get_manual(room, link.parent()).ok())
            .map(|ancestor| self.draw(ancestor));
        let now = self.now;
        let shell = &mut *self.shell;
        let archetype = room.entity(source.id).archetype().id();
        let proxy = self.copies.entry(source.id).or_insert_with(|| Proxy {
            entity: shell.spawn_empty().id(),
            archetype,
            published: None,
        });
        // A component can only disappear when the entity changes archetype.
        if proxy.archetype != archetype {
            proxy.archetype = archetype;
            proxy.published = None;
        }
        let id = proxy.entity;
        let changed = |tick: Tick| {
            proxy
                .published
                .is_none_or(|last| tick.is_newer_than(last, now))
        };
        if proxy.published.is_none()
            || source
                .parent
                .is_some_and(|link| changed(link.last_changed()))
        {
            if let Some(parent) = parent {
                shell.entity_mut(id).insert(ChildOf(parent));
            } else if shell.get::<ChildOf>(id).is_some() {
                shell.entity_mut(id).remove::<ChildOf>();
            }
        }
        proxy.copy(shell, now, Some(source.transform));
        if source.visibility.is_some() {
            proxy.copy(shell, now, source.visibility);
        } else if proxy.published.is_none() {
            shell.entity_mut(id).insert(Visibility::Inherited);
        }
        // Bevy creates the sprite quad in the window on Added<Sprite>.
        // Re-publishing after an archetype change must leave that mesh alone.
        if source.sprite.is_none() {
            proxy.copy(shell, now, source.mesh);
        }
        proxy.copy(shell, now, source.sprite);
        proxy.copy(shell, now, source.anchor);
        proxy.copy(shell, now, source.screen);
        proxy.copy(shell, now, source.flash);
        proxy.copy(shell, now, source.dash);
        proxy.copy(shell, now, source.paint);
        proxy.copy(shell, now, source.glow);
        proxy.copy(shell, now, source.shade);
        proxy.copy(shell, now, source.uncull);
        proxy.published = Some(now);
        id
    }
}

impl Proxy {
    fn copy<C: Component + Clone>(&self, shell: &mut World, now: Tick, value: Option<Ref<'_, C>>) {
        if let Some(value) = value {
            if self
                .published
                .is_none_or(|last| value.last_changed().is_newer_than(last, now))
            {
                shell
                    .entity_mut(self.entity)
                    .insert(value.into_inner().clone());
            }
        } else if self.published.is_none() && shell.get::<C>(self.entity).is_some() {
            shell.entity_mut(self.entity).remove::<C>();
        }
    }
}

#[test]
fn each_camera_keeps_its_player_above_other_players_and_their_weapons() {
    let seats = [PlayerId::HOST, PlayerId(1), PlayerId(2)];
    for target in seats {
        let mut back_to_front = seats;
        back_to_front.sort_by_key(|id| (*id == target, std::cmp::Reverse(id.0)));
        let layers = back_to_front.into_iter().flat_map(|id| {
            let body = AvatarLayers(player_layer(AvatarLayers::from_cover(None).0, id));
            let weapon = player_layer(WEAPON_Z, id);
            [
                body.inhibitor(),
                body.0,
                body.horn(),
                body.crystal(),
                weapon.next_down(),
                weapon,
                player_layer(SWING_TRAIL_Z, id),
                player_bar_layer(id, false),
                player_bar_layer(id, true),
            ]
            .map(|z| player_key(id, target, body, z))
        });
        assert!(layers.is_sorted_by(|a, b| a < b));
    }
}

#[test]
fn publishing_preserves_local_children_and_retires_stale_sprites() {
    let mut room = World::new();
    let mut shell = World::new();
    let parent = room
        .spawn((Transform::from_xyz(4., 2., 1.), Visibility::Hidden))
        .id();
    let local = Transform::from_xyz(1., 0., 0.01);
    let sprite = room
        .spawn((
            ChildOf(parent),
            Sprite::default(),
            local,
            Anchor::TOP_LEFT,
            SpriteMaterial::<Screen>(Handle::default()),
        ))
        .id();
    let mask = room
        .spawn((
            Mesh2d::default(),
            MeshMaterial2d::<Shade>(Handle::default()),
        ))
        .id();
    let mut sprites = Sprites::default();
    sprites.publish(&mut room, &mut shell, PlayerId::HOST);
    let body = sprites.copies[&parent].entity;
    let pass = sprites.copies[&sprite].entity;
    let shade = sprites.copies[&mask].entity;
    assert_eq!(shell.get::<ChildOf>(pass).unwrap().parent(), body);
    assert_eq!(shell.get::<Visibility>(body), Some(&Visibility::Hidden));
    assert_eq!(shell.get::<Transform>(pass), Some(&local));
    assert_eq!(shell.get::<Anchor>(pass), Some(&Anchor::TOP_LEFT));
    assert!(shell.get::<SpriteMaterial<Screen>>(pass).is_some());
    assert!(shell.get::<MeshMaterial2d<Shade>>(shade).is_some());
    let stamp = shell
        .entity(pass)
        .get_ref::<Sprite>()
        .unwrap()
        .last_changed();
    shell.increment_change_tick();
    sprites.publish(&mut room, &mut shell, PlayerId::HOST);
    assert_eq!(
        shell
            .entity(pass)
            .get_ref::<Sprite>()
            .unwrap()
            .last_changed(),
        stamp
    );

    // Bevy adds the sprite quad in the window world only, on Added<Sprite>.
    shell.entity_mut(pass).insert(Mesh2d::default());
    room.entity_mut(sprite)
        .remove::<(ChildOf, SpriteMaterial<Screen>)>();
    room.despawn(mask);
    sprites.publish(&mut room, &mut shell, PlayerId::HOST);
    assert!(shell.get_entity(body).is_err());
    assert!(shell.get_entity(shade).is_err());
    assert!(shell.entity(pass).get::<ChildOf>().is_none());
    assert!(shell.get::<SpriteMaterial<Screen>>(pass).is_none());
    assert!(shell.get::<Mesh2d>(pass).is_some());
    sprites.clear(&mut shell);
    assert!(shell.get_entity(pass).is_err());
}
