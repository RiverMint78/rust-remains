//! GUI.showSelector and GUI.setFavs use the same row. Hovering at the bottom
//! only reveals the bindings and status, without entering selection mode.
use super::{PlayerId, PlayerView, UiFont, ViewOf, rect, spawn_readout};
use crate::{
    catalog::{Id, Role},
    client::GuestView,
    input::{Bindings, SHORTCUT_ACTIONS, ViewButtons, rebind::shortcut_label},
    inventory::Inventory,
    pip::{Content, FitLine, Selector},
    pip_data::Align,
    play::{Vitals, sats::Sats},
    story::Lessons,
    vector::Artwork,
};
use bevy::prelude::*;

const SLOTS: usize = 31;
const STEP: f32 = 30.;
const BANK_TOP: f32 = 220.;
const FAVORITES_ALPHA: f32 = 0.75;

fn bank_offset(slot: u8) -> i32 {
    // The injury diagram and the info feed already occupy the area above
    // the two banks. Keep the twelve number keys at their original Y.
    let keys = SHORTCUT_ACTIONS.len() as i32;
    match slot {
        25..=28 => keys + i32::from(slot - 25),
        29..=31 => keys + i32::from(slot - 29),
        _ => i32::from(slot - 1) % keys,
    }
}

#[test]
#[ignore = "requires the compiled HUD, including injury and AP layouts"]
fn shortcut_banks_clear_the_injury_diagram_and_bottom_readouts() {
    let art: crate::room::HudArt = crate::content::test_game().decode("hud").unwrap();
    let bottom = art
        .0
        .iter()
        .filter(|(name, _)| name.starts_with("status/") && name.matches('/').count() == 1)
        .map(|(_, [_, y, _, height])| y + height)
        .reduce(f32::max)
        .unwrap();
    let mut occupied = std::collections::BTreeSet::new();
    for slot in 1..=SLOTS as u8 {
        let right = (13..=28).contains(&slot);
        let row = bank_offset(slot);
        let center = BANK_TOP + STEP * row as f32;
        let lower_hud = if right {
            720. - 30.
        } else {
            720. - 20. + art.0["equipped_weapon"][1]
        };
        assert!(occupied.insert((right, row)));
        assert!(center - STEP / 2. >= bottom && center + STEP / 2. <= lower_hud);
    }
}

#[derive(Component, Default, PartialEq, Eq)]
#[require(Rows, super::status::Diagram)]
pub(super) struct Overview(pub bool);

#[derive(Component, Default)]
struct Rows {
    entries: [Option<Cached>; SLOTS],
}

#[derive(Component, Default)]
pub(crate) struct BottomReadout;

type Readouts<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static GuestView>,
        Option<&'static Text>,
        &'static InheritedVisibility,
        &'static ComputedNode,
        &'static UiGlobalTransform,
    ),
    With<BottomReadout>,
>;

fn free_edge(
    cursor: Vec2,
    window: &Window,
    scale: f32,
    readouts: &Readouts,
    seat: PlayerId,
) -> bool {
    // Ctr.onMouseMove1 uses the bottom 15 pixels. The equipment text overlaps
    // this strip. Test its laid-out fields so translations and DPI can vary.
    if cursor.y <= window.height() - 15. * scale {
        return false;
    }
    let physical = cursor * window.scale_factor();
    !readouts
        .iter()
        .any(|(guest, text, visible, node, transform)| {
            GuestView::seat(guest) == seat
                && visible.get()
                && text.is_none_or(|t| !t.0.is_empty())
                && node.contains_point(*transform, physical)
        })
}

pub(super) fn install(app: &mut App) {
    app.register_required_components::<Camera2d, Overview>()
        .add_systems(
            Update,
            (visibility.after(super::scale), draw.after(visibility)),
        );
}

