//! Landing impacts. Terrain receives a single blow at the actual support
//! plane. Creatures remain traversable during the downward sweep.
use super::*;
use crate::creature::{Brain, CreatureData, Group, Intangible, Relation, Senses};

// Unit.destroyWall sends a 50-point landing hit. Location.hitTile rejects
// protected tiles before converting the landing into an ordinary impact.
pub(super) fn floor(
    room: Res<Room>,
    actors: Query<(&Player, &Vitals)>,
    mut walls: MessageWriter<crate::breakable::WallHit>,
) {
    for (player, stats) in &actors {
        if player.landing_speed <= 15. * SPEED_UNIT
            || player.swimming
            || player.hovering().is_some()
            || player.support != Some(crate::terrain::Support::Ground)
            || !stats.active()
        {
            continue;
        }
        for cell in landing_tiles(&room, player) {
            walls.write(crate::breakable::WallHit {
                impulse: bevy::prelude::Vec2::ZERO,
                decal: 4,
                audible: true,
                cell,
                point: None,
                damage: 50.,
            });
        }
    }
}

fn landing_tiles<'a>(room: &'a Room, actor: &Player) -> impl Iterator<Item = IVec2> + 'a {
    let feet = actor.feet;
    let row = feet.y.ceil() as i32 - 1;
    let columns = crate::terrain::body_columns(feet.x, actor.size(room).x);
    columns.filter_map(move |x| {
        let tile = room.tile(x, row);
        let top = (row + 1) as f32 - f32::from(tile.cut) * 0.25;
        (tile.solid && top == feet.y && tile.hp > 0. && tile.threshold <= 0.)
            .then_some(ivec2(x, row))
    })
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled underground rooms"]
fn stomp_floor_hits_both_weak_planks_but_not_protected_tiles() {
    let mut region: crate::room::Region = crate::content::test_game().decode("region").unwrap();
    let mut room = region.rooms.remove(&[0, 2, 0]).unwrap();
    let actor = Player::new(vec2(6., 20.));
    let cells = landing_tiles(&room, &actor).collect::<Vec<_>>();
    assert_eq!(cells, [ivec2(5, 19), ivec2(6, 19)]);
    let left = (19 * room.columns + 5) as usize;
    room.tiles[left].hp = 100.;
    assert_eq!(landing_tiles(&room, &actor).count(), 2);
    for (hp, threshold) in [(0., 0.), (1., 1.), (40., 10.)] {
        room.tiles[left].hp = hp;
        room.tiles[left].threshold = threshold;
        assert_eq!(
            landing_tiles(&room, &actor).collect::<Vec<_>>(),
            [ivec2(6, 19)]
        );
    }
    room.tiles[left + 1].cut = 1;
    assert_eq!(landing_tiles(&room, &actor).count(), 0);
}

// Trace feet relative to the moving body. Test horizontal overlap at the
// crossing, excluding side contact and subsequent ticks inside the body.
fn crossed_top(from: Vec2, to: Vec2, width: f32, body: Vec2) -> bool {
    let top = body.y * 0.5;
    if from.y < top || to.y >= top {
        return false;
    }
    let t = (from.y - top) / (from.y - to.y);
    from.lerp(to, t).x.abs() * 2. < width + body.x
}

// Sweep the width of the hooves across the same articulated outline as a shot.
// A side contact or a second step already inside it is not a new landing.
pub(super) fn crossed_mount(
    obj: &crate::room::Object,
    rotation: Rotation,
    from: Vec2,
    to: Vec2,
    width: f32,
) -> bool {
    use avian2d::parry::{
        math::Pose,
        query::{ShapeCastOptions, cast_shapes},
        shape::Segment,
    };
    let edge = Vec2::X * (width * 0.5);
    let bounds = obj.body_bounds(rotation);
    if (from.min(to) - edge).cmpgt(bounds.max).any()
        || (from.max(to) + edge).cmplt(bounds.min).any()
    {
        return false;
    }
    cast_shapes(
        &Pose::from_translation(from),
        to - from,
        &Segment::new(-edge, edge),
        &Pose::new(Vec2::ZERO, rotation.as_radians()),
        Vec2::ZERO,
        obj.complete_collider().shape().as_ref(),
        ShapeCastOptions::with_max_time_of_impact(1.),
    )
    .expect("valid mount and foot segment")
    .is_some_and(|hit| hit.time_of_impact > 0. && hit.normal1.y < 0.)
}

fn damage(down: f32, target_vy: f32) -> f32 {
    let speed = (down + target_vy) / SPEED_UNIT;
    if speed > 5. { speed * 1.5 } else { 0. }
}

fn can_stomp(relation: Relation, forced: bool) -> bool {
    match relation {
        Relation::Rival => true,
        Relation::Neutral => forced,
        Relation::Allied => false,
    }
}

