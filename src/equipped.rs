//! GUI.textWeapon is a row of three live text fields. The progress clip is
//! positioned over the observed player in the active view.
use crate::{
    catalog::{Catalog, Id, Kind},
    client::{GuestView, LocalMotion, PlayerView, UiFont, ViewOf},
    inventory::Inventory,
    motor::Player,
    pip::Menu,
    pip_data::PipData,
    play::Vitals,
    room::{HudArt, Language, Room, TILE},
    story::StoryState,
};
use bevy::prelude::*;

pub struct EquippedPlugin;

impl Plugin for EquippedPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PreUpdate, setup)
            .add_systems(Update, (readout, progress));
    }
}

const MINT: Color = Color::srgb_u8(0, 255, 153);
const YELLOW: Color = Color::srgb_u8(255, 255, 0);
const ORANGE: Color = Color::srgb_u8(255, 153, 0);
const RED: Color = Color::srgb_u8(255, 51, 51);

#[derive(Component)]
#[require(crate::hud::favorites::BottomReadout)]
pub(crate) enum Label {
    Name,
    Count,
    Type,
}

#[derive(Component)]
struct Progress;

fn setup(
    mut commands: Commands,
    font: Res<UiFont>,
    art: Res<HudArt>,
    server: Res<crate::vector::Artwork>,
    cameras: Query<(Entity, Option<&GuestView>), Added<Camera2d>>,
) {
    let [x, top, w, h] = art.0["equipped_weapon"];
    let [count_x, _, count_w, _] = art.0["equipped_holder"];
    let [type_x, _, type_w, _] = art.0["equipped_ammo"];
    let [_, _, width, height] = art.0["equipped_reload"];
    // GUI.setWeapon moves the group by weapon.textWidth. Intrinsic flex width
    // gives the same alignment with the active native font in either language.
    const GUTTER: f32 = 2.; // Flash TextField
    let edge = x + w - GUTTER;
    for (camera, guest) in &cameras {
        commands.spawn((
            Progress,
            ViewOf(camera),
            Sprite {
                custom_size: Some(vec2(width, height) / TILE),
                ..Sprite::from_image(server.load("hud/reload"))
            },
            Visibility::Hidden,
        ));
        commands
            .spawn((
                ViewOf(camera),
                UiTargetCamera(camera),
                Row::default(),
                Visibility::Hidden,
                Node {
                    position_type: PositionType::Absolute,
                    left: px(20. + edge),
                    bottom: px(20. - top - h),
                    height: px(h),
                    align_items: AlignItems::Center,
                    ..default()
                },
            ))
            .with_children(|row| {
                for (part, minimum, gap) in [
                    (Label::Name, Val::Auto, 0.),
                    (Label::Count, px(count_w), count_x - edge),
                    (Label::Type, px(type_w), type_x + GUTTER - count_x - count_w),
                ] {
                    row.spawn(Node {
                        // Keep the original columns until a large magazine and
                        // reserve need more room. Never draw over the ammo name.
                        min_width: minimum,
                        flex_shrink: 0.,
                        margin: UiRect::left(px(gap)),
                        align_items: AlignItems::Center,
                        justify_content: if matches!(part, Label::Count) {
                            JustifyContent::Center
                        } else {
                            JustifyContent::Start
                        },
                        ..default()
                    })
                    .with_children(|cell| {
                        let mut text = cell.spawn((
                            part,
                            Node {
                                flex_shrink: 0.,
                                ..default()
                            },
                            Text::default(),
                            TextLayout::default().with_no_wrap(),
                            UiFont::DENSE,
                            FontHinting::Enabled,
                            font.text(16.),
                            TextColor(MINT),
                            crate::client::InkOutline,
                        ));
                        if let Some(&guest) = guest {
                            text.insert(guest);
                        }
                    });
                }
            });
    }
}

#[derive(Component, Default)]
struct Row {
    id: Option<Id>,
    toss: bool,
    stack: Option<Id>,
    restricted: bool,
    values: Option<(u32, Option<Id>, u32, u32)>,
}

fn condition(percent: u32) -> Color {
    match percent {
        0 => RED,
        1..20 => ORANGE,
        20..50 => YELLOW,
        _ => MINT,
    }
}

fn counter(loaded: u32, capacity: u32, reserve: u32, cost: u32) -> Color {
    if loaded.saturating_add(reserve) < cost {
        RED
    } else if loaded < cost {
        ORANGE
    } else if loaded.saturating_mul(4) < capacity {
        YELLOW
    } else {
        MINT
    }
}

