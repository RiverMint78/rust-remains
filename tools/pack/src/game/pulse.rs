//! Pair the exported visual clips with their SWF registration points.
use super::{Result, dimensions};
use rust_remains::{
    pulse::{Clip, Emitter, PulseData, Visual},
    room::Frame,
};
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path};

#[derive(Deserialize)]
struct Cell {
    key: String,
    frame: usize,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    ax: f32,
    ay: f32,
    scale: f32,
    screen: u8,
}

pub(super) fn compile(work: &Path, art: &Path) -> Result<Vec<u8>> {
    let [width, height] = dimensions(&art.join("pulse.png"))?;
    let mut data = rust_remains::pulse::PulseTable::default();
    let mut clips = BTreeMap::new();
    for row in csv::Reader::from_path(work.join("frames.csv"))?.deserialize::<Cell>() {
        let cell = row?;
        let clip = clips.entry(cell.key.clone()).or_insert(Clip {
            first: data.frames.len(),
            count: 0,
            screen: cell.screen != 0,
        });
        if cell.frame != clip.count + 1
            || clip.first + clip.count != data.frames.len()
            || clip.screen != (cell.screen != 0)
            || cell.width == 0
            || cell.height == 0
            || cell.x + cell.width > width
            || cell.y + cell.height > height
            || cell.scale <= 0.
        {
            return Err(format!("invalid sample {}/{}", cell.key, cell.frame).into());
        }
        data.frames.push(Frame {
            page: 0,
            rect: [cell.x, cell.y, cell.width, cell.height],
            anchor: [cell.ax, cell.ay],
            scale: cell.scale,
        });
        clip.count += 1;
    }
    let lookup = |key: &str| {
        clips
            .get(key)
            .copied()
            .ok_or_else(|| format!("missing effect {key}"))
    };
    for row in csv::Reader::from_path(work.join("effects.csv"))?.deserialize::<Emitter>() {
        let emitter = row?;
        let frames = lookup(&emitter.id)?;
        data.particles.insert(emitter.id.clone(), (frames, emitter));
    }
    for id in [
        "steam", "iskr_bul", "kap", "gilza", "quake", "laser2", "expl", "flare", "iskr",
    ] {
        if !data.particles.contains_key(id) {
            return Err(format!("missing emitter {id}").into());
        }
    }
    let mut markers = csv::Reader::from_path(work.join("emit.csv"))?;
    for row in markers.deserialize::<(String, f32, f32, String, String, u8, u8, u8)>() {
        let (symbol, x, y, sprite, effect, shell, beam, flash) = row?;
        let model = symbol.split('#').next().unwrap();
        let flash = (flash != 0)
            .then(|| lookup(&format!("{model}/flash")))
            .transpose()?;
        let sequence = lookup(&sprite)?;
        // Bullet.popadalo switches kinetic rounds to frame two. Energy
        // weapons use separate, short-lived contact clips.
        let split_impact = matches!(sprite.as_str(), "visualBullet" | "visualRainbow");
        let flight = if split_impact {
            Clip {
                count: 1,
                ..sequence
            }
        } else {
            sequence
        };
        let impact = if split_impact {
            if sequence.count < 2 {
                return Err(format!("missing contact frames on {sprite}").into());
            }
            Some(Clip {
                first: sequence.first + 1,
                count: sequence.count - 1,
                ..sequence
            })
        } else {
            (!effect.is_empty()).then(|| lookup(&effect)).transpose()?
        };
        data.visuals.insert(
            symbol,
            Visual {
                marker: [x, y],
                flash,
                flight,
                impact,
                split_impact,
                shell: shell != 0,
                beam: beam != 0,
            },
        );
    }
    if data.visuals.is_empty() {
        return Err("missing visual markers".into());
    }
    // UnitPet weapons have no inventory model. Their emit points coincide
    // with the mount, even when the flight clip also belongs to a held gun.
    for (symbol, bullet, impact, beam) in [
        ("visphoenix", "visbuldflame", "flame", false),
        ("visowllaser", "visbullaser2", "laser2", true),
    ] {
        data.visuals.insert(
            symbol.into(),
            Visual {
                marker: [0.; 2],
                flash: None,
                flight: lookup(bullet)?,
                impact: Some(lookup(impact)?),
                split_impact: false,
                shell: false,
                beam,
            },
        );
    }
    let packed = postcard::to_allocvec(&data)?;
    let _: PulseData = postcard::from_bytes(&packed)?;
    println!(
        "{} visual markers, {} samples, {} bytes",
        data.visuals.len(),
        data.frames.len(),
        packed.len()
    );
    Ok(packed)
}
