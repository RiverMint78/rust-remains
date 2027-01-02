//! Compile one set of verified source tables into the shared game pack
//! and a separate pack for each language. No loose runtime tables are staged.
use super::{Build, Result};
use rust_remains::{
    content::{self, Pack, Writer},
    pip_data::PipTable,
    room::TILE,
    story::data::Programs,
};
use serde::de::DeserializeOwned;
use std::{fs, io::Read, path::Path};

mod bestiary;
mod consumables;
mod creature;
mod inventory;
mod pip;
mod presentation;
mod pulse;
mod quests;
mod scene;
mod story;

// A standalone edition owns every line. The original tables still describe
// bindings, portraits, text styles and the order of dialogue.
enum Wording {
    Staged,
    Chinese(std::collections::BTreeMap<String, String>),
}

impl Wording {
    fn load(code: &str, catalog: &Path) -> Result<Self> {
        if code != "zh" {
            return Ok(Self::Staged);
        }
        let mut lines = std::collections::BTreeMap::new();
        for (kind, id, text) in read::<(String, String, String)>(catalog)? {
            let key = format!("{kind}/{id}");
            if lines.insert(key.clone(), text).is_some() {
                return Err(format!("duplicate Chinese translation: {key}").into());
            }
        }
        Ok(Self::Chinese(lines))
    }

    fn optional(&mut self, key: &str, staged: Option<String>) -> Option<String> {
        match self {
            Self::Staged => staged,
            Self::Chinese(lines) => lines.remove(key),
        }
    }

    fn line(&mut self, key: &str, staged: String) -> Result<String> {
        self.optional(key, Some(staged))
            .ok_or_else(|| format!("missing Chinese translation: {key}").into())
    }
}

pub(super) fn read<T: DeserializeOwned>(file: &Path) -> Result<Vec<T>> {
    let mut reader =
        csv::Reader::from_path(file).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(reader.deserialize().collect::<csv::Result<_>>()?)
}

// Only the PNG header is needed to check sprite bounds.
fn dimensions(file: &Path) -> Result<[u32; 2]> {
    let mut bytes = [0; 24];
    fs::File::open(file)
        .and_then(|mut stream| stream.read_exact(&mut bytes))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    if &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return Err(format!("invalid image: {}", file.display()).into());
    }
    Ok([16, 20].map(|i| u32::from_be_bytes(bytes[i..i + 4].try_into().unwrap())))
}

// A pickup's screen glow may extend well outside its physical outline.
// All sources of the same drop must agree on the size, including saves.
#[derive(Default)]
struct PickupSizes(std::collections::BTreeMap<String, [f32; 2]>);

impl PickupSizes {
    fn get(&self, id: &str) -> Result<[f32; 2]> {
        self.0
            .get(id)
            .copied()
            .ok_or_else(|| format!("missing pickup dimensions for {id}").into())
    }
}

fn write_language(
    source: &Path,
    output: &Path,
    code: &str,
    programs: &Programs,
    pip: &PipTable,
    catalog: &Path,
) -> Result<()> {
    let mut wording = Wording::load(code, catalog)?;
    let ui = presentation::language(&source.join("scene"), code, &pip.quick_items, &mut wording)?;
    let texts = story::language(
        &source.join(format!("story/{code}.csv")),
        programs,
        &mut wording,
    )?;
    if let Wording::Chinese(lines) = wording
        && let Some(key) = lines.keys().next()
    {
        return Err(format!("unknown Chinese translation: {key}").into());
    }
    fs::create_dir_all(output.join("lang"))?;
    let mut language = Writer::create(output.join(content::language_path(code)))?;
    language.encode("ui", &ui)?;
    language.encode("story", &texts)?;
    language.finish()?;
    println!(
        "{code}: {} tutorial strings and conversations",
        texts.lines.len()
    );
    Ok(())
}

pub fn language(build: &Build, code: &str, catalog: &Path) -> Result<()> {
    let game = Pack::game(&build.play)?;
    write_language(
        &build.reference,
        &build.play,
        code,
        &game.decode("story")?,
        &game.decode("pip")?,
        catalog,
    )
}

pub fn compile(build: &Build) -> Result<()> {
    let source = &build.reference;
    let output = &build.play;
    let scene = source.join("scene");
    let art = source.join("art");
    let sounds = source.join("audio/sounds");
    let quick = read::<String>(&scene.join("quick.csv"))?;
    fs::create_dir_all(output)?;

    let mut game = Writer::create(output.join(content::GAMEPLAY))?;
    let catalog = inventory::compile(source, &mut game)?;
    let (mut pip, pickups) = pip::compile(&scene, &art, &sounds, &catalog, &quick)?;
    let programs = story::compile(source, &sounds, &pip)?;
    game.encode("title", &presentation::title(&art.join("title"))?)?;
    game.encode("story", &programs)?;
    game.add(
        "creatures",
        &creature::compile(&scene, &art, &sounds, &pip)?,
    )?;
    game.add("pulse", &pulse::compile(&source.join("pulse"), &art)?)?;
    game.encode("hud", &presentation::layout(&art, &quick)?)?;
    game.encode("hazards", &presentation::hazards(&art)?)?;
    scene::compile(&scene, &art, &pickups, &mut pip, &mut game)?;
    pip.pickup_sizes = pickups.0;
    game.encode("pip", &pip)?;
    game.finish()?;

    for code in content::LANGUAGES {
        write_language(source, output, code, &programs, &pip, &build.chinese)?;
    }
    #[cfg(feature = "debug-saves")]
    rust_remains::play::save::write_debug_save(output, &catalog, &pip.into())?;
    Ok(())
}
