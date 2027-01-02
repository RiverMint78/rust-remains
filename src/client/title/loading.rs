use super::*;
use crate::{
    client::RoomArt,
    pip_data::PipData,
    play::{Journey, save::LoadScreen},
    story::StoryState,
};
use std::time::Duration;

#[derive(Default)]
pub(super) struct Display {
    cover: Option<(Entity, Duration)>,
    waiting: Option<Duration>,
    hint: Option<Entity>,
}

pub(super) fn update(
    mut commands: Commands,
    mut screen: ResMut<LoadScreen>,
    mut shown: Local<Display>,
    time: Res<Time<Real>>,
    title: Option<Res<Title>>,
    menu: Res<Menu>,
    journey: Res<Journey>,
    story: Res<StoryState>,
    room: Res<RoomArt>,
    server: Res<AssetServer>,
    capture: Res<crate::input::UiCapture>,
    (data, art, font, language): (Res<PipData>, Res<Artwork>, Res<UiFont>, Res<Language>),
) {
    let requested = match &title {
        Some(t) => t.pending.is_some() && t.page != Page::Prologue,
        None => {
            menu.saves.as_ref().is_some_and(|s| s.loading())
                || (journey.land.travel.is_some() && story.departed())
        }
    };
    let arriving = {
        // Entry begins in the fixed step, before the first sprite check in Last.
        let waiting = room.entering || capture.streaming;
        let elapsed = if waiting {
            time.elapsed() - *shown.waiting.get_or_insert(time.elapsed())
        } else {
            shown.waiting = None;
            Duration::ZERO
        };
        // Short waits should not flash a full-screen curtain. When a load
        // already has one, keep it through the final sprite and dialogue frame.
        let cover = waiting
            && (shown.cover.is_some() || room.entering && elapsed >= Duration::from_millis(500));
        if !requested && !cover && elapsed >= Duration::from_millis(150) {
            shown.hint.get_or_insert_with(|| {
                commands
                    .spawn((
                        GlobalZIndex(500),
                        Node {
                            position_type: PositionType::Absolute,
                            bottom: px(36.),
                            right: px(18.),
                            padding: UiRect::axes(px(10.), px(4.)),
                            ..default()
                        },
                        BackgroundColor(Color::BLACK.with_alpha(0.75)),
                        Text::new(tr(&language, "gui/loading")),
                        font.text(16.),
                        TextColor(Color::srgb_u8(0, 255, 153)),
                    ))
                    .id()
            });
        } else if let Some(hint) = shown.hint.take() {
            commands.entity(hint).despawn();
        }
        cover
    };
    if requested || arriving {
        let (_, since) = shown.cover.get_or_insert_with(|| {
            (
                draw(&mut commands, &data, &art, &font, &language),
                time.elapsed(),
            )
        });
        screen.ready = requested && time.elapsed() - *since >= Duration::from_millis(100);
    } else if let Some((root, _)) = shown.cover {
        screen.ready = false;
        if title.is_some() || !room.pending || server.load_state(room.active.id()).is_failed() {
            commands.entity(root).despawn();
            shown.cover = None;
        }
    }
}

pub(super) fn draw(
    commands: &mut Commands,
    data: &PipData,
    art: &Artwork,
    font: &UiFont,
    lang: &Language,
) -> Entity {
    // The loading reel and the PipBuck illustrations share a 200px stage.
    // Some frames extend outside it. Keep their authored registration point.
    let mut root = commands.spawn((
        GlobalZIndex(500),
        Node {
            position_type: PositionType::Absolute,
            width: percent(100.),
            height: percent(100.),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            ..default()
        },
        BackgroundColor(Color::BLACK),
    ));
    root.with_children(|parent| {
        let frames = data
            .layout
            .iter()
            .filter(|(key, rect)| key.starts_with("skill_") && rect[3] >= 200.);
        if let Some((key, &[x, y, w, h])) = fastrand::choice(frames.collect::<Vec<_>>()) {
            let [cx, cy, ..] = data.layout["skill_tele"];
            let origin = vec2(x - cx - 100., y - cy - 110.);
            let area = Rect::from_corners(origin, origin + vec2(w, h));
            glow::waiting(parent, area, art.load(format!("pip/{key}")));
        }
        let halo = glow::caption(parent);
        parent.spawn((
            Node {
                top: px(114.),
                ..default()
            },
            Text::new(tr(lang, "gui/loading")),
            font.console(28.),
            UiFont::DENSE,
            halo,
            TextColor(Color::srgb_u8(0, 255, 153)),
        ));
    });
    root.id()
}
