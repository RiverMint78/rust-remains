//! Both desktop entry points use the same command and prediction systems.
use super::{coop, seat};
use crate::play::save::CoopStart;
use bevy::prelude::*;

pub enum Start<'a> {
    Factory,
    Campaign {
        host: CoopStart<'a>,
        guest: CoopStart<'a>,
    },
}

impl Start<'_> {
    pub(super) fn install(&self, sim: &mut App) -> Result<(), String> {
        match self {
            Self::Factory => {
                seat::enter_factory(sim)?;
                sim.add_plugins(coop::local_players(2));
            }
            Self::Campaign { .. } => {
                sim.add_plugins((coop::campaign, coop::local::install));
            }
        }
        Ok(())
    }

    pub(super) fn connect(self, world: &mut World) -> Result<(), String> {
        if let Self::Campaign { host, guest } = self {
            host.host(world).map_err(|e| format!("host save: {e}"))?;
            guest.join(world).map_err(|e| format!("guest save: {e}"))?;
            coop::local::connect(world);
        }
        Ok(())
    }

    /// Opt-in desktop test control. Never enable the single-player slot browser.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn enable_export(shell: &mut App, folder: std::path::PathBuf) {
        use super::{Campaign, Seat};
        use bevy::input::keyboard::KeyboardInput;
        shell.add_systems(
            PreUpdate,
            move |mut game: NonSendMut<Campaign>,
                  mut keys: MessageReader<KeyboardInput>,
                  mut windows: Query<(&Seat, &mut Window)>| {
                for key in keys.read() {
                    if key.key_code != KeyCode::F8 || !key.state.is_pressed() || key.repeat {
                        continue;
                    }
                    let Ok((&Seat(id), mut window)) = windows.get_mut(key.window) else {
                        continue;
                    };
                    if !window.focused {
                        continue;
                    }
                    let result = match export(game.sim.world_mut(), id, &folder) {
                        Ok(path) => format!("Saved {}", path.display()),
                        Err(error) => format!("Export failed: {error}"),
                    };
                    window.title = format!("Rust Remains • P{} • {result}", id.0 + 1);
                    eprintln!("{}", window.title);
                }
            },
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn export(
    world: &mut World,
    id: crate::play::PlayerId,
    folder: &std::path::Path,
) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let path = folder.join(format!("coop-p{}-{stamp}.rrsav", id.0 + 1));
    // Reserve the name exclusively. The normal save writer atomically
    // replaces this empty file only after verifying the exported character.
    fs::create_dir_all(folder)?;
    drop(fs::File::create_new(&path)?);
    if let Err(error) = crate::play::save::export_player(world, id, &path) {
        fs::remove_file(&path)?;
        return Err(error.into());
    }
    Ok(path)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
#[ignore = "requires compiled gameplay data"]
fn f8_exports_the_character_bound_to_the_window_once() {
    use super::{Campaign, Seat};
    use crate::play::{
        Journey, PlayPlugin, Vitals,
        save::{self, NewGame},
    };
    use bevy::input::{
        ButtonState, InputPlugin,
        keyboard::{Key, KeyboardInput, NativeKey},
    };
    use std::fs;

    let game = crate::content::test_game();
    let (catalog, pip) = game.test_inventory();
    let mut sim = crate::physics::test_app();
    let region = save::install(&mut sim, game).unwrap();
    let (journey, room) = Journey::enter(region, None).unwrap();
    sim.insert_resource(catalog)
        .insert_resource(pip)
        .insert_resource(game.decode::<crate::pulse::PulseData>("pulse").unwrap())
        .insert_resource(
            game.decode::<crate::creature::CreatureData>("creatures")
                .unwrap(),
        )
        .insert_resource(journey)
        .insert_resource(room)
        .add_plugins((InputPlugin, PlayPlugin, crate::creature::CreaturePlugin));
    let start = Start::Campaign {
        host: CoopStart::New(default()),
        guest: CoopStart::New(NewGame {
            name: "Away".into(),
            ..default()
        }),
    };
    start.install(&mut sim).unwrap();
    sim.finish();
    sim.cleanup();
    sim.update();
    start.connect(sim.world_mut()).unwrap();
    sim.insert_resource(crate::story::StoryState::default());
    let world = sim.world_mut();
    assert_eq!(world.query::<&coop::Client>().iter(world).count(), 2);

    let folder =
        std::path::Path::new(".build/temp/tests").join(format!("f8-{}", fastrand::u64(..)));
    let mut shell = App::new();
    shell.add_message::<KeyboardInput>();
    Start::enable_export(&mut shell, folder.clone());
    let world = shell.world_mut();
    world.insert_non_send(Campaign::new(sim));
    let window = world
        .spawn((
            Seat(coop::GUEST),
            Window {
                focused: true,
                ..default()
            },
        ))
        .id();
    world.run_schedule(PreUpdate);
    assert!(!folder.exists());
    for repeat in [false, true] {
        world.write_message(KeyboardInput {
            window,
            key_code: KeyCode::F8,
            logical_key: Key::Unidentified(NativeKey::Unidentified),
            state: ButtonState::Pressed,
            repeat,
            text: None,
        });
    }
    world.run_schedule(PreUpdate);
    let mut files = fs::read_dir(&folder).unwrap();
    let path = files.next().unwrap().unwrap().path();
    assert!(files.next().is_none());
    drop(files);
    let mut session = world.non_send_mut::<Campaign>();
    let sim = session.sim.world_mut();
    let id = CoopStart::File(&path).join(sim).unwrap();
    coop::with_player(sim, id, |room, actor| {
        assert_eq!(room.get::<Vitals>(actor).unwrap().name, "Away");
    })
    .unwrap();
    fs::remove_file(path).unwrap();
    fs::remove_dir(folder).unwrap();
}
