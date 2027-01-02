//! A loose turret keeps one gameplay owner, with two independent bodies.
//! Both worlds build the same hinge at the pivot used by the artwork.
use super::*;

#[derive(Component, Clone)]
#[relationship(relationship_target = GunBarrel)]
pub(crate) struct BarrelOf(pub Entity);

#[derive(Component)]
#[relationship_target(relationship = BarrelOf, linked_spawn)]
pub(crate) struct GunBarrel(Entity);

impl GunBarrel {
    pub(crate) fn entity(&self) -> Entity {
        self.0
    }
}

pub(super) fn install(app: &mut App) {
    app.add_systems(
        FixedPostUpdate,
        (
            drive.before(capture).before(PhysicsSystems::First),
            remember
                .after(PhysicsSystems::Last)
                .before(contacts)
                .before(contacts_free)
                .run_if(any_with_component::<BarrelOf>),
        ),
    );
}

// Build both bodies in the same command flush. Room entry can happen
// after the last fixed step, and a saved pose can differ from the map.
pub(in crate::play) fn assemble(
    entity: &mut bevy::ecs::system::EntityCommands,
    obj: &crate::room::Object,
) {
    let mount = obj.actor.as_ref().unwrap().mount.unwrap();
    let pivot = obj.barrel_pivot();
    let collider = obj.barrel_collider();
    let mass = obj.mass;
    entity.queue(move |mut base_entity: EntityWorldMut| {
        let owner = base_entity.id();
        let resting = base_entity.contains::<rest::Pose>();
        let pos = *base_entity.get::<Position>().unwrap();
        let rot = *base_entity.get::<Rotation>().unwrap();
        let v = *base_entity.get::<LinearVelocity>().unwrap();
        let w = *base_entity.get::<AngularVelocity>().unwrap();
        let housing = base_entity.get::<Collider>().unwrap();
        let base = housing.shape().mass_properties(1.);
        let tube = collider.shape().mass_properties(1.);
        let density = mass / (base.mass() + tube.mass());
        let barrel_mass = density * tube.mass();
        base_entity.insert(Mass(mass - barrel_mass));

        let position = Position(pos.0 + rot * pivot);
        let angle = rot * Rotation::radians(mount.barrel_angle);
        let spin = w.0 + mount.barrel_spin;
        let hinge_velocity = v.0 + (rot * (pivot - base.local_com)).perp() * w.0;
        base_entity.world_scope(|world| {
            let mut barrel = world.spawn((
                BarrelOf(owner),
                Layer::movable(collider),
                Mass(barrel_mass),
                ColliderDensity(density),
                position,
                angle,
                LinearVelocity(hinge_velocity + (angle * tube.local_com).perp() * spin),
                AngularVelocity(spin),
                GravityScale(1.),
                LinearDamping(0.),
                AngularDamping(0.),
                impact::BarrelMotion {
                    previous_base: v.0,
                    ..default()
                },
            ));
            if resting {
                barrel.insert(rest::Pose(position, angle));
            }
            let id = barrel.id();
            world.spawn((
                ChildOf(id),
                RevoluteJoint::new(owner, id)
                    .with_local_anchor1(pivot)
                    .with_local_anchor2(Vec2::ZERO),
                JointCollisionDisabled,
                JointDamping {
                    linear: 0.,
                    angular: 8.,
                },
            ));
        });
    });
}

// Translate both parts on a throw, kick or change of grip. Never copy
// rotations or cancel the tip's own velocity after it hits the ground.
fn drive(
    mut commands: Commands,
    mounts: Query<
        (
            &LinearVelocity,
            &CollisionLayers,
            &GravityScale,
            &LinearDamping,
            &AngularDamping,
        ),
        Without<BarrelOf>,
    >,
    mut barrels: Query<(
        Entity,
        &BarrelOf,
        &impact::BarrelMotion,
        &mut LinearVelocity,
        &CollisionLayers,
        &mut GravityScale,
        &mut LinearDamping,
        &mut AngularDamping,
    )>,
) {
    for (entity, owner, motion, mut v, layers, mut scale, mut drag, mut angular) in &mut barrels {
        let (base, mask, gravity, linear, spin_drag) = mounts.get(owner.0).unwrap();
        if base.0 != motion.previous_base {
            v.0 += base.0 - motion.previous_base;
        }
        if layers != mask {
            commands.entity(entity).insert(*mask);
        }
        scale.set_if_neq(*gravity);
        drag.set_if_neq(*linear);
        angular.set_if_neq(*spin_drag);
    }
}

fn remember(
    mut room: ResMut<Room>,
    mounts: Query<(&Prop, &Rotation, &LinearVelocity, &AngularVelocity)>,
    mut barrels: Query<(
        &BarrelOf,
        &Rotation,
        &AngularVelocity,
        &mut impact::BarrelMotion,
    )>,
) {
    for (owner, angle, spin, mut motion) in &mut barrels {
        let (prop, rot, v, w) = mounts.get(owner.0).unwrap();
        motion.previous_base = v.0;
        let mount = room.objects[prop.0]
            .actor
            .as_mut()
            .unwrap()
            .mount
            .as_mut()
            .unwrap();
        mount.barrel_angle = (rot.inverse() * *angle).as_radians();
        mount.barrel_spin = spin.0 - w.0;
    }
}
