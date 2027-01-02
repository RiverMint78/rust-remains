//! Window-local cursors from Grafon.createCursors. Winit drives movement
//! directly, including between frames. The game never moves or grabs the mouse.
use crate::{
    client::{PlayerView, ViewOf},
    motor::Player,
    pip::Menu,
    play::{Focus, Health, Journey, PlayerId, Prop, Vitals},
    room::Room,
    story::StoryState,
    vector::Artwork,
};
use bevy::{
    prelude::*,
    window::{CursorIcon, CursorOptions, CursorSystems, CustomCursor, CustomCursorImage},
};
use std::collections::BTreeMap;

pub struct CursorPlugin;

impl Plugin for CursorPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Last,
            update
                .before(CursorSystems::Update)
                .run_if(resource_exists::<Artwork>)
                .run_if(any_with_component::<Window>),
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Arrow,
    Target,
    Combat,
    Action,
}

impl Shape {
    // Each row contains the square arrow followed by three equal odd-sized
    // crosshairs. Their logical hotspots at 100% are (0,0) and (13,13).
    fn region(self, size: UVec2) -> (URect, (u16, u16)) {
        let arrow = size.y;
        let side = (size.x - arrow) / 3;
        let index = match self {
            Self::Arrow => return (URect::new(0, 0, arrow, arrow), (0, 0)),
            Self::Target => 0,
            Self::Combat => 1,
            Self::Action => 2,
        };
        let x = arrow + side * index;
        let center = (side / 2) as u16;
        (URect::new(x, 0, x + side, side), (center, center))
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct Context<'w, 's> {
    menu: Res<'w, Menu>,
    story: Res<'w, StoryState>,
    clock: Res<'w, Time<Virtual>>,
    journey: Res<'w, Journey>,
    room: Res<'w, Room>,
    species: Res<'w, crate::creature::CreatureData>,
    players: Query<
        'w,
        's,
        (
            &'static PlayerId,
            &'static Vitals,
            &'static Focus,
            &'static crate::play::sats::Sats,
            Option<&'static crate::creature::Senses>,
        ),
        With<Player>,
    >,
    #[cfg(feature = "coop")]
    inspecting: Query<'w, 's, (), With<crate::client::scene::Inspecting>>,
    charges: Query<'w, 's, (&'static crate::play::toss::Toss, Option<&'static Health>)>,
    objects: Query<
        'w,
        's,
        (
            &'static Prop,
            Option<&'static Health>,
            Option<&'static crate::creature::Brain>,
            Option<&'static crate::creature::Turret>,
        ),
    >,
}

impl Context<'_, '_> {
    fn shape(&self, actor: Entity) -> Shape {
        let Ok((&id, stats, focus, sats, senses)) = self.players.get(actor) else {
            return Shape::Arrow;
        };
        #[cfg(feature = "coop")]
        if self.inspecting.contains(actor) {
            return Shape::Arrow;
        }
        if self.clock.is_paused()
            || self.menu.open_for(id)
            || self
                .story
                .for_actor(id)
                .is_some_and(|s| s.input_blocked() || s.pose().is_some())
            || sats.planning()
            || !stats.active()
        {
            return Shape::Arrow;
        }
        // World.cur overrides every in-world shape during combat.
        if self.journey.in_combat(id) {
            return Shape::Combat;
        }
        if focus.carried.is_some()
            || focus.working.is_some()
            || focus.selected.is_some() && focus.can_use
        {
            return Shape::Action;
        }
        let Some(entity) = focus.selected else {
            return Shape::Target;
        };
        let warning = if let Ok((prop, hp, brain, turret)) = self.objects.get(entity) {
            let pacified = senses.is_some_and(|senses| {
                let provoked = brain.is_some_and(|b| b.hostility.player(id))
                    || turret.is_some_and(|t| t.hostility.player(id));
                senses.pacifies(provoked)
            });
            self.species
                .target_warning(&self.room.objects[prop.0], hp, pacified)
        } else {
            self.charges
                .get(entity)
                .is_ok_and(|(charge, hp)| charge.dangerous(hp))
        };
        if warning {
            Shape::Combat
        } else {
            Shape::Target
        }
    }
}

#[derive(Component)]
struct Installed {
    shape: Shape,
    percent: u32,
    previous: Option<CursorIcon>,
    icon: CursorIcon,
}

// A real window outlives the room that selected its cursor. Preserve its own
// previous icon and any later override across room changes.
#[cfg(feature = "coop")]
pub(crate) fn publish(room: &World, source: Entity, shell: &mut World, window: Entity) {
    let request = room
        .get::<Installed>(source)
        .map(|c| (c.shape, c.percent, &c.icon));
    apply(shell.entity_mut(window), request);
}

fn apply(mut target: EntityWorldMut, request: Option<(Shape, u32, &CursorIcon)>) {
    let Some((shape, percent, icon)) = request else {
        if let Some(active) = target.take::<Installed>()
            && target.get::<CursorIcon>() == Some(&active.icon)
        {
            if let Some(previous) = active.previous {
                target.insert(previous);
            } else {
                target.remove::<CursorIcon>();
            }
        }
        return;
    };
    let current = target.get::<CursorIcon>();
    let installed = target.get::<Installed>();
    if current == Some(icon) || installed.is_some_and(|active| current != Some(&active.icon)) {
        return;
    }
    let previous = installed.map_or_else(|| current.cloned(), |active| active.previous.clone());
    target.insert((
        Installed {
            shape,
            percent,
            previous,
            icon: icon.clone(),
        },
        icon.clone(),
    ));
}

fn update(
    mut commands: Commands,
    views: Query<(&ViewOf, &PlayerView)>,
    windows: Query<(
        &Window,
        &CursorOptions,
        Option<&CursorIcon>,
        Option<&Installed>,
    )>,
    context: Context,
    prefs: Res<crate::options::GameOptions>,
    server: Res<Artwork>,
    images: Res<Assets<Image>>,
    mut sheets: Local<BTreeMap<u32, Handle<Image>>>,
) {
    for (&ViewOf(entity), view) in &views {
        let Ok((window, options, current, installed)) = windows.get(entity) else {
            continue;
        };
        if prefs.system_cursor
            || !window.visible
            || !window.focused
            || !options.visible
            || window.cursor_position().is_none()
        {
            if installed.is_some() {
                commands
                    .entity(entity)
                    .queue(|target: EntityWorldMut| apply(target, None));
            }
            continue;
        }
        // The native backend accepts physical pixels. Keep cursor size independent
        // of camera zoom and refresh the sheet only on a monitor scale change.
        let percent = (window.scale_factor() * 4.).round().clamp(4., 20.) as u32 * 25;
        let shape = context.shape(view.operator);
        if let Some(active) = installed
            && (current != Some(&active.icon)
                || (active.shape == shape && active.percent == percent))
        {
            // Leave a later override alone until the next window entry.
            continue;
        }
        let handle = sheets
            .entry(percent)
            .or_insert_with(|| server.pixels(&format!("cursors/{percent}")));
        let Some(image) = images.get(&*handle) else {
            continue;
        };
        let (rect, hotspot) = shape.region(image.size());
        let icon = CursorIcon::Custom(CustomCursor::Image(CustomCursorImage {
            handle: handle.clone(),
            rect: Some(rect),
            hotspot,
            ..default()
        }));
        commands
            .entity(entity)
            .queue(move |target: EntityWorldMut| {
                apply(target, Some((shape, percent, &icon)));
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "coop")]
    #[test]
    fn changing_rooms_restores_the_windows_own_cursor_and_respects_overrides() {
        use bevy::window::SystemCursorIcon;
        let mut room = World::new();
        let mut shell = World::new();
        let original = CursorIcon::System(SystemCursorIcon::Help);
        let crosshair = CursorIcon::System(SystemCursorIcon::Crosshair);
        let pointer = CursorIcon::System(SystemCursorIcon::Pointer);
        let window = shell.spawn(original.clone()).id();
        let source = room.spawn_empty().id();
        let next = room.spawn_empty().id();
        apply(
            room.entity_mut(source),
            Some((Shape::Target, 100, &crosshair)),
        );
        publish(&room, source, &mut shell, window);
        assert_eq!(shell.get::<CursorIcon>(window), Some(&crosshair));
        publish(&room, next, &mut shell, window);
        assert_eq!(shell.get::<CursorIcon>(window), Some(&original));

        publish(&room, source, &mut shell, window);
        shell.entity_mut(window).insert(pointer.clone());
        publish(&room, source, &mut shell, window);
        publish(&room, next, &mut shell, window);
        assert_eq!(shell.get::<CursorIcon>(window), Some(&pointer));
    }

    #[test]
    fn cursors_follow_each_players_grip_and_life_state() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Menu>();
        world.init_resource::<Time<Virtual>>();
        world.init_resource::<StoryState>();
        world.init_resource::<Journey>();
        world.init_resource::<crate::creature::CreatureData>();
        world.insert_resource(Room::test_grid(8, 5));
        let host = world
            .spawn((Player::new(Vec2::ZERO), Vitals::new(default())))
            .id();
        let guest = world
            .spawn((PlayerId(1), Player::new(Vec2::X), Vitals::new(default())))
            .id();
        world.get_mut::<Focus>(guest).unwrap().carried = Some(Entity::PLACEHOLDER);
        let cursors = move |context: Context| [host, guest].map(|actor| context.shape(actor));
        assert_eq!(
            world.run_system_once(cursors).unwrap(),
            [Shape::Target, Shape::Action]
        );
        {
            let mut menu = world.resource_mut::<Menu>();
            menu.owner = PlayerId(1);
            menu.open = true;
        }
        assert_eq!(
            world.run_system_once(cursors).unwrap(),
            [Shape::Target, Shape::Arrow]
        );
        world.resource_mut::<Menu>().open = false;
        world.get_mut::<Vitals>(host).unwrap().health = 0.;
        assert_eq!(
            world.run_system_once(cursors).unwrap(),
            [Shape::Arrow, Shape::Action]
        );
    }

    #[test]
    fn original_hotspots_and_scaled_centers_match_the_pixel_under_the_pointer() {
        let original = uvec2(32 + 27 * 3, 32);
        assert_eq!(
            Shape::Arrow.region(original),
            (URect::new(0, 0, 32, 32), (0, 0))
        );
        for (i, shape) in [Shape::Target, Shape::Combat, Shape::Action]
            .into_iter()
            .enumerate()
        {
            let (rect, hotspot) = shape.region(original);
            assert_eq!(rect.min.x, 32 + i as u32 * 27);
            assert_eq!(hotspot, (13, 13));
            let (rect, hotspot) = shape.region(uvec2(48 + 41 * 3, 48));
            assert_eq!(rect.size(), UVec2::splat(41));
            assert_eq!(hotspot, (20, 20));
        }
    }
}
