//! GUI.impMess pauses the world on the first pickup of an item with a lesson.
//! Several items can reach the player during one tick. Queue their lessons so
//! one cannot overwrite another, even if they came from the same container.
use super::{Canvas, Dialog, StoryState, UiFont, dialog};
use crate::{
    catalog::{Catalog, Detail, Id},
    options::GameOptions,
    pip_data::{Align, Field, PipData},
    play::{Cue, ItemTaken, Journey, save::Loaded},
    room::{Language, REFERENCE_HZ},
};
use bevy::prelude::*;
use std::collections::VecDeque;

#[derive(Resource, Default)]
pub(crate) struct Lessons {
    queue: VecDeque<Id>,
    panel: Option<Popup>,
    closing: Option<Entity>,
    elapsed: f32,
}

#[derive(Clone, Copy)]
struct Popup {
    entity: Entity,
    item: Id,
    size: Vec2,
}

impl Lessons {
    pub(crate) fn active(&self) -> bool {
        self.panel.is_some()
    }

    pub(crate) fn blocks_play(&self, story: &StoryState) -> bool {
        // First can dismiss one discovery before Update shows the next.
        self.active() || !self.queue.is_empty() && !story.input_blocked()
    }

    pub(super) fn age(&self) -> Option<u32> {
        self.panel.map(|_| self.elapsed as u32)
    }

    pub(crate) fn tick(&mut self, dt: f32) {
        if self.active() {
            self.elapsed += dt * REFERENCE_HZ;
        }
    }

    pub(crate) fn dismiss(&mut self) {
        if self.elapsed >= 30.
            && let Some(panel) = self.panel.take()
        {
            self.closing = Some(panel.entity);
        }
    }
}

pub(crate) fn collect(
    mut lessons: ResMut<Lessons>,
    mut items: MessageReader<ItemTaken>,
    mut loaded: MessageReader<Loaded>,
    mut journey: ResMut<Journey>,
    (catalog, data): (Res<Catalog>, Res<PipData>),
    options: Res<GameOptions>,
) {
    // Leaving a trial can award the first copy of an artifact on arrival.
    // Only replacing the character discards pending discoveries.
    if loaded.read().any(|event| *event == Loaded::Campaign) {
        let closing = lessons.panel.map(|panel| panel.entity).or(lessons.closing);
        *lessons = Lessons {
            closing,
            ..default()
        };
    }
    for item in items
        .read()
        .filter(|item| item.owner == crate::play::PlayerId::HOST)
    {
        let entry = data.entry(catalog.get(item.id));
        // Invent.take always shows artifact discoveries. PipPageWork has
        // no exception for crafts. Never mark a disabled lesson as seen.
        let artifact = item.feet.is_some() && entry.category == "art";
        if !options.training && !artifact {
            continue;
        }
        let lesson = &entry.lesson;
        if !lesson.is_empty()
            && journey
                .campaign
                .write()
                .triggers
                .insert(format!("mess_{lesson}"))
        {
            lessons.queue.push_back(item.id);
        }
    }
}

// Prefer the actual pickup over a generic lesson key. Only fall back to
// a world picture when it has a scalable vector canvas.
fn lesson_picture(data: &PipData, def: &crate::catalog::Definition) -> Option<(String, Vec2)> {
    let Detail::Image {
        symbol,
        frame,
        scale,
    } = &def.detail
    else {
        return None;
    };
    let image = data.previews.get(&(symbol.to_string(), *frame))?;
    Some((
        format!("details/{}", image.path),
        vec2(image.width, image.height) * *scale,
    ))
}

fn picture_size(size: Vec2) -> Vec2 {
    // Keep long tools compact and leave the text area usable at low resolutions.
    size * (vec2(200., 110.) / size).min_element().min(1.)
}

