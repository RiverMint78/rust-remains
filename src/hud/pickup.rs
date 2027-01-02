//! GUI.floatText feeds a "take" emitter at the collector's feet. The
//! caption remains at that world position even if the player keeps moving.
use super::{UiFont, message_color, rect};
use crate::{
    catalog::{Catalog, Definition, Kind},
    client::{PlayerView, Projected},
    pip::{Menu, OpenTrade},
    pip_data::PipData,
    play::{Focus, ItemTaken, PlayerId, Prop, RoomVisit, Vitals, save::Loaded},
    room::{Language, REFERENCE_HZ, RemarkLine, Room, TILE, loot_art_name},
    story::{
        ActorAction, Content, StoryCommand, StoryState, StoryStep,
        data::{Voice, VoiceMode},
    },
};
use avian2d::prelude::Position;
use bevy::prelude::*;
use std::borrow::Cow;

pub(super) fn install(app: &mut App) {
    app.register_required_components::<Camera2d, Stack>()
        .add_message::<Response>()
        .add_message::<SpeakerLine>()
        .add_systems(
            FixedUpdate,
            (
                captive_lines.run_if(any_with_component::<CaptiveSpeech>),
                npc_lines
                    .after(StoryStep)
                    .run_if(any_with_component::<NpcSpeech>),
            ),
        )
        .add_systems(
            PostUpdate,
            draw.in_set(Projected).after(super::info::update),
        );
}

pub(crate) fn item_name(language: &Language, def: &Definition) -> String {
    let group = match def.role.kind() {
        Kind::Item => "item",
        Kind::Weapon => "weapon",
        Kind::Armor => "armor",
    };
    let lookup = |variant| {
        let key = loot_art_name(&def.name, variant);
        language.0.get(&format!("{group}/{key}"))
    };
    lookup(def.variant)
        .or_else(|| lookup(0))
        .map(|(text, _)| text.clone())
        .unwrap_or_default()
}

#[derive(Message)]
pub(super) struct Response {
    pub owner: PlayerId,
    pub feet: Vec2,
    pub text: String,
    pub color: Color,
}

/// UnitCaptive has no voiced sample and does not use the player's remark
/// cooldown. The last visual variant is deliberately silent.
#[derive(Component, Clone)]
pub(crate) struct CaptiveSpeech(f32);

impl CaptiveSpeech {
    pub(crate) fn new() -> Self {
        Self(fastrand::f32() * 1500.)
    }
}

#[derive(Message, Clone)]
pub(crate) struct SpeakerLine(pub Entity, pub Cow<'static, str>);

fn captive_lines(
    time: Res<Time<Fixed>>,
    room: Res<Room>,
    mut lines: MessageWriter<SpeakerLine>,
    mut speakers: Query<(Entity, &Prop, &mut CaptiveSpeech)>,
) {
    for (entity, prop, mut delay) in &mut speakers {
        let obj = &room.objects[prop.0];
        if !obj.enabled || obj.opened {
            continue;
        }
        delay.0 -= time.delta_secs() * REFERENCE_HZ;
        if delay.0 <= 0. {
            delay.0 += 1000. + fastrand::f32() * 500.;
            lines.write(SpeakerLine(entity, "captive/neutral".into()));
        }
    }
}

#[derive(Component, Clone)]
pub(crate) struct NpcSpeech {
    voice: Voice,
    delay: f32,
}

impl NpcSpeech {
    pub(crate) fn new(voice: Voice) -> Self {
        let delay = match voice.mode {
            VoiceMode::Bystander | VoiceMode::Neighbor => fastrand::f32() * 1500.,
            _ => fastrand::f32() * 100. - 50.,
        };
        Self { voice, delay }
    }

    // UnitPonPon checks proximity at frame 3 of each 60-frame countdown.
    // A resident greets the player once per visit, even if they stay close.
    fn greeting(&mut self, frames: f32, distance: Vec2) -> bool {
        if self.voice.mode != VoiceMode::Neighbor
            || !(distance.abs() * TILE).cmplt(vec2(200., 60.)).all()
            || (self.delay - 3.).div_euclid(60.) == (self.delay - frames - 3.).div_euclid(60.)
        {
            return false;
        }
        self.voice.mode = VoiceMode::Bystander;
        self.delay = 1000. + fastrand::f32() * 1500.;
        true
    }

    fn advance(&mut self, frames: f32, speaking: bool, trade: bool) -> Option<&'static str> {
        // NPC.pip forces the greeting even for an otherwise silent vendor.
        if trade {
            self.delay = 110. + fastrand::f32() * 150.;
            return Some("vse");
        }
        match self.voice.mode {
            VoiceMode::Quiet => return None,
            VoiceMode::Resident if speaking => return None,
            _ => {}
        }
        self.delay -= frames;
        if self.delay > 0. {
            return None;
        }
        self.delay = match self.voice.mode {
            VoiceMode::Bystander | VoiceMode::Neighbor => 1000. + fastrand::f32() * 1500.,
            _ => 200. + fastrand::f32() * 500.,
        };
        Some("neutral")
    }
}