pub(super) fn step(
    mut commands: Commands,
    (room, story): (Res<Room>, Res<StoryState>),
    passive: Query<
        (
            Entity,
            &Prop,
            &Position,
            Option<&LinearVelocity>,
            Option<&Rotation>,
        ),
        (
            Or<(
                With<crate::creature::Ailments>,
                With<crate::creature::Turret>,
            )>,
            Without<Brain>,
            Without<Intangible>,
        ),
    >,
    (data, pip, catalog): (
        Res<CreatureData>,
        Res<crate::pip_data::PipData>,
        Res<Catalog>,
    ),
    time: Res<Time<Fixed>>,
    players: Query<(&PlayerId, &Player, &Vitals, &Senses)>,
    mut targets: strike::ImpactBodies,
) {
    for (&owner, actor, vitals, senses) in &players {
        if story.controls(owner) {
            continue;
        }
        let down = actor.landing_speed.max(-actor.velocity.y);
        if !vitals.active()
            || down <= 0.
            || actor.feet.y >= actor.previous.y
            || actor.swimming
            || actor.ladder != 0
            || actor.hovering().is_some()
        {
            continue;
        }
        let width = actor.size(&room).x;
        let support_hit = |commands: &mut Commands, target, raw| {
            let mut effects = strike::HitEffects::plain();
            effects.owner = owner;
            strike::support_impact(
                commands,
                target,
                actor.feet,
                Vec2::ZERO,
                (raw, 2),
                0.,
                effects,
            );
        };
        // Practice targets have no awareness to pacify. Torn mounts are inert
        // bodies, so hitting one never requires an intentional stomp.
        let practice = can_stomp(
            Group::Player.relation(Group::TrainingTargets),
            actor.force_stomp,
        );
        for (entity, prop, center, velocity, rotation) in &passive {
            let obj = &room.objects[prop.0];
            if !(obj.severed() || practice && obj.kind == Kind::Training) || !obj.combat_target() {
                continue;
            }
            let v = velocity.map_or(Vec2::ZERO, |v| v.0);
            let raw = damage(down, v.y);
            if raw <= 0. {
                continue;
            }
            let from = actor.previous - center.0 + v * time.delta_secs();
            let to = actor.feet - center.0;
            let landed = if obj.severed() {
                crossed_mount(obj, rotation.copied().unwrap_or_default(), from, to, width)
            } else {
                crossed_top(from, to, width, obj.size.into())
            };
            if landed {
                support_hit(&mut commands, entity, raw);
            }
        }
        for mut unit in &mut targets {
            let (live, size) = match unit.remains {
                Some(body) if body.intact() => (None, body.size),
                None if unit.health.alive() => {
                    let obj = &room.objects[unit.prop.0];
                    if !obj.enabled {
                        continue;
                    }
                    (Some(obj), obj.size.into())
                }
                _ => continue,
            };
            let center = unit.position.0;
            let raw = damage(down, unit.brain.velocity().y);
            let from = actor.previous - unit.brain.previous_center();
            if raw <= 0. || !crossed_top(from, actor.feet - center, width, size) {
                continue;
            }
            let Some(obj) = live else {
                support_hit(&mut commands, unit.entity, raw);
                continue;
            };
            let species = &data.entries[&obj.id];
            let Some(group) = Group::of(obj) else {
                continue;
            };
            let provoked = unit.brain.hostility.player(owner);
            let relation = group
                .relation(Group::Player)
                .effective(!obj.is_boss() && senses.pacifies(provoked), provoked);
            if species.stats.faction_for(obj) == 100 || !can_stomp(relation, actor.force_stomp) {
                continue;
            }
            unit.at(center, &room, species, (&pip, &catalog)).stomp(
                &mut commands,
                time.elapsed_secs_f64(),
                raw,
                owner,
            );
        }
    }
}

#[test]
fn downward_crossing_hits_any_size_at_the_same_speed() {
    let rat = vec2(40., 15.) / TILE;
    let width = 50. / TILE;
    let above = vec2(0., rat.y);
    let inside = Vec2::ZERO;
    assert!(crossed_top(above, inside, width, rat));
    assert!(!crossed_top(inside, -above, width, rat));
    assert!(!crossed_top(inside, above, width, rat));
    assert!(!crossed_top(above + Vec2::X * 3., inside, width, rat));
    assert!(crossed_top(Vec2::Y * 4., inside, width, Vec2::splat(5.)));
    let falling = 2. * Player::LAND_SPEED;
    assert_eq!(damage(falling, -falling), 0.);
    assert_eq!(damage(5. * SPEED_UNIT, 0.), 0.);
    assert_eq!(damage(5.5 * SPEED_UNIT, 0.), 8.25);
    assert_eq!(damage(falling, 0.), 15.);
    assert_eq!(damage(falling * 10., 0.), 150.);
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled training room"]
fn socks_allow_automatic_stomps_on_fixed_and_free_dummies() {
    use bevy::ecs::system::RunSystemOnce;
    let game = crate::content::test_game();
    let mut region = crate::content::test_land("rbl");
    let mut room = region.rooms.remove(&[1, 0, 0]).unwrap();
    room.objects.retain(|o| o.kind == Kind::Training);
    assert!(room.objects.iter().any(|o| o.body));
    assert!(room.objects.iter().any(|o| !o.body));
    let mut world = World::new();
    for (i, obj) in room.objects.iter().enumerate() {
        let center = -Vec2::Y * (obj.size[1] * 0.5);
        world.spawn((
            Prop(i),
            Position(center),
            crate::creature::Ailments::default(),
        ));
    }
    let count = room.objects.len();
    let (catalog, pip) = game.test_inventory();
    world.insert_resource(room);
    world.insert_resource(catalog);
    world.insert_resource(pip);
    world.init_resource::<CreatureData>();
    world.init_resource::<StoryState>();
    world.init_resource::<Time<Fixed>>();
    world.init_resource::<Messages<strike::Blow>>();
    let mut player = Player::new(-Vec2::Y * 0.1);
    player.previous = Vec2::Y * 0.1;
    player.velocity.y = -20. * SPEED_UNIT;
    world.spawn((
        PlayerId(1),
        Player::new(Vec2::ZERO),
        Vitals::new(default()),
        Senses::with_socks(),
    ));
    world.spawn((
        PlayerId(2),
        player,
        Vitals::new(default()),
        Senses::with_socks(),
    ));
    world.run_system_once(step).unwrap();
    let owners = world
        .resource_mut::<Messages<strike::Blow>>()
        .drain()
        .map(|hit| hit.effects.owner)
        .collect::<Vec<_>>();
    assert_eq!(owners, vec![PlayerId(2); count]);
}
