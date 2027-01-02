//! The simulation progresses independently of render frames.
use bevy::prelude::*;

#[cfg(feature = "physics")]
pub mod breakable;
pub mod catalog;
pub mod content;
#[cfg(feature = "physics")]
pub mod creature;
#[cfg(feature = "client")]
mod cursor;
#[cfg(feature = "client")]
mod equipped;
#[cfg(feature = "client")]
mod held;
pub mod input;
pub mod inventory;
#[cfg(feature = "physics")]
pub mod magazine;
#[cfg(feature = "physics")]
mod motion;
#[cfg(feature = "physics")]
pub mod physics;
#[cfg(feature = "client")]
mod pip;
pub mod pip_data;
#[cfg(feature = "client")]
mod profile;
pub mod progression;
#[cfg(feature = "physics")]
pub mod pulse;

pub const VERSION_LABEL: &str = concat!("v", env!("CARGO_PKG_VERSION"));
pub const SIMULATION_HZ: u32 = 128;

/// Both visible and neighbouring rooms use the same simulation units,
/// collision hooks and pose authority. Sprites never move a rigid body.
#[cfg(feature = "physics")]
pub(crate) struct BodyPhysics;

#[cfg(feature = "physics")]
impl Plugin for BodyPhysics {
    fn build(&self, app: &mut App) {
        use avian2d::physics_transform::PhysicsTransformConfig;
        app.insert_resource(PhysicsTransformConfig {
            transform_to_position: false,
            transform_to_collider_scale: false,
            propagate_before_physics: false,
            ..default()
        })
        .add_plugins(
            avian2d::prelude::PhysicsPlugins::default()
                .with_collision_hooks::<physics::PlatformHooks>(),
        );
    }
}

/// An actor controlled by a second input stream. Physics still sees every body.
#[derive(Component, Clone)]
pub struct RemotePlayer;

/// Local presentation, menus and campaign management follow one seat.
/// Simulation systems that operate on everyone use ordinary Queries.
pub type LocalActor<'w, 's, D, F = ()> = Single<'w, 's, D, (Without<RemotePlayer>, F)>;

#[cfg(test)]
fn local<T: Component>(world: &World) -> &T {
    world.try_query::<&T>().unwrap().single(world).unwrap()
}

#[cfg(test)]
fn local_mut<T: Component<Mutability = bevy::ecs::component::Mutable>>(
    world: &mut World,
) -> Mut<'_, T> {
    world.query::<&mut T>().single_mut(world).unwrap()
}

pub struct SimulationPlugin;

/// Most per-frame queries are too small to amortize a worker handoff.
/// Room painting, asset loading and the render thread stay independent.
pub fn frame_tasks() -> bevy::app::TaskPoolPlugin {
    let mut tasks = bevy::app::TaskPoolPlugin::default();
    tasks.task_pool_options.compute.max_threads = 1;
    tasks
}

fn serial_executor(schedule: &mut Schedule) {
    schedule.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
}

impl Plugin for SimulationPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(feature = "physics")]
        app.add_plugins(BodyPhysics);

        app.edit_schedule(First, serial_executor)
            .edit_schedule(PreUpdate, serial_executor)
            .edit_schedule(FixedFirst, serial_executor)
            .edit_schedule(FixedPreUpdate, serial_executor)
            .edit_schedule(FixedUpdate, serial_executor)
            .edit_schedule(FixedPostUpdate, serial_executor)
            .edit_schedule(FixedLast, serial_executor)
            .edit_schedule(Update, serial_executor)
            .edit_schedule(PostUpdate, serial_executor)
            .edit_schedule(Last, serial_executor)
            .add_plugins(input::ControlsPlugin)
            .insert_resource(Time::<Fixed>::from_hz(f64::from(SIMULATION_HZ)))
            .add_systems(FixedUpdate, inventory::advance_switches);
    }
}
#[cfg(feature = "client")]
pub mod checkpoint;
#[cfg(feature = "client")]
pub mod client;
#[cfg(feature = "client")]
mod hud;
pub mod motor;
#[cfg(feature = "physics")]
pub mod options;
#[cfg(feature = "physics")]
pub mod play;
pub mod room;
#[cfg(feature = "client")]
pub mod sound;
#[cfg(feature = "physics")]
pub mod story;
pub mod terrain;
#[cfg(feature = "client")]
pub mod vector;

#[cfg(feature = "client")]
#[test]
fn gameplay_schedules_initialize_without_access_conflicts() {
    use bevy::{
        ecs::schedule::Schedules,
        shader::{Shader, ShaderLoader},
    };

    // Validate Bevy's actual system parameters and ordering edges. Don't
    // create a window, run a frame, load a region or touch player saves.
    let mut app = App::new();
    // Pip-Buck registers an embedded UI shader for the display stand.
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Shader>()
        .init_asset_loader::<ShaderLoader>();
    app.add_plugins((
        SimulationPlugin,
        play::PlayPlugin,
        play::sats::SatsView,
        creature::CreaturePlugin,
        story::StoryPlugin,
        story::StoryView,
        checkpoint::CheckpointPlugin,
        hud::HudPlugin,
        pip::PipPlugin { watch_focus: false },
    ));
    let world = app.world_mut();
    let labels: Vec<_> = world
        .resource::<Schedules>()
        .iter()
        .map(|(_, schedule)| schedule.label())
        .collect();
    for label in labels {
        world.schedule_scope(label, |world, schedule| {
            schedule.initialize(world).unwrap();
        });
    }
}
