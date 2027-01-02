//! Destructible terrain shares its tile state with the motor, hit tests and
//! sight lines. Rectangles below are derived data, never saved room state.
use crate::{
    creature::Alarm,
    physics::Layer,
    play::{Cue, Prop, SpatialCue, TrapTriggered, Trigger},
    room::{Room, Tile},
};
use avian2d::prelude::{
    Collider, ColliderDisabled, Collisions, ComputedMass, Forces, Position, WriteRigidBodyForces,
};
use bevy::prelude::*;
use std::collections::HashMap;

/// Tile extent owned by this collider, including closed doors.
#[derive(Component)]
pub(crate) struct ImpactSurface(pub IRect);

#[derive(Message)]
pub struct WallHit {
    /// Momentum transferred to bodies touching a ruptured surface.
    pub impulse: Vec2,
    /// The decal follows the projectile, including explosions and beams.
    pub decal: u8,
    /// Quiet damage can change terrain without producing impact cues.
    pub audible: bool,
    pub cell: IVec2,
    /// World-space contact in tiles, with positive Y pointing up.
    pub point: Option<Vec2>,
    pub damage: f32,
}

/// Blasts and creature strikes need the result immediately. Avian, scripts
/// and rendering consume the same transition in the regular damage pass.
#[derive(Default, Resource)]
pub(crate) struct WallChanges {
    tiles: Vec<WallChange>,
    doors: Vec<(usize, bool)>,
}

struct WallChange {
    hit: WallHit,
    before: Tile,
    #[cfg(feature = "client")]
    after: Tile,
    destroyed: bool,
}

impl WallChanges {
    pub(crate) fn strike(&mut self, room: &mut Room, hit: WallHit) -> bool {
        let before = room.tile(hit.cell.x, hit.cell.y);
        let destroyed = hit.resolve(room, |index| self.doors.push((index, hit.audible)));
        if destroyed && before.door.is_some() {
            return true;
        }
        self.tiles.push(WallChange {
            before,
            #[cfg(feature = "client")]
            after: room.tile(hit.cell.x, hit.cell.y),
            hit,
            destroyed,
        });
        destroyed
    }
}

#[cfg(feature = "client")]
#[derive(Message, Clone)]
pub(crate) struct DoorBreak {
    pub center: Vec2,
    pub size: Vec2,
    pub material: u8,
}

/// One roll per destroyed solid cell. Door parts and repeated impacts on
/// rubble do not count as excavation.
#[derive(Message)]
pub(crate) struct Excavated(pub Vec2);

pub struct BreakablePlugin;

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ResolveDamage;

impl Plugin for BreakablePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<WallHit>()
            .add_message::<Excavated>()
            .init_resource::<WallChanges>()
            .init_resource::<Walls>()
            .add_systems(Startup, enter)
            .add_systems(FixedFirst, enter)
            // Door destruction scripts must resolve before the room can change.
            .add_systems(FixedUpdate, (damage, flow).chain().in_set(ResolveDamage))
            // Stomps, throws and blades land after physics. Flush only
            // those new hits before FixedLast can replace the room.
            .add_systems(
                FixedPostUpdate,
                damage
                    .after(crate::creature::CreatureStep)
                    .in_set(ResolveDamage)
                    .run_if(on_message::<WallHit>.or_eager(|changes: Res<WallChanges>| {
                        !changes.tiles.is_empty() || !changes.doors.is_empty()
                    })),
            );
        #[cfg(feature = "client")]
        app.add_message::<visual::Impact>()
            .add_message::<DoorBreak>();
    }
}

