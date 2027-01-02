#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use rust_remains::client::Settings;
use std::{error::Error, path::Path};

/// A startup check uses the same menu but never reads or writes user preferences.
fn game(
    directory: &Path,
    profile: &Path,
    language: Option<&str>,
    probe: bool,
) -> Result<bevy::prelude::App, Box<dyn Error>> {
    let settings = if probe {
        Settings::default()
    } else {
        Settings::load(profile)
    };
    let lang = language.unwrap_or(settings.language());
    let mut app = rust_remains::client::application_at(directory, lang, !probe, None)?;
    rust_remains::play::save::enable(&mut app, profile.join("saves"));
    rust_remains::client::enable_title(&mut app, directory, lang)?;
    if !probe {
        settings.enable(&mut app, profile);
    }
    Ok(app)
}

#[cfg(target_arch = "wasm32")]
fn main() {
    #[wasm_bindgen::prelude::wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_name = remainsError)]
        fn report(message: &str);
    }
    std::panic::set_hook(Box::new(|info| report(&info.to_string())));
    // wasm32-unknown-unknown has no OS entropy source for fastrand.
    fastrand::seed(js_sys::Math::random().to_bits());
    match game(Path::new("data"), Path::new("user"), None, false) {
        Ok(mut app) => {
            app.run();
        }
        Err(e) => report(&e.to_string()),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<bevy::prelude::AppExit, Box<dyn Error>> {
    use std::env;

    let started = std::time::Instant::now();
    let probe = env::args().any(|arg| arg == "--check-startup");
    let exe = env::current_exe()?;
    let profile = if probe {
        env::temp_dir().join("rust-remains-startup")
    } else {
        exe.with_file_name("user")
    };
    // Windows release builds have no console. Keep the original hook for
    // stderr when the packager runs the same client with redirected output.
    let log = profile.join("last-panic.txt");
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        if let Some(dir) = log.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(
            &log,
            format!(
                "Rust Remains {}\n{panic}\n{}",
                rust_remains::VERSION_LABEL,
                std::backtrace::Backtrace::force_capture()
            ),
        );
        previous(panic);
    }));
    let skip_training = env::args().any(|arg| arg == "--skip-training");
    let training = !probe && (skip_training || env::args().any(|arg| arg == "--training"));
    let lang =
        env::args().find_map(|s| rust_remains::content::language_code(s.strip_prefix("--")?));
    let local = exe.with_file_name("data");
    let directory = if local.is_dir() {
        local
    } else {
        env::current_dir()?.join(".build/play")
    };
    #[cfg(feature = "coop")]
    let multiplayer = local_campaign(&directory, &profile, lang, probe)?;
    #[cfg(not(feature = "coop"))]
    let multiplayer = None;
    let solo = multiplayer.is_none();
    let mut app = if let Some(app) = multiplayer {
        app
    } else if training {
        let code = lang.unwrap_or(rust_remains::content::LANGUAGES[0]);
        rust_remains::client::application_at(&directory, code, true, Some([4, 1]))?
    } else {
        game(&directory, &profile, lang, probe)?
    };
    if probe {
        eprintln!("application built at {:?}", started.elapsed());
    }
    if solo && skip_training {
        app.insert_resource(rust_remains::play::Loadout::SkipTraining);
    }
    if probe {
        rust_remains::client::check_startup(
            &mut app,
            started,
            env::args().any(|arg| arg == "--skip-tutorial"),
            env::args().any(|arg| arg == "--debug-save"),
        );
    }
    Ok(app.run())
}

#[cfg(all(feature = "coop", not(target_arch = "wasm32")))]
fn local_campaign(
    directory: &Path,
    profile: &Path,
    lang: Option<&str>,
    probe: bool,
) -> Result<Option<bevy::prelude::App>, Box<dyn Error>> {
    use rust_remains::{client::Start, play::save::CoopStart};
    use std::env;
    let value = |name: &str| -> Result<Option<String>, String> {
        let mut args = env::args().skip(1);
        if !args.any(|arg| arg == name) {
            return Ok(None);
        }
        args.next()
            .filter(|arg| !arg.is_empty() && !arg.starts_with("--"))
            .map(Some)
            .ok_or_else(|| format!("missing value for {name}"))
    };
    let factory = env::args().any(|arg| arg == "--coop-factory");
    let host = value("--coop-host")?;
    let guest = value("--coop-guest")?;
    let export = value("--coop-export-dir")?;
    let start = match (factory, host.as_deref(), guest.as_deref()) {
        (false, None, None) => None,
        (true, None, None) => Some(Start::Factory),
        (false, Some(host), Some(guest)) => Some(Start::Campaign {
            host: CoopStart::File(Path::new(host)),
            guest: CoopStart::File(Path::new(guest)),
        }),
        _ => {
            return Err("use --coop-factory or both --coop-host FILE and --coop-guest FILE".into());
        }
    };
    if export.is_some() && !matches!(start, Some(Start::Campaign { .. })) {
        return Err("--coop-export-dir requires --coop-host and --coop-guest".into());
    }
    let Some(start) = start else { return Ok(None) };
    let settings = if probe {
        Settings::default()
    } else {
        Settings::load(profile)
    };
    let code = lang.unwrap_or(settings.language());
    let seat = value("--seat")?
        .map(|id| id.parse())
        .transpose()?
        .unwrap_or(0);
    let mut app = rust_remains::client::campaign_at(directory, code, !probe, seat, start)?;
    if !probe {
        settings.enable(&mut app, profile);
    }
    if let Some(folder) = export {
        Start::enable_export(&mut app, folder.into());
    }
    Ok(Some(app))
}
