//! Validate the exported creature data against animation frames and sounds.
use super::{Result, dimensions};
use rust_remains::{
    creature::{
        Animation, CaptiveArt, Clip, CombatTrack, CreatureData, Effect, Rig, Secretion, Species,
        Stats, TurretSpec,
    },
    room::{Frame, TURRET_PROFILES},
};
use std::{fs, path::Path};

fn captive(path: &Path) -> Result<CaptiveArt> {
    let mut art = CaptiveArt {
        portraits: vec![Vec::new(); 12],
        ..Default::default()
    };
    for row in csv::Reader::from_path(path)?.deserialize() {
        let (kind, variant, end, alpha, glow, x, y, w, h, ax, ay, scale): (
            String,
            usize,
            u16,
            f32,
            f32,
            u32,
            u32,
            u32,
            u32,
            f32,
            f32,
            f32,
        ) = row?;
        if w == 0
            || h == 0
            || !scale.is_finite()
            || scale <= 0.
            || !(0.0..=1.0).contains(&alpha)
            || !(0.0..=1.0).contains(&glow)
        {
            return Err("invalid captive art".into());
        }
        let frame = Frame {
            page: 0,
            rect: [x, y, w, h],
            anchor: [ax, ay],
            scale,
        };
        match kind.as_str() {
            "rear" if usize::from(end) == art.rear.len() + 1 => art.rear.push(frame),
            "door" if usize::from(end) == art.opening.len() + 1 => {
                art.opening.push((frame, alpha, glow))
            }
            "pony" if (1..=art.portraits.len()).contains(&variant) => {
                let poses = &mut art.portraits[variant - 1];
                if end <= poses.last().map_or(0, |p| p.0) {
                    return Err("invalid blink sequence".into());
                }
                poses.push((end, frame));
            }
            _ => return Err("unexpected captive animation frame".into()),
        }
    }
    if art.rear.len() != 3
        || art.portraits.iter().any(Vec::is_empty)
        || art.opening.len() < 2
        || art.opening.last().unwrap().1 != 0.
    {
        return Err("incomplete captive animation".into());
    }
    Ok(art)
}