#[derive(Default, Resource)]
pub(crate) struct Walls {
    room: Option<String>,
    entities: HashMap<Section, Entity>,
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct Section {
    min: IVec2,
    max: IVec2,
    cut: u8,
}

/// Merge equal runs across adjacent rows. A cut top leaves a gap so its
/// section must end there. Coordinates are lower inclusive, upper exclusive.
fn sections(room: &Room, include: impl Fn(Tile, IVec2) -> Option<u8>) -> Vec<Section> {
    let mut result: Vec<Section> = Vec::new();
    let mut latest = vec![None::<usize>; room.columns as usize];
    for y in 0..room.rows {
        let mut x = 0;
        while x < room.columns {
            let start = x;
            let cell = room.tile(x, y);
            x += 1;
            let Some(cut) = include(cell, ivec2(start, y)) else {
                continue;
            };
            while x < room.columns && include(room.tile(x, y), ivec2(x, y)) == Some(cut) {
                x += 1;
            }
            let previous = &mut latest[start as usize];
            if let Some(i) = *previous
                && result[i].max == ivec2(x, y)
                && result[i].cut == 0
            {
                result[i].max.y += 1;
                result[i].cut = cut;
            } else {
                *previous = Some(result.len());
                result.push(Section {
                    min: ivec2(start, y),
                    max: ivec2(x, y + 1),
                    cut,
                });
            }
        }
    }
    result
}

impl Walls {
    pub(crate) fn rebuild(&mut self, room: &Room, commands: &mut Commands) {
        // Keep untouched Avian contacts (and resting bodies) alive when a
        // wall elsewhere in the room breaks.
        let mut old = std::mem::take(&mut self.entities);
        for part in sections(room, |t, _| {
            (t.solid && t.hp > 0. && t.door.is_none()).then_some(t.cut)
        }) {
            if let Some(id) = old.remove(&part) {
                self.entities.insert(part, id);
                continue;
            }
            let size = (part.max - part.min).as_vec2() - Vec2::Y * (f32::from(part.cut) * 0.25);
            let center = part.min.as_vec2() + size * 0.5;
            let id = commands
                .spawn((
                    ImpactSurface(IRect {
                        min: part.min,
                        max: part.max,
                    }),
                    Layer::solid(Collider::rectangle(size.x, size.y)),
                    Position::from_xy(center.x, center.y),
                ))
                .id();
            self.entities.insert(part, id);
        }
        for id in old.into_values() {
            commands.entity(id).despawn();
        }
    }
}

// Loading a save or resetting the current room can change the solid
// sections without changing its name. Reconcile at the next FixedFirst,
// after the new room resource is installed and before Avian sees it.
pub(crate) fn invalidate(world: &mut World) {
    if let Some(mut walls) = world.get_resource_mut::<Walls>() {
        walls.room = None;
    }
    #[cfg(feature = "client")]
    visual::leave(world);
}

pub(crate) fn enter(room: Res<Room>, mut walls: ResMut<Walls>, mut commands: Commands) {
    if walls.room.as_deref() != Some(room.name.as_str()) {
        walls.room = Some(room.name.clone());
        walls.rebuild(&room, &mut commands);
    }
}

impl WallHit {
    /// Tile.udar accepts an integer hit equal to the threshold and applies all
    /// of its damage. Location.hitTile eligibility is compiled into positive HP.
    pub(crate) fn effective_damage(&self, tile: &Tile) -> Option<f32> {
        let damage = self.damage.trunc();
        (tile.solid
            && tile.hp > 0.
            && damage.is_finite()
            && damage > 0.
            && damage >= tile.threshold)
            .then_some(damage)
    }