pub(super) fn visibility(
    mut views: Query<(&ViewOf, &PlayerView, &mut Overview)>,
    windows: Query<(&Window, &ViewButtons)>,
    readouts: Readouts,
    options: Res<crate::options::GameOptions>,
    hud: super::PipDisplay,
    (players, lessons): (Query<(&PlayerId, &Sats, &Vitals, &Selector)>, Res<Lessons>),
) {
    for (view, actors, mut overview) in &mut views {
        let Ok((window, input)) = windows.get(view.0) else {
            continue;
        };
        let Ok((&seat, sats, stats, selector)) = players.get(actors.operator) else {
            overview.set_if_neq(Overview(false));
            continue;
        };
        let edge = options.show_favorites
            && !selector.showing_ammo()
            && input.cursor.is_some_and(|p| {
                free_edge(
                    p,
                    window,
                    super::scale_factor(window.size()),
                    &readouts,
                    seat,
                )
            });
        overview.set_if_neq(Overview(
            actors.operator == actors.owner
                && (edge || selector.showing_gear())
                && hud.controls_visible(seat, stats)
                && (edge || !hud.menu.open_for(seat))
                && (seat != PlayerId::HOST || !hud.menu.unfocused && !lessons.active())
                && !sats.planning(),
        ));
    }
}

#[test]
fn bottom_edge_overview_skips_visible_equipment_text() {
    use crate::equipped::Label;
    use bevy::{ecs::system::RunSystemOnce, window::WindowResolution};

    let mut world = World::new();
    for (label, x, text, visibility) in [
        (Label::Name, 300., "物品", InheritedVisibility::VISIBLE),
        (Label::Count, 600., "3", InheritedVisibility::HIDDEN),
        (Label::Type, 900., "", InheritedVisibility::VISIBLE),
    ] {
        world.spawn((
            label,
            Text::new(text),
            visibility,
            ComputedNode {
                size: vec2(240., 60.),
                ..default()
            },
            UiGlobalTransform::from_xy(x, 2100.),
        ));
    }
    world
        .run_system_once(|readouts: Readouts| {
            let window = Window {
                resolution: WindowResolution::new(3840, 2160).with_scale_factor_override(2.),
                ..default()
            };
            let edge = |x, y| free_edge(vec2(x, y), &window, 1.5, &readouts, PlayerId::HOST);
            assert!(!edge(150., 1060.));
            assert!(free_edge(
                vec2(150., 1060.),
                &window,
                1.5,
                &readouts,
                PlayerId(1)
            ));
            assert!(edge(300., 1060.) && edge(450., 1060.));
            assert!(edge(150., 1079.) && edge(960., 1060.));
            assert!(!edge(960., 1050.));
        })
        .unwrap();
}

struct Cached {
    root: Entity,
    id: Id,
    count: Option<Readout>,
}

#[derive(Clone, Copy, PartialEq)]
enum Readout {
    Quantity(u32),
    Cooldown(u32),
}

fn draw(
    mut commands: Commands,
    mut views: Query<(Entity, &PlayerView, Ref<Overview>, &mut Rows)>,
    c: Content,
    players: Query<(Ref<Inventory>, Ref<Vitals>)>,
    server: Res<Artwork>,
    font: Res<UiFont>,
) {
    for (camera, actors, overview, mut rows) in &mut views {
        if !overview.0 {
            if overview.is_changed() {
                for cached in rows.entries.iter_mut().filter_map(Option::take) {
                    commands.entity(cached.root).despawn();
                }
            }
            continue;
        }
        let Ok((bag, stats)) = players.get(actors.operator) else {
            continue;
        };
        let keys = c.keys.as_ref();
        let cooldowns_only = !overview.is_changed() && !bag.is_changed() && !c.keys.is_changed();
        if cooldowns_only && !stats.is_changed() {
            continue;
        }
        let quantities = c.item_counts(&bag, (1..=SLOTS as u8).filter_map(|slot| bag.slot(slot)));
        for (i, previous) in rows.entries.iter_mut().enumerate() {
            if cooldowns_only
                && !matches!(
                    previous.as_ref().and_then(|row| row.count),
                    Some(Readout::Cooldown(_))
                )
            {
                continue;
            }
            let slot = i as u8 + 1;
            let next = bag.slot(slot).map(|id| {
                let row = Row {
                    id,
                    slot: Some(slot),
                    offset: bank_offset(slot),
                };
                let count = if c.catalog.get(id).role == Role::Spell {
                    Some(Readout::Cooldown(stats.spells.remaining(id).ceil() as u32))
                } else {
                    quantities(id).map(Readout::Quantity)
                };
                (row, count)
            });
            if !c.keys.is_changed()
                && previous.as_ref().map(|old| (old.id, old.count))
                    == next.as_ref().map(|(row, count)| (row.id, *count))
            {
                continue;
            }
            if let Some(old) = previous.take() {
                commands.entity(old.root).despawn();
            }
            let Some((row, count)) = next else { continue };
            // Preserve the slot's authored vertical position. Put the second
            // bank against the opposite edge so it clears the centered wheel.
            let mut origin = rect(224., BANK_TOP, 0., 0.);
            if (13..=28).contains(&slot) {
                origin.right = origin.left;
                origin.left = Val::Auto;
            }
            let root = spawn_readout(&mut commands, camera, (origin, GlobalZIndex(19)))
                .with_children(|parent| row.paint(parent, (&c, keys), &server, &font, count, false))
                .id();
            *previous = Some(Cached {
                root,
                id: row.id,
                count,
            });
        }
    }
}