#[test]
fn quiet_traders_can_greet_without_interrupting_ambient_dialogue() {
    let mut speech = NpcSpeech::new(Voice {
        bank: "vendor".into(),
        mode: VoiceMode::Quiet,
    });
    assert_eq!(speech.advance(1500., false, false), None);
    assert_eq!(speech.advance(1., false, true), Some("vse"));
    assert!((110.0..=260.0).contains(&speech.delay));
    speech.voice.mode = VoiceMode::Resident;
    let before = speech.delay;
    assert_eq!(speech.advance(300., true, false), None);
    assert_eq!(speech.delay, before);
    assert_eq!(speech.advance(300., false, false), Some("neutral"));
    assert!((200.0..=700.0).contains(&speech.delay));
    speech.voice.mode = VoiceMode::Neighbor;
    speech.delay = 63.1;
    assert!(!speech.greeting(0.25, vec2(1., 80. / TILE)));
    assert!(speech.greeting(0.25, vec2(1., 50. / TILE)));
    speech.delay = 63.1;
    assert!(!speech.greeting(0.25, Vec2::ZERO));
}

fn npc_lines(
    time: Res<Time<Fixed>>,
    room: Res<Room>,
    story: Res<StoryState>,
    (mut trades, mut replies): (MessageReader<OpenTrade>, MessageReader<StoryCommand>),
    mut lines: MessageWriter<SpeakerLine>,
    players: Query<(&crate::motor::Player, &crate::play::Vitals)>,
    mut speakers: Query<(Entity, &Prop, &Position, &mut NpcSpeech)>,
) {
    // Explicit replies use the same per-speaker delay as random lines.
    for event in replies.read() {
        if let StoryCommand::Actor(uid, ActorAction::Say(_)) = event {
            for (_, prop, _, mut speaker) in &mut speakers {
                let obj = &room.objects[prop.0];
                if obj.is_script_target(uid) {
                    speaker.delay = 110. + fastrand::f32() * 150.;
                }
            }
        }
    }
    let trade = trades.read().last();
    for (entity, prop, pos, mut speech) in &mut speakers {
        let obj = &room.objects[prop.0];
        if !obj.enabled {
            continue;
        }
        let trading = trade.is_some_and(|event| event.0 == entity);
        let frames = time.delta_secs() * REFERENCE_HZ;
        let feet = pos.0 - Vec2::Y * (obj.size[1] * 0.5);
        let action = if players
            .iter()
            .any(|(player, stats)| stats.active() && speech.greeting(frames, player.feet - feet))
        {
            Some("hi")
        } else {
            speech.advance(frames, story.speaking(), trading)
        };
        if let Some(action) = action {
            let key = format!("{}/{action}", speech.voice.bank);
            lines.write(SpeakerLine(entity, key.into()));
        }
    }
}

#[derive(Default)]
struct Speech {
    until: f64,
    previous: String,
}

impl RemarkLine {
    fn spoken(&self, filter: bool, female: bool, name: &str) -> Cow<'_, str> {
        if filter && self.flagged {
            return Cow::Borrowed("");
        }
        let text = match (female, self.feminine.as_deref()) {
            (true, Some(text)) => text,
            _ => &self.text,
        };
        if text.contains("@lp") {
            Cow::Owned(text.replacen("@lp", crate::story::player_name(name), 1))
        } else {
            Cow::Borrowed(text)
        }
    }
}