    pub(crate) fn resolve(&self, room: &mut Room, mut on_door: impl FnMut(usize)) -> bool {
        let IVec2 { x, y } = self.cell;
        if room.camp_base() || x < 0 || y < 0 || x >= room.columns || y >= room.rows {
            return false;
        }
        let index = (y * room.columns + x) as usize;
        let cell = &mut room.tiles[index];
        let Some(damage) = self.effective_damage(cell) else {
            return false;
        };
        cell.hp = (cell.hp - damage).max(0.);
        if cell.hp > 0. {
            return false;
        }
        let mut break_door = |room: &mut Room, index: usize| {
            let door = &mut room.objects[index];
            door.hp = 0.;
            door.broken = true;
            door.interactive = false;
            door.sign = false;
            room.set_door(index, true);
            on_door(index);
        };
        if let Some(door) = cell.door_index() {
            break_door(room, door);
        } else {
            room.open_breach(index);
            // A single wall can anchor two fields. Only a newly lost wall
            // counts, never a gap in the original layout or an open door.
            for row in [y - 1, y + 1] {
                if let Some(door) = room.tile(x, row).door_index()
                    && room.objects[door].lock.kind == 4
                    && !room.objects[door].broken
                {
                    break_door(room, door);
                }
            }
        }
        true
    }
}

pub(crate) fn apply_hit(room: &mut Room, hit: &WallHit) -> bool {
    hit.resolve(room, |_| {})
}

impl Room {
    /// Also used when loading a breach, without replaying the impact.
    pub(crate) fn open_breach(&mut self, index: usize) {
        let cell = &mut self.tiles[index];
        debug_assert!(cell.door.is_none());
        cell.hp = 0.;
        cell.broken = true;
        cell.solid = false;
        cell.opacity = 0.;
        self.sight.revision = self.sight.revision.wrapping_add(1);
        self.breach(index);
    }
}

// A merged floor can have both contact endpoints outside the broken tile.
fn contact_patch(a: Vec2, b: Vec2, cell: IVec2, axis: usize) -> Option<Vec2> {
    let min = cell.as_vec2();
    let max = min + Vec2::ONE;
    let lo = a.min(b);
    let hi = a.max(b);

    let start = lo[axis].max(min[axis]);
    let end = hi[axis].min(max[axis]);
    if end < start || (end == start && hi[axis] > lo[axis]) {
        return None;
    }
    let mut mid = (a + b) * 0.5;
    mid[axis] = (start + end) * 0.5;
    Some(mid)
}

#[test]
fn fracture_uses_only_the_intersecting_part_of_a_merged_contact() {
    let a = vec2(1., 2.);
    let b = vec2(4., 2.);
    assert_eq!(contact_patch(a, b, ivec2(2, 1), 0), Some(vec2(2.5, 2.)));
    assert_eq!(contact_patch(b, a, ivec2(4, 1), 0), None);
    assert_eq!(contact_patch(a, a, ivec2(1, 1), 0), Some(a));
}

fn damage(
    collisions: Collisions,
    mut bodies: Query<
        (Forces, &ComputedMass),
        Or<(With<crate::play::Falling>, With<crate::play::Drop>)>,
    >,
    mut hits: ResMut<Messages<WallHit>>,
    mut changes: ResMut<WallChanges>,
    mut room: ResMut<Room>,
    mut walls: ResMut<Walls>,
    mut excavated: MessageWriter<Excavated>,
    mut commands: Commands,
    props: Query<(Entity, &Prop)>,
    #[cfg(feature = "client")] mut effects: MessageWriter<visual::Impact>,
) {
    let mut rebuild = false;
    for hit in hits.drain() {
        changes.strike(&mut room, hit);
    }
    for (index, audible) in changes.doors.drain(..) {
        let door = &mut room.objects[index];
        if let Some((entity, _)) = props.iter().find(|(_, prop)| prop.0 == index) {
            commands.entity(entity).insert(ColliderDisabled);
        }
        let center = Vec2::from(door.center);
        if let Some(event) = TrapTriggered::breach(index, door, center) {
            commands.write_message(event);
        }
        if audible && !door.die_sound.is_empty() {
            commands.write_message(Alarm::broken(center));
            let feet = center - Vec2::Y * door.size[1] * 0.5;
            commands.write_message(SpatialCue(Cue(door.die_sound.clone(), 1.), feet));
        }
        #[cfg(feature = "client")]
        commands.write_message(DoorBreak {
            center,
            size: door.size.into(),
            material: door.mat,
        });
        commands.write_message(Trigger::Destroy(index, crate::play::PlayerId::HOST));
    }
    for WallChange {
        hit,
        before,
        destroyed,
        #[cfg(feature = "client")]
        after,
    } in changes.tiles.drain(..)
    {
        if destroyed
            && hit.impulse != Vec2::ZERO
            && let Some((section, &surface)) = walls
                .entities
                .iter()
                .find(|(s, _)| hit.cell.cmpge(s.min).all() && hit.cell.cmplt(s.max).all())
        {
            for pair in collisions.collisions_with(surface) {
                let (body, sign) = if pair.collider1 == surface {
                    (pair.collider2, 1.)
                } else {
                    (pair.collider1, -1.)
                };
                let Ok((mut forces, mass)) = bodies.get_mut(body) else {
                    continue;
                };
                for face in &pair.manifolds {
                    let n = face.normal * sign;
                    let axis = usize::from(n.y.abs() > n.x.abs());
                    let edge_cell = if n[axis] > 0. {
                        section.max[axis] - 1
                    } else {
                        section.min[axis]
                    };
                    if hit.cell[axis] != edge_cell || face.points.is_empty() {
                        continue;
                    }
                    let Some(point) = contact_patch(
                        face.points[0].point,
                        face.points.last().unwrap().point,
                        hit.cell,
                        1 - axis,
                    ) else {
                        continue;
                    };
                    // Transfer a small share of weapon knockback, capped at one tile/s for light props.
                    let share = if before.mat == 3 { 0.12 } else { 0.08 };
                    forces.apply_linear_impulse_at_point(
                        (hit.impulse * share).clamp_length_max(mass.value()),
                        point,
                    );
                    break;
                }
            }
        }
        if destroyed {
            excavated.write(Excavated(hit.cell.as_vec2() + Vec2::splat(0.5)));
            rebuild = true;
        }
        #[cfg(feature = "client")]
        {
            let soft = before.hp <= after.hp;
            // An indestructible surface can still take a scorch or a dent.
            // Never turn off-map collision sentinels into persistent marks.
            if !soft
                || (hit.decal > 0
                    && before.solid
                    && before.mat > 0
                    && !before.broken
                    && hit.cell.min_element() >= 0
                    && hit.cell.x < room.columns
                    && hit.cell.y < room.rows)
            {
                effects.write(visual::Impact {
                    soft,
                    ratio: if before.hp > 0. {
                        hit.damage / before.hp
                    } else {
                        0.
                    },
                    decal: hit.decal,
                    room: room.name.clone(),
                    retired: false,
                    cell: hit.cell,
                    point: hit.point,
                    tile: after,
                });
            }
        }
    }
    if rebuild {
        walls.rebuild(&room, &mut commands);
    }
}

fn flow(mut room: ResMut<Room>, time: Res<Time<Fixed>>) {
    if room.flow.is_some() {
        room.advance_water(time.delta_secs() * crate::room::REFERENCE_HZ);
    }
}

#[cfg(feature = "client")]
pub(crate) use visual::{Flash as TileFlash, Impact as TileImpact, reset_marks};

#[cfg(feature = "client")]
mod visual;
#[cfg(all(feature = "client", feature = "coop"))]
pub(crate) use visual::carry_marks;
#[cfg(feature = "client")]
pub(crate) fn install_view(app: &mut App) {
    app.init_resource::<visual::View>()
        .add_systems(Startup, visual::load)
        .add_systems(
            Update,
            (visual::effects, visual::foreground, visual::move_debris).chain(),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fracture_transfers_momentum_only_to_touching_bodies() {
        use avian2d::prelude::{AngularVelocity, LinearVelocity, Sleeping};
        use bevy::{ecs::system::RunSystemOnce, time::TimeUpdateStrategy};
        let mut room = wall();
        room.tiles[4..].fill(default());
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin, crate::BodyPhysics))
            .insert_resource(Time::<Fixed>::from_hz(f64::from(crate::SIMULATION_HZ)))
            .insert_resource(TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_secs(1) / crate::SIMULATION_HZ,
            ))
            .insert_resource(room)
            .init_resource::<Walls>()
            .init_resource::<WallChanges>()
            .add_message::<WallHit>()
            .add_message::<Excavated>();
        #[cfg(feature = "client")]
        app.add_message::<visual::Impact>();
        app.finish();
        app.cleanup();
        app.world_mut().run_system_once(enter).unwrap();
        let [near, far] = [0.5, 3.5].map(|x| {
            app.world_mut()
                .spawn((
                    Layer::movable(Collider::rectangle(0.9, 1.)),
                    Position::from_xy(x, 1.5),
                    crate::play::Falling::default(),
                ))
                .id()
        });
        for _ in 0..2 * crate::SIMULATION_HZ {
            app.update();
        }
        let w = app.world_mut();
        assert!(w.entity(near).contains::<Sleeping>());
        let before = w.get::<LinearVelocity>(far).unwrap().0;
        w.write_message(WallHit {
            cell: IVec2::ZERO,
            impulse: Vec2::X,
            damage: 200.,
            point: None,
            audible: false,
            decal: 0,
        });
        w.run_system_once(damage).unwrap();
        assert!(w.get::<LinearVelocity>(near).unwrap().x > 0.);
        assert!(w.get::<AngularVelocity>(near).unwrap().0 > 0.);
        assert_eq!(w.get::<LinearVelocity>(far).unwrap().0, before);
    }

    pub(super) fn wall() -> Room {
        let mut room = Room::test_grid(4, 3);
        room.name = "wall".into();
        room.player.width = 1.;
        room.player.height = 1.;
        room.player.speed = 1.;
        room.player.acceleration = 1.;
        room.tiles.fill(Tile {
            solid: true,
            hp: 150.,
            threshold: 10.,
            ..default()
        });
        room
    }

    #[test]
    fn threshold_applies_to_whole_integer_hit_and_a_hole_stops_blocking_sight() {
        let mut room = wall();
        let hit = |damage| WallHit {
            impulse: bevy::prelude::Vec2::ZERO,
            decal: 9,
            audible: true,
            cell: ivec2(1, 1),
            point: None,
            damage,
        };
        let sight = |r: &Room| r.line_open(vec2(0.5, 1.5), vec2(2.5, 1.5));
        assert!(!sight(&room));
        assert!(!apply_hit(&mut room, &hit(9.99)));
        assert!(!apply_hit(&mut room, &hit(10.9)));
        assert_eq!(room.tile(1, 1).hp, 140.);
        assert!(apply_hit(&mut room, &hit(140.)));
        assert!(sight(&room));
        assert!(!apply_hit(&mut room, &hit(1000.)));
        assert_eq!(room.tile(1, 1).hp, 0.);
        let parts = sections(&room, |t, _| (!t.broken).then_some(0));
        assert_eq!(parts.len(), 4);
        for y in 0..room.rows {
            for x in 0..room.columns {
                let p = ivec2(x, y);
                let count = parts
                    .iter()
                    .filter(|s| s.min.cmple(p).all() && p.cmplt(s.max).all())
                    .count();
                assert_eq!(count, usize::from(p != ivec2(1, 1)));
            }
        }
    }

    #[test]
    #[ignore = "requires compiled expedition libraries"]
    fn breaking_a_shared_anchor_drops_both_force_fields_once() {
        let mut room = crate::content::LIBRARIES["random_stable"]
            .templates
            .iter()
            .find(|t| t.name == "лаборатория")
            .unwrap()
            .room
            .clone();
        let fields = [19, 21].map(|y| room.tile(30, y).door_index().unwrap());
        let hit = |y, damage| WallHit {
            cell: ivec2(30, y),
            damage,
            audible: true,
            impulse: Vec2::ZERO,
            point: None,
            decal: 0,
        };
        let mut changes = WallChanges::default();
        assert!(!changes.strike(&mut room, hit(20, 2500.)));
        assert!(fields.iter().all(|&i| !room.objects[i].opened));
        assert!(changes.strike(&mut room, hit(20, 2500.)));
        assert!((17..=23).all(|y| !room.tile(30, y).solid));
        assert!(changes.strike(&mut room, hit(16, 5000.)));
        assert_eq!(changes.doors, fields.map(|i| (i, true)));
    }

    #[test]
    #[cfg(feature = "client")]
    #[ignore = "requires the compiled surface and player assets"]
    fn a_hatch_resets_partial_damage_and_preserves_the_ladder() {
        use crate::play::{Journey, JourneySave};
        let base = crate::content::test_land("surf");
        let (catalog, pip) = crate::content::inventory_tables();
        let (mut journey, current) =
            Journey::enter(crate::content::test_land("surf"), None).unwrap();
        let (&at, room) = journey
            .land
            .region
            .rooms
            .iter_mut()
            .find(|(_, room)| room.objects.iter().any(|obj| obj.id == "hatch1"))
            .unwrap();
        let hatch = room
            .objects
            .iter()
            .position(|obj| obj.id == "hatch1")
            .unwrap();
        let bounds = room.objects[hatch].door_bounds();
        assert_eq!(bounds.size(), ivec2(2, 1));
        let hit = |x| WallHit {
            impulse: bevy::prelude::Vec2::ZERO,
            decal: 9,
            audible: true,
            cell: bounds.min + IVec2::X * x,
            point: None,
            damage: 30.,
        };
        for x in 0..2 {
            assert!(!apply_hit(room, &hit(x)));
        }
        room.set_door(hatch, true);
        let saved = JourneySave::snapshot_on_entry(&base, &journey, &current, &default()).unwrap();
        let (mut loaded, _, _, _) = saved.restore(base, catalog, pip).unwrap();
        let room = loaded.land.region.rooms.get_mut(&at).unwrap();
        assert!(room.objects[hatch].opened);
        room.set_door(hatch, false);
        for x in bounds.min.x..bounds.max.x {
            assert_eq!(room.tile(x, bounds.min.y).hp, 60.);
        }
        assert!(!apply_hit(room, &hit(0)));
        assert!(apply_hit(room, &hit(0)));
        assert!(room.objects[hatch].broken);
        assert!((bounds.min.x..bounds.max.x).any(|x| room.tile(x, bounds.min.y).ladder != 0));
        for x in bounds.min.x..bounds.max.x {
            let tile = room.tile(x, bounds.min.y);
            assert!(!tile.solid && tile.opacity == 0. && tile.hp == 0.);
        }
    }

    #[test]
    fn merged_geometry_stops_at_a_cut_and_keeps_a_gap_above_it() {
        let mut room = wall();
        let solid = |t: Tile, _: IVec2| (t.solid && t.hp > 0.).then_some(t.cut);
        assert_eq!(sections(&room, solid).len(), 1);
        for cell in &mut room.tiles[4..8] {
            cell.cut = 2;
        }
        let parts = sections(&room, solid);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].max, ivec2(4, 2));
        assert_eq!(parts[0].cut, 2);
        assert_eq!(parts[1].min, ivec2(0, 2));
    }
}