fn readout(
    hud: crate::hud::PipDisplay,
    players: Query<(&Inventory, &Vitals)>,
    content: (Res<Catalog>, Res<PipData>, Res<Language>),
    cameras: Query<&PlayerView>,
    mut rows: Query<(&ViewOf, &mut Row, &mut Visibility)>,
    mut labels: Query<(Option<&GuestView>, &Label, &mut Text, &mut TextColor)>,
) {
    let (catalog, data, language) = content;
    for (view, mut last, mut row) in &mut rows {
        let actors = cameras.get(view.0).unwrap();
        let seat = actors.seat;
        let Ok((bag, stats)) = players.get(actors.owner) else {
            row.set_if_neq(Visibility::Hidden);
            continue;
        };
        let Some(id) = bag
            .held()
            .or_else(|| bag.active_paint())
            .filter(|_| hud.controls_visible(seat, stats))
        else {
            row.set_if_neq(Visibility::Hidden);
            last.values = None;
            continue;
        };
        row.set_if_neq(Visibility::Inherited);
        let def = catalog.get(id);
        if last.id != Some(id) {
            last.id = Some(id);
            last.values = None;
            last.toss = data.toss.contains_key(def.name.as_ref());
            last.stack = if last.toss {
                catalog.find(Kind::Item, &def.name, 0)
            } else {
                None
            };
        }
        let hp = (bag.durability(id).unwrap_or_default() * 100.).round() as u32;
        let loaded = bag.loaded(id);
        let ammo = bag.ammo_id(id).or(last.stack);
        let reserve = ammo.map_or(0, |a| bag.quantity(a));
        // A skill or level change can unlock the held weapon without touching
        // its condition or either ammunition counter.
        let entry = data.entry(def);
        let restricted =
            entry.kind == Kind::Weapon && crate::pip::weapon_restricted(&data, entry, stats);
        let values = Some((hp, ammo, loaded, reserve));
        if last.values == values && last.restricted == restricted && !language.is_changed() {
            continue;
        }
        last.values = values;
        last.restricted = restricted;
        let mag = entry.magazine(def.variant);
        let lookup = |key: &str| language.0.get(key).map_or("", |(s, _)| s.as_str());
        for (field, part, mut text, mut color) in &mut labels {
            if GuestView::seat(field) != seat {
                continue;
            }
            let (next, tint) = match (part, ammo) {
                (Label::Name, _) if entry.paint.is_some() => {
                    (lookup(&format!("item/{}", def.name)).to_owned(), MINT)
                }
                (Label::Name, _) => {
                    let key = format!("weapon/{}", def.name);
                    let mut name = lookup(&key);
                    if def.variant > 0 {
                        let variant = lookup(&format!("{key}^{}", def.variant));
                        if !variant.is_empty() {
                            name = variant;
                        }
                    }
                    if entry.shows_weapon_condition(last.toss) {
                        (format!("{name} ({hp}%)"), condition(hp))
                    } else {
                        (name.to_owned(), MINT)
                    }
                }
                (Label::Count, _) if last.toss => {
                    (reserve.saturating_add(loaded).to_string(), MINT)
                }
                (Label::Count, Some(_)) => (
                    format!("{loaded}/{} ({reserve})", mag.capacity),
                    counter(loaded, mag.capacity, reserve, mag.cost),
                ),
                (Label::Type, Some(a)) if !last.toss => (
                    lookup(&format!("item/{}", catalog.get(a).name)).to_owned(),
                    MINT,
                ),
                _ => (String::new(), MINT),
            };
            text.0 = next;
            color.0 = if restricted && matches!(part, Label::Name) {
                RED
            } else {
                tint
            };
        }
    }
}

fn progress(
    menu: Res<Menu>,
    story: Res<StoryState>,
    cameras: Query<&PlayerView>,
    actors: Query<(&Player, Option<&LocalMotion>, &Inventory)>,
    content: (Res<Catalog>, Res<PipData>, Res<Room>),
    time: Res<Time<Fixed>>,
    images: Res<Assets<Image>>,
    mut bars: Query<(&ViewOf, &mut Sprite, &mut Transform, &mut Visibility), With<Progress>>,
) {
    let (catalog, data, room) = content;
    for (camera, mut sprite, transform, mut visible) in &mut bars {
        let view = cameras.get(camera.0).unwrap();
        let Ok((player, motion, bag)) = actors.get(view.owner) else {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        };
        let (Some(id), Some(elapsed), false) = (
            bag.held(),
            bag.reload_progress(),
            menu.open_for(view.seat)
                || story
                    .for_actor(view.seat)
                    .is_some_and(|s| !s.hud || s.input_blocked()),
        ) else {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        };
        let def = catalog.get(id);
        let entry = data.entry(def);
        let duration = entry.magazine(def.variant).reload_ticks;
        let remaining = (1. - elapsed).clamp(0., 1.);
        if remaining * f32::from(duration) <= 1. {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        }
        let Some(image) = images.get(&sprite.image) else {
            continue;
        };
        let size = image.size_f32();
        let frame = (remaining * 11.).floor();
        let width = size.x / 12.;
        let rect = Rect::new(frame * width, 0., (frame + 1.) * width, size.y);
        sprite
            .reborrow()
            .map_unchanged(|s| &mut s.rect)
            .set_if_neq(Some(rect));
        sprite
            .map_unchanged(|s| &mut s.flip_x)
            .set_if_neq(player.facing < 0);
        // UnitPlayer creates this child once using standing height, even when crouched.
        let feet = LocalMotion::feet_at(player, motion, time.overstep_fraction());
        let at = feet + Vec2::Y * (player.standing_size(&room).y + 10. / TILE);
        transform
            .map_unchanged(|t| &mut t.translation)
            .set_if_neq(at.extend(4.5));
        visible.set_if_neq(Visibility::Visible);
    }
}