#[test]
fn remarks_filter_before_speaking_and_leave_the_player_name_literal() {
    let line = RemarkLine::parse("@lp, я ранен#|а#!".into(), true).unwrap();
    assert!(line.spoken(true, true, "LP").is_empty());
    assert_eq!(line.spoken(false, false, ""), "LP, я ранен!");
    assert_eq!(line.spoken(false, true, "#a|b#"), "#a|b#, я ранена!");
}

impl Speech {
    fn choose(
        &mut self,
        now: f64,
        language: &Language,
        action: &str,
        filter: bool,
        name: &str,
    ) -> Option<String> {
        if now < self.until {
            return None;
        }
        self.until = now + (75. + fastrand::f64() * 30.) / f64::from(REFERENCE_HZ);
        let lines = language.2.get(action)?;
        // UnitPlayer.replic retries a repeat once. World.matFilter defaults
        // to on. A filtered draw is silent rather than a second reward roll.
        for _ in 0..2 {
            let line = fastrand::choice(lines)?;
            let text = line.spoken(filter, true, name);
            if text != self.previous {
                self.previous = text.into_owned();
                return (!self.previous.is_empty()).then(|| self.previous.clone());
            }
        }
        None
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Pickup,
    Response,
    Remark,
}

impl Style {
    fn lifetime(self) -> f32 {
        if self == Self::Remark { 100. } else { 50. }
    }
}

struct Caption {
    entity: Entity,
    origin: Vec2,
    born: f64,
    style: Style,
    color: Color,
}

#[derive(Default)]
struct Bulb {
    until: f64,
    rise: f32,
}

const PICKUP_STEP_PX: f32 = 16.;

impl Bulb {
    // GUI.bulb and GUI.floatText share t_bulb, not the displayed bounds.
    // Only responses are suppressed. Space quick pickups more tightly here.
    fn take_rise(&mut self, now: f64, style: Style) -> Option<f32> {
        let active = now < self.until;
        let hz = f64::from(REFERENCE_HZ);
        match style {
            Style::Response if active => None,
            Style::Response => {
                self.until = now + 20. / hz;
                Some(0.)
            }
            Style::Pickup => {
                self.rise = if active {
                    self.rise + PICKUP_STEP_PX
                } else {
                    0.
                };
                self.until = now + 10. / hz;
                Some(self.rise)
            }
            Style::Remark => Some(0.),
        }
    }
}

fn take_origin(feet: Vec2, room_size: Vec2, rise: f32) -> Vec2 {
    // GUI.floatText uses the room's top-left origin and clamps X after
    // applying the height. Rust's world Y points up instead. Apply the
    // ceiling adjustment to the base so an entire burst keeps its spacing.
    let y = feet.y + 80. / TILE;
    let y = if room_size.y - y < 40. / TILE {
        y + 100. / TILE
    } else {
        y
    };
    let side = 50. / TILE;
    vec2(feet.x.max(side).min(room_size.x - side), y + rise / TILE)
}

#[test]
fn pickup_burst_uses_the_shared_bulb_timer_not_visible_rows() {
    use Style::*;
    let mut bulb = Bulb::default();
    assert_eq!(bulb.take_rise(0., Pickup), Some(0.));
    assert_eq!(bulb.take_rise(0., Response), None);
    assert_eq!(bulb.take_rise(0.125, Remark), Some(0.));
    assert_eq!(bulb.take_rise(0.25, Pickup), Some(16.));
    assert_eq!(bulb.take_rise(0.25, Pickup), Some(32.));
    // The first take is still visible at age 18.75 of its 50 frames, but
    // the most recent 10-frame timer expired and the offset resets.
    assert_eq!(bulb.take_rise(0.625, Pickup), Some(0.));
    assert_eq!(bulb.take_rise(1., Remark), Some(0.));
    assert_eq!(bulb.take_rise(1., Response), Some(0.));
    assert_eq!(bulb.take_rise(1.5, Response), None);
    assert_eq!(bulb.take_rise(1.5, Pickup), Some(16.));
    assert_eq!(bulb.take_rise(1.875, Response), Some(0.));
}

#[test]
fn pickup_anchor_is_offset_and_clamped_in_room_coordinates() {
    let room = vec2(12., 15.);
    let feet = vec2(0., 4.);
    assert_eq!(take_origin(feet, room, 0.), vec2(1.25, 6.));
    assert_eq!(take_origin(feet, room, 16.), vec2(1.25, 6.4));
    let near_ceiling = vec2(12., 12.);
    assert_eq!(take_origin(near_ceiling, room, 0.), vec2(10.75, 14.));
    // Rows near the ceiling must not jump when their added height crosses
    // the Flash adjustment threshold.
    assert_eq!(take_origin(near_ceiling, room, 16.), vec2(10.75, 14.4));
    assert_eq!(take_origin(near_ceiling, room, 32.), vec2(10.75, 14.8));
    let ceiling_shifted = vec2(12., 12.5);
    assert_eq!(take_origin(ceiling_shifted, room, 0.), vec2(10.75, 17.));
    assert_eq!(take_origin(ceiling_shifted, room, 16.), vec2(10.75, 17.4));
}

#[derive(Component, Default)]
struct Stack {
    bulb: Bulb,
    active: Vec<Caption>,
    speech: Speech,
}

#[derive(bevy::ecs::system::SystemParam)]
struct Source<'w, 's> {
    room: Res<'w, Room>,
    species: Res<'w, crate::creature::CreatureData>,
    visit: Res<'w, RoomVisit>,
    catalog: Res<'w, Catalog>,
    text: Res<'w, Language>,
    preferences: Res<'w, crate::options::GameOptions>,
    data: Res<'w, PipData>,
    font: Res<'w, UiFont>,
    menu: Res<'w, Menu>,
    time: Res<'w, Time<Fixed>>,
    actors: Query<'w, 's, (&'static Prop, &'static Position)>,
    story: Res<'w, Content>,
    bindings: Res<'w, crate::input::Bindings>,
}

impl Caption {
    fn age(&self, now: f64) -> f32 {
        ((now - self.born) * f64::from(REFERENCE_HZ)) as f32
    }
}

fn draw(
    mut commands: Commands,
    mut items: MessageReader<ItemTaken>,
    mut responses: MessageReader<Response>,
    mut story: MessageReader<StoryCommand>,
    (mut loaded, mut freed, mut lines): (
        MessageReader<Loaded>,
        MessageReader<crate::play::Freed>,
        MessageReader<SpeakerLine>,
    ),
    mut views: Query<(Entity, &PlayerView, &Camera, &GlobalTransform, &mut Stack)>,
    mut players: Query<(&PlayerId, &crate::motor::Player, &Vitals, &mut Focus)>,
    view: Source,
) {
    let now = view.time.elapsed_secs_f64();
    let loaded = loaded.read().count() != 0;
    let reset = view.visit.is_changed();
    let Ok((target, actors, camera, transform, mut stack)) = views.single_mut() else {
        return;
    };
    let operator = players.get_mut(actors.operator);
    let stack = &mut *stack;
    if loaded {
        stack.speech = Speech::default();
    }
    if reset {
        stack.bulb = Bulb::default();
    }
    stack.active.retain(|caption| {
        if reset || operator.is_err() || caption.age(now) >= caption.style.lifetime() {
            commands.entity(caption.entity).despawn();
            return false;
        }
        true
    });
    let Ok((&seat, player, stats, mut focus)) = operator else {
        return;
    };
    // A scripted reply belongs above its speaker and never consumes the
    // player's independent remark cooldown or opens the dialogue panel.
    const SPEAKER: Color = Color::srgb_u8(255, 204, 0); // visReplic, player uses visReplic2
    let script = story
        .read()
        .filter(|_| seat == PlayerId::HOST)
        .filter_map(|event| {
            let StoryCommand::Actor(uid, ActorAction::Say(id)) = event else {
                return None;
            };
            let (prop, pos) = view.actors.iter().find(|(prop, _)| {
                let obj = &view.room.objects[prop.0];
                obj.enabled && obj.is_script_target(uid)
            })?;
            let height = view.room.objects[prop.0].size[1];
            let origin = pos.0 + Vec2::Y * (height * 0.5 + 20. / TILE);
            let text = view.story.remark(id, &view.bindings, &stats.name)?;
            Some((text, SPEAKER, origin, Style::Remark))
        });
    let remarks = lines
        .read()
        .map(|l| (l.0, l.1.as_ref()))
        .chain(freed.read().map(|e| (e.0, "captive/vse")))
        .filter_map(|(entity, key)| {
            let (prop, pos) = view.actors.get(entity).ok()?;
            let obj = &view.room.objects[prop.0];
            if !obj.enabled {
                return None;
            }
            let female = match obj.kind {
                crate::room::Kind::Captive => {
                    let variant = obj.actor.as_ref()?.captive.as_ref()?.variant;
                    if variant == 12 || (key == "captive/neutral" && obj.opened) {
                        return None;
                    }
                    variant < 9
                }
                crate::room::Kind::Creature => view.species.entries[&obj.id].stats.female,
                _ => false,
            };
            let line = fastrand::choice(view.text.2.get(key)?)?;
            let height = 110. + (fastrand::f32() - 0.5) * 50.;
            let origin = pos.0 + Vec2::Y * (height / TILE - obj.size[1] * 0.5);
            let text = line.spoken(view.preferences.filter_language, female, &stats.name);
            (!text.is_empty()).then(|| (text.into_owned(), SPEAKER, origin, Style::Remark))
        });
    let pickups = items
        .read()
        .filter(|item| item.owner == seat)
        .filter_map(|item| item.feet.map(|feet| (item, feet)))
        .map(|(item, feet)| {
            // Exit loot is credited before crossing. Its old room coordinates
            // are meaningless when the first caption frame is in the next room.
            let feet = if reset { player.feet } else { feet };
            let def = view.catalog.get(item.id);
            let mut text = item_name(&view.text, def);
            if item.count > 1 {
                text.push_str(&format!(" ({})", item.count));
            }
            let color = message_color(view.data.entry(def).pickup_color);
            (text, color, feet, Style::Pickup)
        });
    let results = responses
        .read()
        .filter(|result| result.owner == seat)
        .map(|result| {
            let height = 110. + (fastrand::f32() - 0.5) * 50.;
            (
                result.text.clone(),
                result.color,
                result.feet + Vec2::Y * (height / TILE),
                Style::Response,
            )
        });
    // visReplic2 and visBulb have the same registered rectangle, font and
    // screen scale. The former is white and has its own emission cooldown.
    let speech = focus.remark.take().and_then(|key| {
        let text = stack.speech.choose(
            now,
            &view.text,
            key,
            view.preferences.filter_language,
            &stats.name,
        )?;
        let height = 90. + (fastrand::f32() - 0.5) * 20.;
        let origin = player.feet + Vec2::Y * (height / TILE);
        Some((text, Color::WHITE, origin, Style::Remark))
    });
    let style = &view.data.fields["pickup"];
    let [x, y, w, h] = style.rect;
    for (text, color, origin, kind) in pickups
        .chain(results)
        .chain(speech)
        .chain(script)
        .chain(remarks)
    {
        let Some(rise) = stack.bulb.take_rise(now, kind) else {
            continue;
        };
        let origin = if kind == Style::Pickup {
            let room_size = vec2(view.room.columns as f32, view.room.rows as f32);
            take_origin(origin, room_size, rise)
        } else {
            origin
        };
        let entity = super::spawn_readout(
            &mut commands,
            target,
            (
                rect(0., 0., w, h),
                GlobalZIndex(-1),
                Text::new(text),
                TextLayout::justify(Justify::Center),
                crate::client::InkOutline,
                view.font.text(if kind == Style::Remark {
                    14.
                } else {
                    style.size
                }),
                UiFont::DENSE,
            ),
        )
        .id();
        stack.active.push(Caption {
            entity,
            origin,
            born: now,
            style: kind,
            color,
        });
    }

    for caption in &stack.active {
        let age = caption.age(now);
        let rise = if caption.style == Style::Pickup {
            age / TILE
        } else {
            0.
        };
        super::place_caption(
            commands.entity(caption.entity),
            camera,
            transform,
            caption.origin + Vec2::Y * rise,
            vec2(x, y),
            super::camera_scale(camera),
            view.menu.open_for(seat),
        );
        let remaining = caption.style.lifetime() - age;
        let alpha = if remaining < 9. { remaining / 10. } else { 1. };
        commands
            .entity(caption.entity)
            .insert_if_neq(TextColor(caption.color.with_alpha(alpha)));
    }
}
