//! Validate tutorial actions and compile localizable spans outside the client.
use super::{Result, Wording, read};
use StoryCommand as Cmd;
use rust_remains::{room::Effect, story::data::*};
use serde::Deserialize;
use std::{fs, path::Path};

#[derive(Deserialize)]
struct Command {
    script: String,
    frames: u16,
    action: String,
    value: String,
    target: String,
    index: String,
    option: u8,
}

#[derive(Deserialize)]
struct Dialogue {
    actor: String,
    id: String,
    trigger: String,
    prev: String,
    land: String,
    quest: String,
    sub: Option<u8>,
    lvl: Option<u32>,
    barter: Option<u8>,
    armor: String,
    imp: Option<u8>,
    hidden: u8,
}

fn speakers(source: &Path, data: &mut Programs) -> Result<()> {
    type Actor = (String, u8, String, Option<String>, Option<String>, u8);
    for row in csv::Reader::from_path(source.join("speakers.csv"))?.deserialize::<Actor>() {
        let (actor, fixed, topic_action, idle_action, fallback, layer) = row?;
        let fallback = fallback.map(|id| format!("npc/{actor}/{id}"));
        if let Some(script) = &fallback
            && !data.scripts.contains_key(script)
        {
            return Err(format!("missing fallback dialogue for {actor}").into());
        }
        let speaker = Speaker {
            fixed_facing: fixed != 0,
            behind_units: match layer {
                1 => true,
                2 => false,
                _ => return Err(format!("invalid speaker layer for {actor}").into()),
            },
            topic_action: format!("gui/{topic_action}"),
            idle_action: idle_action.map(|key| format!("gui/{key}")),
            fallback,
            conversations: Vec::new(),
        };
        if data.speakers.insert(actor.clone(), speaker).is_some() {
            return Err(format!("duplicate speaker {actor}").into());
        }
    }
    for row in csv::Reader::from_path(source.join("conversations.csv"))?.deserialize::<Dialogue>() {
        let d = row?;
        let speaker = data.speakers.get_mut(&d.actor).ok_or("missing speaker")?;
        let script = format!("npc/{}/{}", d.actor, d.id);
        let first = data.scripts.get(&script).and_then(|steps| {
            steps
                .iter()
                .map(|step| &step.action)
                .find(|action| !matches!(action, Action::Command(Cmd::Music(..))))
        });
        if !matches!(first, Some(Action::Dialog(id)) if *id == d.id) {
            return Err(format!("missing opening dialogue for {script}").into());
        }
        let mut requires = Vec::new();
        let mut excludes = vec![format!("dial_{}", d.id)];
        if !d.trigger.is_empty() {
            requires.extend(d.trigger.split('|').map(str::to_owned));
        }
        if !d.prev.is_empty() {
            requires.push(format!("dial_{}", d.prev));
        }
        if !d.land.is_empty() {
            requires.push(format!("openland_{}", d.land));
        }
        if !d.quest.is_empty() {
            excludes.push(format!("quest/{}/done", d.quest));
            // NPC.check looks at visibility, including steps the player
            // already completed. The topic and quest each own their end flag.
            if let Some(n) = d.sub
                && d.hidden != 0
            {
                requires.push(format!("quest/{}/{n}/visible", d.quest));
            }
            requires.push(d.quest);
        }
        speaker.conversations.push(Conversation {
            script,
            important: d.imp.unwrap_or_default() != 0,
            level: d.lvl.unwrap_or_default(),
            barter: d.barter.unwrap_or_default(),
            armor: d.armor,
            requires,
            excludes,
        });
    }
    // NPC.check returns the first matching topic in source order. The
    // importance flag changes its icon only.
    Ok(())
}

#[derive(Deserialize)]
struct Pulse {
    visual: String,
    symbol: String,
}

#[derive(Deserialize)]
struct TextRow {
    id: String,
    portrait: String,
    push: u8,
    mode: u8,
    text: String,
    s1: String,
    s2: String,
    s3: String,
    s4: String,
    s5: String,
    importance: u8,
    title: String,
    unfiltered: Option<String>,
}