pub(super) fn display(
    mut commands: Commands,
    mut lessons: ResMut<Lessons>,
    state: Res<StoryState>,
    canvas: Canvas,
    data: Res<PipData>,
    (lang, catalog, server): (Res<Language>, Res<Catalog>, Res<crate::vector::Artwork>),
    mut sound: MessageWriter<Cue>,
) {
    if let Some(panel) = lessons.closing.take() {
        commands.entity(panel).despawn();
    }
    let size = canvas.window.size();
    if size.min_element() <= 0. {
        return;
    }
    let current = if let Some(panel) = lessons.panel {
        if panel.size == size {
            return;
        }
        // Reflow without replaying the discovery sound or resetting input.
        commands.entity(panel.entity).despawn();
        panel.item
    } else {
        if state.input_blocked() {
            return;
        }
        let Some(next) = lessons.queue.pop_front() else {
            return;
        };
        lessons.elapsed = 0.;
        sound.write(Cue("quest".into(), 1.));
        next
    };
    let item = catalog.get(current);
    let id = &data.entry(item).lesson;
    let authored = (id == "sphera").then(|| {
        let [_, _, w, h] = canvas.data.rect("lesson_sphera");
        (canvas.picture("lesson_sphera"), vec2(w, h))
    });
    let picture = authored.or_else(|| {
        lesson_picture(&data, item)
            .or_else(|| {
                catalog
                    .grant_id(id)
                    .and_then(|key| lesson_picture(&data, catalog.get(key)))
            })
            .or_else(|| {
                let path = format!(
                    "room/loot/{}",
                    crate::room::loot_art_name(&item.name, item.variant)
                );
                let size = server.canvas_size(&path)?;
                Some((path, size))
            })
            .map(|(path, size)| (ImageNode::new(server.load(path)), size))
    });
    let head = &data.fields["imp_title"];
    let body = &data.fields["imp_text"];
    let layout = Dialog::lesson(size, body.rect);
    let entity = commands
        .spawn((
            GlobalZIndex(super::WORLD_CURTAIN + 2),
            Node {
                position_type: PositionType::Absolute,
                width: percent(100.),
                height: percent(100.),
                ..default()
            },
        ))
        .with_children(|parent| {
            layout.panel(parent, &canvas, "", true, |panel| {
                panel.spawn(layout.rect(head.rect)).with_children(|line| {
                    text(
                        line,
                        &canvas,
                        head,
                        &lang,
                        &format!("lesson_title/{id}"),
                        layout.unit,
                    );
                });
                layout.text(panel, |column| {
                    if let Some((image, size)) = picture {
                        let size = picture_size(size);
                        column.spawn((
                            image,
                            Node {
                                align_self: AlignSelf::Center,
                                width: px(size.x * layout.unit),
                                height: px(size.y * layout.unit),
                                flex_shrink: 0.,
                                ..default()
                            },
                        ));
                    }
                    // GUI.impMess starts at ico.y + ico.height + 15, including
                    // the empty frame whose height is zero.
                    column.spawn(Node {
                        height: px(15. * layout.unit),
                        flex_shrink: 0.,
                        ..default()
                    });
                    text(
                        column,
                        &canvas,
                        body,
                        &lang,
                        &format!("lesson/{id}"),
                        layout.unit,
                    );
                });
            });
        })
        .id();
    lessons.panel = Some(Popup {
        entity,
        item: current,
        size,
    });
}

fn text(
    parent: &mut ChildSpawnerCommands,
    canvas: &Canvas,
    field: &Field,
    lang: &Language,
    key: &str,
    unit: f32,
) {
    let [r, g, b] = field.rgb;
    let justify = match field.align {
        Align::Left => Justify::Left,
        Align::Center => Justify::Center,
        Align::Right => Justify::Right,
    };
    let font = canvas.font.text(field.size * unit);
    parent
        .spawn((
            dialog::text_block(),
            UiFont::DENSE,
            Text::default(),
            font.clone(),
            TextLayout::new(justify, LineBreak::WordOrCharacter),
        ))
        .with_children(|spans| {
            let palette = (Color::srgb_u8(r, g, b), super::YELLOW);
            for (text, color) in canvas
                .data
                .formatted(lang, key, &canvas.keys, palette, false)
            {
                let mut face = font.clone();
                if color == super::YELLOW {
                    face.weight = FontWeight::BOLD;
                }
                spans.spawn((TextSpan::new(text), face, UiFont::DENSE, TextColor(color)));
            }
        });
}

#[test]
#[ignore = "requires the compiled inventory and pickup metadata"]
fn disabling_lessons_preserves_first_pickup_and_artifact_discoveries() {
    use crate::catalog::Kind;
    let (catalog, data) = crate::content::test_game().test_inventory();
    let tool = catalog.find(Kind::Item, "screwdriver", 0).unwrap();
    let artifact = catalog.find(Kind::Item, "stat_tw", 0).unwrap();
    assert!(lesson_picture(&data, catalog.get(tool)).is_none());
    assert!(lesson_picture(&data, catalog.get(artifact)).is_some());
    let mut app = App::new();
    app.add_message::<ItemTaken>()
        .add_message::<Loaded>()
        .init_resource::<Lessons>()
        .init_resource::<Journey>()
        .init_resource::<GameOptions>()
        .insert_resource(catalog)
        .insert_resource(data)
        .add_systems(Update, collect);
    let pickup = |id| ItemTaken {
        owner: crate::play::PlayerId::HOST,
        id,
        count: 1,
        feet: Some(Vec2::ZERO),
    };
    app.update();
    app.world_mut().resource_mut::<GameOptions>().training = false;
    app.world_mut().write_message(Loaded::Travel);
    app.world_mut().write_message(pickup(tool));
    app.world_mut().write_message(pickup(artifact));
    app.update();
    assert_eq!(app.world().resource::<Lessons>().queue, [artifact]);
    app.world_mut().resource_mut::<GameOptions>().training = true;
    for _ in 0..2 {
        app.world_mut().write_message(pickup(tool));
    }
    app.update();
    assert_eq!(app.world().resource::<Lessons>().queue, [artifact, tool]);
    app.world_mut().write_message(Loaded::Campaign);
    app.update();
    assert!(app.world().resource::<Lessons>().queue.is_empty());
}