pub(super) fn compile(
    scene: &Path,
    art: &Path,
    sound_dir: &Path,
    pip: &rust_remains::pip_data::PipTable,
) -> Result<Vec<u8>> {
    let dir = art.join("creatures");
    // Artwork.load gives precedence to vector canvases. Resolve sizes with
    // that same rule, independently of the species' AI and animation rig.
    let mut sizes = std::collections::BTreeMap::new();
    for (path, width, height) in
        super::read::<(String, u32, u32)>(&art.with_file_name("vector-assets.csv"))?
    {
        let id = path.trim_end_matches(".png").to_owned();
        if sizes.insert(id, [width, height]).is_some() {
            return Err(format!("duplicate vector canvas {path}").into());
        }
    }
    let canvas = |path: &str| -> Result<[u32; 2]> {
        match sizes.get(path) {
            Some(&size) => Ok(size),
            None => dimensions(&art.join(format!("{path}.png"))),
        }
    };
    for icon in pip.bestiary.iter().filter_map(|entry| entry.icon.as_ref()) {
        let size = canvas(&icon.path)?;
        if (0..2).any(|i| icon.origin[i] < 0. || icon.origin[i] + icon.size[i] > size[i] as f32) {
            return Err(format!("invalid portrait bounds {}", icon.path).into());
        }
    }
    let mut data = rust_remains::creature::CreatureTable {
        captive: captive(&dir.join("captive.csv"))?,
        ..Default::default()
    };
    for row in csv::Reader::from_path(dir.join("turrets.csv"))?.deserialize::<TurretSpec>() {
        let spec = row?;
        fs::metadata(sound_dir.join(format!("{}.wav", spec.sound)))?;
        data.turrets.insert(spec.id.clone(), spec);
    }
    for row in csv::Reader::from_path(dir.join("effects.csv"))?.deserialize::<Effect>() {
        let effect = row?;
        let size = dimensions(&dir.join(format!("{}.png", effect.id)))?;
        if !(1..=effect.count).contains(&effect.columns) || effect.atlas_size() != size {
            return Err(format!("effect dimensions: {}", effect.id).into());
        }
        if effect.minliv <= 0.
            || effect.anim > 2
            || !effect.frame_step.is_finite()
            || effect.frame_step <= 0.
            || effect.alph > 1
            || !(0.0..=1.0).contains(&effect.rsc)
            || !(0.0..=1.0).contains(&effect.brake)
            || effect.water > 2
            || ![effect.rgrav, effect.rdx, effect.rdy]
                .into_iter()
                .all(f32::is_finite)
            || !matches!(effect.sloy, 2..=4)
        {
            return Err(format!("unsupported particle playback: {}", effect.id).into());
        }
        if data.effects.insert(effect.id.clone(), effect).is_some() {
            return Err("duplicate creature effect".into());
        }
    }
    // These emitters are selected by unit actions, independently of blood type.
    for name in [
        "shmatok",
        "schep",
        "bloat_kap",
        "metal",
        "noise",
        "bum",
        "blood",
        "bloodexpl1",
        "bloodexpl2",
        "bloodexpl3",
        "die_spark",
        "gold_spark",
        "unlock",
        "bubble",
        "stun",
        "discharge",
        "iskr",
        "burn",
        "plakap",
        "krupa",
        "zzz",
        "pole2",
        "magrun",
        "iskr_wall",
        "bur",
        "plav",
    ] {
        if !data.effects.contains_key(name) {
            return Err(format!("missing effect {name}").into());
        }
    }
    for row in csv::Reader::from_path(dir.join("units.csv"))?.deserialize::<Stats>() {
        let stats = row?;
        if rust_remains::creature::Group::of_id(&stats.id).is_none() {
            return Err(format!("missing faction group for {}", stats.id).into());
        }
        if let Some(id) = &stats.death_throw
            && !pip.toss.contains_key(id)
        {
            return Err(format!("unknown death throw {id} for {}", stats.id).into());
        }
        if !(0.0..=1.).contains(&stats.levit_attack)
            || !stats.observ.is_finite()
            || stats.telecolor > 0xff_ffff
            || [stats.hearing, stats.vision, stats.step_height]
                .iter()
                .any(|v| !v.is_finite() || *v < 0.)
        {
            return Err(format!("invalid creature parameters: {}", stats.id).into());
        }
        if [stats.mass, stats.levit_max, stats.levit_accel]
            .iter()
            .any(|v| !v.is_finite() || *v < 0.)
        {
            return Err(format!("invalid levitation parameters: {}", stats.id).into());
        }
        if !stats.bleed.is_finite() || stats.bleed < 0. {
            return Err(format!("invalid bleeding vulnerability: {}", stats.id).into());
        }
        if !stats.max_hp.is_finite()
            || stats.max_hp <= 0.
            || !(0.0..=1.0).contains(&stats.armor_chance)
            || [stats.armor, stats.magic_armor, stats.armor_hp, stats.skill]
                .iter()
                .any(|v| !v.is_finite() || *v < 0.)
        {
            return Err(format!("invalid combat parameters: {}", stats.id).into());
        }
        if !data.effects.contains_key(&stats.blood) {
            return Err(format!("missing effect {}", stats.blood).into());
        }
        let mut sounds = vec![];
        let present = |key: &str| sound_dir.join(format!("{key}.wav")).is_file();
        let silent = matches!(
            stats.rig,
            Rig::Bossraider
                | Rig::Thunderhead
                | Rig::Destr1
                | Rig::Ttur
                | Rig::Dront
                | Rig::Bossencl
                | Rig::Hellhound
                | Rig::Bossnecr
                | Rig::Bossdron
                | Rig::Bossultra
                | Rig::Eqd
                | Rig::Msp
                | Rig::Necros
                | Rig::Bossalicorn
                | Rig::Scythe
                | Rig::Spectre
        );
        if stats.sound.is_empty() && silent {
            // The scripted death effect owns the audio for these units.
        } else if present(&stats.sound) {
            sounds.push(stats.sound.clone());
        } else {
            for i in 1.. {
                let key = format!("{}{i}", stats.sound);
                if !present(&key) {
                    break;
                }
                sounds.push(key);
            }
        }
        if sounds.is_empty() && !silent {
            return Err(format!("missing sound {}", stats.sound).into());
        }
        data.entries.insert(
            stats.id.clone(),
            Species {
                stats,
                projectiles: Vec::new(),
                sounds,
                clips: Default::default(),
            },
        );
    }
    data.fixed_music = super::read(&scene.join("fixed_music.csv"))?;
    for (id, name, priority) in
        super::read::<(String, String, u8)>(&scene.join("combat_music.csv"))?
    {
        if let Some(mount) = data.turrets.get_mut(&id) {
            // UnitTurret's "boss" variant has a music tag, but does not
            // set Unit.boss. Its score still follows the ordinary tail.
            mount.combat_track = Some(CombatTrack {
                name,
                priority,
                boss: false,
            });
            continue;
        }
        let stats = &mut data
            .entries
            .get_mut(&id)
            .ok_or("unknown combat music source")?
            .stats;
        stats.combat_track = Some(CombatTrack {
            name,
            priority,
            boss: matches!(
                stats.rig,
                Rig::Bossraider | Rig::Bossultra | Rig::Bossalicorn | Rig::Bossnecr | Rig::Bossdron
            ),
        });
    }
    for row in csv::Reader::from_path(dir.join("secretions.csv"))?.deserialize::<Secretion>() {
        let drop = row?;
        let size = if drop.punch {
            if drop.frames != 0 || !drop.symbol.is_empty() || drop.lifetime == 0 {
                return Err(format!("invalid WPunch for {}", drop.id).into());
            }
            [0, 0]
        } else {
            dimensions(&dir.join(format!("{}.png", drop.symbol)))?
        };
        if !drop.sound.is_empty() {
            fs::metadata(sound_dir.join(format!("{}.wav", drop.sound)))?;
        }
        if size != [drop.width * drop.frames, drop.height]
            || drop.speed <= 0.
            || drop.delay == 0
            || drop.count == 0
            || drop.pulses == 0
            || drop.stream > 2
            || (!drop.mount.is_empty() && !data.effects.contains_key(&drop.mount))
            || !(0.0..=1.).contains(&drop.effect_chance)
            || (drop.effect.is_none() && (drop.effect_chance != 0. || drop.effect_power != 0.))
            || ![
                drop.acceleration,
                drop.knock,
                drop.penetration,
                drop.pierce,
                drop.crit,
                drop.crit_damage,
                drop.precision,
                drop.destroy,
                drop.radius,
                drop.splash,
                drop.turn,
                drop.tracking_turn,
                drop.guidance,
                drop.effect_power,
            ]
            .into_iter()
            .all(|x| x.is_finite() && x >= 0.)
        {
            return Err(format!("invalid droplet for {}", drop.id).into());
        }
        if drop.id == "turret" {
            let profile = drop
                .model
                .strip_prefix("turret")
                .ok_or("invalid mount")?
                .parse::<u8>()?;
            if !TURRET_PROFILES.contains(&profile)
                || drop.recoil == 0
                || data
                    .turret_shots
                    .insert(usize::from(profile), drop)
                    .is_some()
            {
                return Err(format!("invalid turret profile {profile}").into());
            }
            continue;
        }
        let entry = data
            .entries
            .get_mut(&drop.id)
            .ok_or("unknown droplet source")?;
        entry.projectiles.push(drop);
    }
    if data.turret_shots.len() != TURRET_PROFILES.len() || data.turrets.len() != 6 {
        return Err("incomplete turret models".into());
    }
    let mut motion = csv::Reader::from_path(dir.join("motion.csv"))?;
    for row in motion.deserialize::<(String, Clip, f32, i32)>() {
        let (id, clip, rate, repeat) = row?;
        data.entries
            .get_mut(&id)
            .ok_or("unknown species")?
            .clips
            .insert(
                clip,
                Animation {
                    mounts: Vec::new(),
                    rate,
                    repeat,
                    frames: Vec::new(),
                },
            );
    }
    type FrameRow = (
        String,
        Clip,
        usize,
        u32,
        u32,
        u32,
        u32,
        f32,
        f32,
        f32,
        Option<f32>,
        Option<f32>,
    );
    let mut frames = csv::Reader::from_path(dir.join("frames.csv"))?;
    for row in frames.deserialize::<FrameRow>() {
        let (id, clip, frame, x, y, w, h, ax, ay, scale, mx, my) = row?;
        let anim = data
            .entries
            .get_mut(&id)
            .ok_or("unknown species")?
            .clips
            .get_mut(&clip)
            .ok_or("unregistered creature motion")?;
        if frame != anim.frames.len() + 1 {
            return Err(format!("invalid frame sequence {id}/{clip:?}/{frame}").into());
        }
        match (mx, my) {
            (Some(x), Some(y)) if x.is_finite() && y.is_finite() => anim.mounts.push([x, y]),
            (None, None) => (),
            _ => return Err(format!("invalid mount for {id}/{clip:?}/{frame}").into()),
        }
        anim.frames.push(Frame {
            page: 0,
            rect: [x, y, w, h],
            anchor: [ax, ay],
            scale,
        });
    }
    for (id, species) in &data.entries {
        if species.stats.corpse != species.clips.contains_key(&Clip::Death)
            || !species.stats.water_gravity.is_finite()
            || [species.stats.sit_x, species.stats.sit_y]
                .iter()
                .any(|v| !v.is_finite() || *v <= 0.)
        {
            return Err(format!("invalid corpse data for {id}").into());
        }
        // These vector timelines compile directly from the authored symbols.
        let single_clip = species.stats.fixed
            || species.stats.slime
            || matches!(
                species.stats.rig,
                Rig::Vortex
                    | Rig::Bossultra
                    | Rig::Scythe
                    | Rig::Spectre
                    | Rig::Transmitter
                    | Rig::Thunderhead
                    | Rig::Dront
            );
        let [width, height] = canvas(&format!("creatures/{id}"))?;
        let expected: &[Clip] = if matches!(species.stats.rig, Rig::Ttur | Rig::Dront) {
            if species.projectiles.len() != 6
                || species
                    .projectiles
                    .iter()
                    .any(|shot| shot.capacity == 0 || shot.reload == 0 || shot.mount.is_empty())
            {
                return Err(format!("incomplete airship weapon set for {id}").into());
            }
            &[Clip::Stay]
        } else if species.stats.rig == Rig::Hellhound {
            &[
                Clip::Stay,
                Clip::Sit,
                Clip::Walk,
                Clip::Run,
                Clip::Jump,
                Clip::Laz,
                Clip::Polz,
                Clip::Die,
                Clip::Death,
            ]
        } else if species.stats.rig == Rig::Bossencl {
            if species.projectiles.len() != 1 || !data.effects.contains_key(&species.stats.arm) {
                return Err(format!("incomplete commander equipment for {id}").into());
            }
            &[Clip::Stay, Clip::Fly]
        } else if species.stats.rig == Rig::Encl {
            if (!species.stats.arm.is_empty() && !data.effects.contains_key(&species.stats.arm))
                || (species.stats.grenades > 0)
                    != species.projectiles.iter().any(|s| s.model == "mercgr")
            {
                return Err(format!("incomplete enclave equipment for {id}").into());
            }
            &[
                Clip::Stay,
                Clip::Walk,
                Clip::Trot,
                Clip::Fly,
                Clip::Die,
                Clip::Death,
            ]
        } else if species.stats.rig == Rig::Merc {
            if !data.effects.contains_key(&species.stats.arm)
                || (species.stats.grenades > 0)
                    != species.projectiles.iter().any(|s| s.model == "mercgr")
            {
                return Err(format!("incomplete mercenary attachments for {id}").into());
            }
            &[
                Clip::Stay,
                Clip::Walk,
                Clip::Fly,
                Clip::Jump,
                Clip::Die,
                Clip::Fall,
                Clip::Death,
            ]
        } else if species.stats.rig == Rig::Ranger {
            &[
                Clip::Stay,
                Clip::Walk,
                Clip::Trot,
                Clip::Run,
                Clip::Laz,
                Clip::Jump,
                Clip::Die,
                Clip::Death,
                Clip::Fall,
            ]
        } else if matches!(species.stats.rig, Rig::Dron | Rig::Bossdron) {
            let valid = if species.stats.rig == Rig::Bossdron {
                species
                    .projectiles
                    .iter()
                    .map(|p| p.model.as_str())
                    .eq(["dronmlau", "drongr"])
                    && species.stats.combat_track.as_ref().is_some_and(|m| m.boss)
                    && ["dron1", "dron2"]
                        .iter()
                        .all(|key| data.entries.contains_key(*key))
                    && sound_dir.join("bale_e.wav").is_file()
            } else {
                matches!(species.projectiles.as_slice(), [p] if p.capacity > 0 && p.reload > 0)
                    && sound_dir.join("drone.wav").is_file()
            };
            if !valid {
                return Err(format!("incomplete drone encounter for {id}").into());
            }
            &[Clip::Stay, Clip::Signal]
        } else if species.stats.rig == Rig::Bossnecr {
            if !species
                .projectiles
                .iter()
                .map(|p| p.model.as_str())
                .eq(["necrbullet"])
                || !species.stats.combat_track.as_ref().is_some_and(|m| m.boss)
                || ["magsymbol", "black"]
                    .iter()
                    .any(|key| !data.effects.contains_key(*key))
                || ["zombie7", "zombie8", "zombie9", "necros"]
                    .iter()
                    .any(|key| !data.entries.contains_key(*key))
                || !sound_dir.join("unreal.wav").is_file()
            {
                return Err("incomplete necromancer encounter".into());
            }
            &[
                Clip::Stay,
                Clip::Trot,
                Clip::Run,
                Clip::Jump,
                Clip::Derg,
                Clip::Die,
                Clip::Cast,
            ]
        } else if species.stats.rig == Rig::Bossalicorn {
            if !species.projectiles.iter().map(|p| p.model.as_str()).eq([
                "alilight2",
                "aliblade",
                "alipsy2",
                "alimray",
            ]) || ["visShit3", "telered"]
                .iter()
                .any(|key| !data.effects.contains_key(*key))
                || !data.entries.contains_key("scythe")
                || !sound_dir.join("bale_e.wav").is_file()
            {
                return Err("incomplete blood moon encounter".into());
            }
            &[Clip::Stay, Clip::Fly, Clip::Die]
        } else if species.stats.rig == Rig::Alicorn {
            if species.stats.aspect.is_none()
                || !species.projectiles.iter().any(|s| s.model == "alilight")
                || (species.stats.aspect == Some(rust_remains::creature::Aspect::Psy))
                    != species.projectiles.iter().any(|s| s.model == "alipsy")
            {
                return Err(format!("incomplete spells for {id}").into());
            }
            &[
                Clip::Stay,
                Clip::Walk,
                Clip::Fly,
                Clip::Sit,
                Clip::Polz,
                Clip::Die,
                Clip::Fall,
                Clip::Death,
            ]
        } else if species.stats.rig == Rig::Msp {
            &[Clip::Stay, Clip::Wake, Clip::Walk, Clip::Jump]
        } else if matches!(species.stats.rig, Rig::Roller | Rig::Spritebot) {
            &[Clip::Stay, Clip::Attack]
        } else if species.stats.rig == Rig::Sentinel {
            &[Clip::Stay, Clip::Jump, Clip::Die, Clip::Death]
        } else if species.stats.rig == Rig::Eqd {
            &[
                Clip::Stay,
                Clip::Walk,
                Clip::Trot,
                Clip::Run,
                Clip::Jump,
                Clip::Die,
                Clip::Fall,
                Clip::Death,
            ]
        } else if species.stats.rig == Rig::Robot {
            &[Clip::Stay, Clip::Walk, Clip::Die, Clip::Death]
        } else if species.stats.rig == Rig::Gutsy {
            &[Clip::Stay, Clip::Die, Clip::Death]
        } else if species.stats.rig == Rig::Protect {
            &[
                Clip::Stay,
                Clip::Walk,
                Clip::Trot,
                Clip::Jump,
                Clip::Fly,
                Clip::Die,
                Clip::Fall,
                Clip::Death,
            ]
        } else if species.stats.rig == Rig::Fish {
            &[
                Clip::Stay,
                Clip::Plav,
                Clip::Run,
                Clip::Attack,
                Clip::Die,
                Clip::Death,
            ]
        } else if species.stats.rig == Rig::Bossraider {
            &[
                Clip::Stay,
                Clip::Trot,
                Clip::Run,
                Clip::Jump,
                Clip::Derg,
                Clip::Laz,
                Clip::Plav,
                Clip::Bac,
                Clip::Punch,
                Clip::Kick,
                Clip::Die,
                Clip::Death,
            ]
        } else if single_clip || species.stats.rig == Rig::Necros {
            &[Clip::Stay]
        } else if species.stats.ghoul {
            &[
                Clip::Stay,
                Clip::Walk,
                Clip::Trot,
                Clip::Run,
                Clip::Jump,
                Clip::Dig,
                Clip::Fall,
                Clip::Die,
                Clip::Death,
            ]
        } else if species.stats.pony {
            &[
                Clip::Stay,
                Clip::Trot,
                Clip::Run,
                Clip::Jump,
                Clip::Fall,
                Clip::Derg,
                Clip::Plav,
                Clip::Laz,
                Clip::Die,
                Clip::Death,
            ]
        } else if species.stats.flying && species.clips.contains_key(&Clip::Stay) {
            &[Clip::Stay, Clip::Fly, Clip::Attack, Clip::Die, Clip::Death]
        } else if species.stats.flying {
            if !(0.0..=1.0).contains(&species.stats.rush_chance)
                || species.stats.rush_range <= 0.
                || data.effects["shmatok"].count < 2
            {
                return Err(format!("invalid flight data for {id}").into());
            }
            &[Clip::Fly]
        } else {
            &[Clip::Stay, Clip::Run, Clip::Walk, Clip::Jump, Clip::Plav]
        };
        if expected
            .iter()
            .any(|clip| !species.clips.contains_key(clip))
            || !species.stats.contact_radiation.is_finite()
            || species.stats.contact_radiation < 0.
            || species.projectiles.iter().any(|w| w.punch)
                && (species.projectiles.len() != 1 || !species.clips.contains_key(&Clip::Attack))
            || !species.stats.climb.is_finite()
            || species.stats.climb < 0.
            || species.stats.climb > 0. && !species.clips.contains_key(&Clip::Laz)
            || species.stats.resurrects
                && species
                    .clips
                    .get(&Clip::Die)
                    .is_none_or(|a| a.frames.len() < 20)
            || !matches!(species.stats.rig, Rig::Bossalicorn | Rig::Bossnecr)
                && species.clips.contains_key(&Clip::Die)
                    != species.clips.contains_key(&Clip::Death)
        {
            return Err(format!("missing creature motion for {id}").into());
        }
        for (clip, anim) in &species.clips {
            if (species.stats.frame_mount()
                || matches!(
                    species.stats.rig,
                    Rig::Gutsy | Rig::Dron | Rig::Bossdron | Rig::Fish
                ))
                && !matches!(clip, Clip::Die | Clip::Fall | Clip::Death)
                && anim.mounts.len() != anim.frames.len()
            {
                return Err(format!("missing pose anchors for {id}/{clip:?}").into());
            }
            if anim.frames.is_empty() || anim.repeat >= anim.frames.len() as i32 || anim.rate <= 0.
            {
                return Err(format!("invalid animation {id}/{clip:?}").into());
            }
            for frame in &anim.frames {
                let [x, y, w, h] = frame.rect;
                if x + w > width || y + h > height || w == 0 || h == 0 {
                    return Err(format!("invalid rect {id}/{clip:?}").into());
                }
            }
        }
    }
    let packed = postcard::to_allocvec(&data)?;
    let _: CreatureData = postcard::from_bytes(&packed)?;
    println!("{} creatures, {} bytes", data.entries.len(), packed.len());
    Ok(packed)
}