fn parts(mut text: &str, keys: [&str; 5]) -> Result<Box<[Part]>> {
    let mut result = Vec::new();
    while let Some(i) = text.find(['[', '@']) {
        if i != 0 {
            result.push(Part::Text(text[..i].into()));
        }
        text = &text[i..];
        if text.starts_with('[') {
            let end = text.find(']').ok_or("unterminated highlight")?;
            result.push(Part::Highlight(text[1..end].into()));
            text = &text[end + 1..];
        } else if let Some(tail) = text.strip_prefix("@lp") {
            result.push(Part::Name);
            text = tail;
        } else if let Some(&digit @ b'1'..=b'5') = text.as_bytes().get(1) {
            let key = keys[(digit - b'1') as usize];
            if key.is_empty() {
                return Err(format!("missing key for {text}").into());
            }
            result.push(Part::Binding(key.into()));
            text = &text[2..];
        } else {
            return Err(format!("unknown placeholder in {text}").into());
        }
    }
    if !text.is_empty() {
        result.push(Part::Text(text.into()));
    }
    Ok(result.into_boxed_slice())
}

pub(super) fn language(path: &Path, data: &Programs, wording: &mut Wording) -> Result<Texts> {
    let mut texts = Texts::default();
    for row in csv::Reader::from_path(path)?.deserialize::<TextRow>() {
        let mut r = row?;
        let index = texts.lines.get(&r.id).map_or(0, Vec::len);
        let key = format!("{}/{index}", r.id);
        r.text = wording.line(&format!("story/{key}"), r.text)?;
        if let Some(name) = r.id.strip_prefix("key/") {
            texts.mouse.insert(name.into(), r.text);
            continue;
        }
        if !r.portrait.is_empty() && !data.layout.contains_key(&format!("face_{}", r.portrait)) {
            return Err(format!("missing portrait {}", r.portrait).into());
        }
        if r.importance > 0 {
            r.title = wording.line(&format!("story/{}/title", r.id), r.title)?;
            if r.title.is_empty() || texts.notes.contains_key(&r.id) {
                return Err(format!("missing or duplicate note title for {}", r.id).into());
            }
            texts.notes.insert(r.id.clone(), (r.importance, r.title));
        }
        let lines = texts.lines.entry(r.id).or_default();
        if r.push != 0 && lines.is_empty() {
            return Err("cannot append to an empty dialogue".into());
        }
        let keys: [&str; 5] = [&r.s1, &r.s2, &r.s3, &r.s4, &r.s5];
        lines.push(Line {
            portrait: r.portrait,
            append: r.push != 0,
            info: r.mode != 0,
            parts: parts(&r.text, keys)?,
            unfiltered: wording
                .optional(&format!("story_raw/{key}"), r.unfiltered)
                .as_deref()
                .map(|s| parts(s, keys))
                .transpose()?,
        });
    }
    for id in &data.initial_notes {
        if !texts.notes.contains_key(id) {
            return Err(format!("{}: missing initial note {id}", path.display()).into());
        }
    }
    for step in data.scripts.values().flatten() {
        let (id, i) = match &step.action {
            Action::Line(id, i) => (id, *i),
            Action::Dialog(id)
            | Action::Message(id, _)
            | Action::Command(Cmd::Actor(_, ActorAction::Say(id))) => (id, 0),
            _ => continue,
        };
        if texts.lines.get(id).is_none_or(|lines| i >= lines.len()) {
            return Err(format!("{}: missing {id}/{i}", path.display()).into());
        }
    }
    Ok(texts)
}

/// Encounter and completion markers can occur on either side of travel.
/// Bind them once at pack time, preserving the delay of every source step.
fn bind_transfer(script: &mut [Step]) {
    if !script
        .iter()
        .any(|s| matches!(s.action, Action::Command(Cmd::GoToLand { .. })))
    {
        return;
    }
    let mut flag = None;
    let mut completed = false;
    for step in &mut *script {
        match &mut step.action {
            Action::Command(Cmd::Trigger(key, value))
                if key.starts_with("encounter_") && value == "1" =>
            {
                flag.get_or_insert_with(|| std::mem::take(key));
            }
            Action::Command(Cmd::Passed) => completed = true,
            _ => continue,
        }
        step.action = Action::Wait;
    }
    for step in script {
        if let Action::Command(Cmd::GoToLand {
            encounter, passed, ..
        }) = &mut step.action
        {
            *encounter = flag.clone();
            *passed = completed;
        }
    }
}