pub(crate) struct Row {
    pub(crate) id: Id,
    pub(crate) slot: Option<u8>,
    pub(crate) offset: i32,
}

impl Row {
    pub(crate) fn draw(
        &self,
        parent: &mut ChildSpawnerCommands,
        c: &Content,
        count: Option<u32>,
        server: &Artwork,
        font: &UiFont,
    ) {
        self.paint(
            parent,
            (c, &c.keys),
            server,
            font,
            count.map(Readout::Quantity),
            true,
        );
    }

    fn paint(
        &self,
        parent: &mut ChildSpawnerCommands,
        (c, keys): (&Content, &Bindings),
        server: &Artwork,
        font: &UiFont,
        count: Option<Readout>,
        wheel: bool,
    ) {
        // visualGUI.fav.s1 and selector.s1 are the same symbol. The
        // inventory row is horizontally scaled by 0.6485 in that clip.
        let selected = wheel && self.offset == 0;
        let alpha = if wheel {
            [1., 1., 125. / 256., 61. / 256.][self.offset.unsigned_abs() as usize]
        } else {
            FAVORITES_ALPHA
        };
        let y = self.offset as f32 * STEP;
        let mint = Color::srgb_u8(0, 255, 153);
        let area = |x, w, h: f32| Node {
            overflow: Overflow::clip(),
            ..rect(x, y - h / 2., w, h)
        };
        let mut image = |key: &str, x: f32, w, h| {
            let mut sprite = parent.spawn((
                area(x - w / 2., w, h),
                ImageNode {
                    image_mode: bevy::ui::widget::NodeImageMode::Stretch,
                    color: Color::WHITE.with_alpha(alpha),
                    ..ImageNode::new(server.load(format!("pip/{key}")))
                },
            ));
            if selected && key == "row" {
                sprite.insert(BoxShadow::new(mint, px(0.), px(0.), px(1.), px(6.)));
            }
        };
        image("row", 0., 364., 25.);
        let entry = c.entry(self.id);
        // Ammunition has no weapon skill. Use the same compiled glyph as
        // the inventory, which also maps both magic skills to one glyph.
        let icon = format!("icon_{}", entry.icon);
        if let Some(&[_, _, w, h]) = c.data.layout.get(&icon) {
            image(&icon, -135.45, w, h);
        }
        // GUI.selectW reserves the right column for ammo or cooldown.
        // Measure the actual glyphs before fitting a long localized line.
        let mut label = |text: &str, x, width, align, color: Color| {
            parent.spawn((
                rect(x, y - 16. * UiFont::LINE / 2., width, 16. * UiFont::LINE),
                Text::new(text),
                TextLayout::default().with_no_wrap(),
                FitLine::new(align),
                UiFont::DENSE,
                font.text(16.),
                TextColor(color.with_alpha(alpha)),
            ));
        };
        let name_width = if count.is_some() {
            129.95 + 117.55 - 2.
        } else {
            278.5
        };
        label(c.name(self.id), -117.55, name_width, Align::Left, mint);
        if let Some(slot) = self.slot {
            let key = shortcut_label(keys, slot);
            label(&key, -218.5, 63., Align::Right, Color::srgb_u8(255, 255, 0));
        }
        if let Some(count) = count {
            let text = match count {
                Readout::Quantity(n) => n.to_string(),
                Readout::Cooldown(0) => c.text("gui/ready").to_owned(),
                Readout::Cooldown(seconds) => format!("{seconds} {}", c.text("gui/sec")),
            };
            label(&text, 129.95, 47.8, Align::Right, mint);
        }
    }
}