#[test]
fn travel_owns_adjacent_story_markers_without_skipping_time() {
    let mut script = [
        Cmd::Trigger("encounter_post".into(), "1".into()),
        Cmd::GoToLand {
            id: "random_encl".into(),
            quick: false,
            encounter: None,
            passed: false,
        },
        Cmd::Passed,
    ]
    .map(|cmd| Step {
        frames: 3,
        action: Action::Command(cmd),
    });
    bind_transfer(&mut script);
    assert!(script.iter().all(|step| step.frames == 3));
    assert!(matches!(&script.map(|step| step.action), [
        Action::Wait,
        Action::Command(Cmd::GoToLand { encounter: Some(flag), passed: true, .. }),
        Action::Wait,
    ] if flag == "encounter_post"));
}

pub(super) fn compile(
    reference: &Path,
    sounds: &Path,
    pip: &rust_remains::pip_data::PipTable,
) -> Result<Programs> {
    let source = reference.join("story");
    let art = reference.join("art");
    let mut data = Programs {
        initial_notes: read(&source.join("initial_notes.csv"))?,
        ..Programs::default()
    };
    for row in csv::Reader::from_path(source.join("commands.csv"))?.deserialize::<Command>() {
        let c = row?;
        let action = match c.action.as_str() {
            "-" if c.frames > 0 => Action::Wait,
            "dam" if !c.target.is_empty() => Action::Command(Cmd::Apply(Effect::Damage(
                c.target,
                c.value.parse::<u32>()? as f32,
            ))),
            "black" => Action::Black(c.value.parse()?),
            "dblack" => Action::Fade(c.value.parse::<f32>()? / 100.),
            "speceffect" => Action::SceneColor(scene_color(c.index.parse()?)?),
            "locon" => Action::Command(Cmd::PowerOn),
            "locoff" => Action::Command(Cmd::PowerOff),
            "trus" => Action::Command(Cmd::Quake(c.value.parse()?)),
            "vsos" if !c.target.is_empty() => Action::Command(Cmd::Pull(c.target)),
            "alicorn" => Action::Command(Cmd::Alicorn(c.value.parse::<i32>()? > 0)),
            "armor" => Action::Command(Cmd::Armor(c.value)),
            "music_rep" => Action::GoodMusic(c.value),
            "scene" if c.value.is_empty() => Action::Scene(None),
            "scene" => {
                // World.showScene starts the child at frame n. Each child has
                // a different set of stop() markers in its AS frame scripts.
                let frame = if c.index.is_empty() {
                    1
                } else {
                    c.index.parse()?
                };
                let (scene, stop) = match (c.value.as_str(), frame) {
                    ("thunder1", 1) => (Scene::Thunder1, 210),
                    ("thunder2", 1) => (Scene::Thunder2, 2),
                    ("thunder2", 3) => (Scene::Thunder2, 31),
                    ("thunder3", 1) => (Scene::Thunder3, 2),
                    ("thunder3", 3) => (Scene::Thunder3, 50),
                    ("thunder3", 51) => (Scene::Thunder3, 270),
                    (key, n) => return Err(format!("unknown scene segment {key}/{n}").into()),
                };
                Action::Scene(Some(SceneClip { scene, frame, stop }))
            }
            "endgame" => Action::Endgame,
            "gameover" => Action::Scene(Some(SceneClip {
                scene: Scene::GameOver,
                frame: 1,
                stop: 1,
            })),
            "wait" if matches!(c.script.as_str(), "endgame" | "gameover") => Action::ReadEnding,
            "gui on" | "gui off" => Action::Hud(c.action == "gui on"),
            "control on" | "control off" => Action::Control(c.action == "control on"),
            "anim" => Action::Animation(
                match c.value.as_str() {
                    "die" => Motion::Die,
                    "res" => Motion::Res,
                    x => return Err(format!("unsupported animation {x}").into()),
                },
                c.option != 0,
            ),
            "mess" => Action::Message(c.value, c.option != 0),
            "dial" => Action::Line(c.value, c.index.parse()?),
            "dialog" => Action::Dialog(c.value),
            "landlevel" => Action::LandLevel(c.value, c.index.parse()?),
            "music" if matches!(c.index.as_str(), "" | "0" | "-1") => {
                Action::Command(Cmd::Music(c.value, None))
            }
            "music" => Action::Command(Cmd::Music(c.value, Some(c.index.parse()?))),
            "on" => Action::Command(Cmd::SetActive(c.target, true)),
            "off" => Action::Command(Cmd::SetActive(c.target, false)),
            "unlock" => Action::Command(Cmd::Unlock(c.target)),
            "check" if !c.target.is_empty() => Action::Command(Cmd::Apply(Effect::Check(c.target))),
            "fraction" if !c.target.is_empty() => {
                Action::Command(Cmd::Apply(Effect::Fraction(c.target, c.value.parse()?)))
            }
            "alarm" if c.target.is_empty() => Action::Command(Cmd::Apply(Effect::Alarm)),
            "tame" if !c.target.is_empty() => Action::Command(Cmd::Tame(c.target)),
            "open" | "close" => Action::Command(Cmd::SetOpen(c.target, c.action == "open")),
            "move1" | "move3" if !c.target.is_empty() => Action::Command(Cmd::MoveToEnd(c.target)),
            "allact" => Action::Command(Cmd::Group(
                c.index,
                GroupAction::named(&c.value)
                    .ok_or_else(|| format!("unknown group action {}", c.value))?,
            )),
            "eff" if c.option == 0 => Action::Command(Cmd::TimedEffect(
                c.value,
                if c.index.is_empty() {
                    0
                } else {
                    c.index.parse()?
                },
            )),
            "remeff" => Action::Command(Cmd::RemoveEffect(c.value)),
            "goto" => {
                let (x, y) = c.value.split_once(' ').ok_or("invalid room coordinates")?;
                Action::Command(Cmd::GoTo([x.parse()?, y.parse()?]))
            }
            "turn" => {
                let side = c.value.parse::<i8>()?.signum();
                if c.target.is_empty() {
                    Action::Command(Cmd::Turn(if side > 0 { 1 } else { -1 }))
                } else {
                    Action::Command(Cmd::Actor(c.target, ActorAction::Turn(side)))
                }
            }
            "mater" if !c.target.is_empty() => {
                Action::Command(Cmd::Actor(c.target, ActorAction::Material(c.value != "0")))
            }
            "rem" if !c.target.is_empty() => {
                Action::Command(Cmd::Actor(c.target, ActorAction::Remove))
            }
            "passed" => Action::Command(Cmd::Passed),
            "openland" => Action::Command(Cmd::OpenLand(c.value)),
            "gotoland" if matches!(c.index.as_str(), "" | "0" | "2") => {
                Action::Command(Cmd::GoToLand {
                    id: c.value,
                    quick: c.index == "2",
                    encounter: None,
                    passed: false,
                })
            }
            "sign" => Action::Command(Cmd::Sign(c.target, c.value != "0")),
            "fly" => {
                let (x, y) = c
                    .value
                    .split_once(':')
                    .ok_or("invalid flight destination")?;
                Action::Command(Cmd::Actor(
                    c.target,
                    ActorAction::Fly([x.parse()?, y.parse()?]),
                ))
            }
            "show" => Action::Command(Cmd::Actor(c.target, ActorAction::Show)),
            "ai" => Action::Command(Cmd::Actor(c.target, ActorAction::Ai(c.value))),
            "rep" => Action::Command(Cmd::Actor(
                c.target,
                ActorAction::SetProgress(c.value.parse()?),
            )),
            "tell" => Action::Command(Cmd::Actor(c.target, ActorAction::Say(c.value))),
            "quest" => Action::Command(Cmd::Quest(c.value)),
            "perk" => Action::Command(Cmd::Perk(c.value)),
            "stage" => Action::Command(Cmd::Stage(
                c.value,
                if c.index.is_empty() {
                    0
                } else {
                    c.index.parse()?
                },
            )),
            "showstage" => Action::Command(Cmd::ShowStage(c.value, c.index.parse()?)),
            "trigger" => Action::Command(Cmd::Trigger(c.value, c.index)),
            "take" => Action::Command(Cmd::Take(c.value, c.index.parse()?)),
            "reward" => {
                let count = c.index.parse()?;
                if count <= 0 {
                    return Err(format!("invalid reward amount in {}", c.script).into());
                }
                Action::Command(Cmd::Reward(c.value, count))
            }
            "xp" => Action::Command(Cmd::Xp(c.value.parse()?)),
            "refill" => Action::Command(Cmd::Refill),
            "upland" => Action::Command(Cmd::UpLand),
            "pip" => Action::Command(Cmd::Pip(c.value.parse()?, c.index.parse()?)),
            x => return Err(format!("unsupported story action {x}").into()),
        };
        data.scripts.entry(c.script).or_default().push(Step {
            frames: c.frames,
            action,
        });
    }
    for script in data.scripts.values_mut() {
        bind_transfer(script);
    }
    speakers(&source, &mut data)?;
    for (code, bank, mode) in
        read::<(String, String, VoiceMode)>(&reference.join("scene/voices.csv"))?
    {
        if code.is_empty()
            || bank.is_empty()
            || data
                .voices
                .insert(code.clone(), Voice { bank, mode })
                .is_some()
        {
            return Err(format!("invalid speaker line bank for {code}").into());
        }
    }
    let pulses = read::<Pulse>(&reference.join("pulse/emit.csv"))?;
    type Row = (String, String, usize, String, String, f32);
    for row in csv::Reader::from_path(source.join("support.csv"))?.deserialize::<Row>() {
        let (actor, action, tier, symbol, visual, scale) = row?;
        let spec = pip
            .ranged
            .get(&action)
            .and_then(|choices| choices.get(tier))
            .ok_or_else(|| format!("missing story action {actor}/{action}^{tier}"))?;
        if !scale.is_finite() || scale <= 0. || !spec.rapid.is_finite() || spec.rapid <= 0. {
            return Err(format!("invalid story actor profile {actor}").into());
        }
        // Only an internal weapon without a model borrows another muzzle.
        let pulse = pulses
            .iter()
            .find(|p| p.visual == visual && (symbol.is_empty() || p.symbol == symbol))
            .ok_or_else(|| format!("missing story pulse {actor}/{action}^{tier} ({visual})"))?;
        let channels = data.support.entry(actor.clone()).or_default();
        if channels.len() >= 2 {
            return Err(format!("too many support actions for {actor}").into());
        }
        channels.push(Support {
            action,
            tier,
            symbol: pulse.symbol.clone(),
            has_model: !symbol.is_empty(),
            scale,
        });
    }
    for row in csv::Reader::from_path(art.join("story/layout.csv"))?
        .deserialize::<(String, f32, f32, f32, f32)>()
    {
        let (key, x, y, w, h) = row?;
        if is_image(&key) {
            fs::metadata(art.join(format!("story/{key}.png")))?;
        }
        data.layout.insert(key, [x, y, w, h]);
    }
    for key in [
        "dial_shade",
        "dial_frame",
        "face_lpa",
        "info_frame",
        "imp_frame",
        "lesson_sphera",
        "imp_mouse",
        "info_mouse",
        "info_help",
        "mouse0",
        "mouse1",
    ] {
        if !data.layout.contains_key(key) {
            return Err(format!("missing {key}, repeat the full import").into());
        }
    }
    fs::metadata(sounds.join("quest.wav"))?;
    Ok(data)
}

// Grafon.specEffect operates on sRGB levels from 0 to 255. Alpha is
// untouched. The native pass consumes the RGB rows in normalized units.
fn scene_color(index: u8) -> Result<Option<[[f32; 4]; 3]>> {
    Ok(Some(match index {
        0 => return Ok(None),
        1 => [
            [2., -0.9, -0.1, 0.],
            [-0.4, 1.5, -0.1, 0.],
            [-0.4, -0.9, 2., 0.],
        ],
        2 => [
            [-0.574, 1.43, 0.144, 0.],
            [0.426, 0.43, 0.144, 0.],
            [0.426, 1.43, -0.856, 0.],
        ],
        3 => [
            [0., 1., 0., 0.],
            [1., 0., 0., 0.],
            [0., 0., -0.2, 100. / 255.],
        ],
        4 => [
            [0., -0.5, -0.5, 1.],
            [-0.5, 0., -0.5, 1.],
            [-0.5, -0.5, 0., 1.],
        ],
        5 => [
            [3.4, 6.7, 0.9, -635. / 255.],
            [3.4, 6.75, 0.9, -635. / 255.],
            [3.4, 6.7, 0.9, -635. / 255.],
        ],
        6 => [[0.33, 0.33, 0.33, 0.]; 3],
        _ => return Err(format!("unknown scene color filter {index}").into()),
    }))
}
