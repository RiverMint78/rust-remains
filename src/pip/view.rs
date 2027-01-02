use super::*;
use bevy::text::ComputedTextBlock;
mod ammo;
mod journal;
mod rows;
pub(super) mod stand;
mod status;
mod trade;
mod vault;
mod weapon;
mod work;
use crate::{
    catalog::{Detail, Role},
    client::UiFont,
    input::rebind,
    pip_data::{Align, ArmorSpec, Recipe},
    play::save::Slot,
};
pub(super) use rows::sync_rows;
pub(super) use status::animate_signs;

#[derive(Component)]
pub(super) struct Screen;

// Keep inspection below the scroll rail and help above it. Each layer
// owns its children, so a pointer crossing never replaces the page.
#[derive(Component)]
pub(super) struct Panel {
    footer_end: Option<f32>,
    kind: Layer,
}

enum Layer {
    Detail,
    Hint(Target),
}

struct Canvas<'a, 'w, 'world, 'state> {
    portraits: &'a mut crate::client::title::PortraitView<'world, 'state>,
    stage: Stage,
    parent: &'a mut ChildSpawnerCommands<'w>,
    server: &'a crate::vector::Artwork,
    font: &'a UiFont,
    data: &'a PipData,
    footer_end: Option<f32>,
    clock: Option<status::PlayedClock>,
}

/// Single-line fields use the actual shaped text, including fallbacks and
/// colored spans. The trailing number has priority over the item's name.
#[derive(Component, Clone, Copy)]
pub(crate) struct FitLine {
    align: Align,
    pub(crate) trailing: Option<(Entity, f32)>,
}

impl FitLine {
    pub(crate) fn new(align: Align) -> Self {
        Self {
            align,
            trailing: None,
        }
    }
}

pub(super) fn fit_lines(
    mut lines: Query<
        (
            &FitLine,
            &Node,
            &ComputedUiRenderTargetInfo,
            &ComputedTextBlock,
            &mut UiTransform,
        ),
        Changed<ComputedTextBlock>,
    >,
    blocks: Query<&ComputedTextBlock>,
) {
    for (line, node, target, block, mut transform) in &mut lines {
        let Val::Px(width) = node.width else { continue };
        let measured = |b: &ComputedTextBlock| b.buffer().full_width() / target.scale_factor();
        let text = measured(block);
        if text <= 0. || !text.is_finite() {
            continue;
        }
        let reserved = line.trailing.map_or(0., |(entity, gap)| {
            blocks.get(entity).map_or(0., |b| measured(b) + gap)
        });
        let scale = ((width - reserved) / text).clamp(0., 1.);
        let free = width - text * scale;
        let inset = match line.align {
            Align::Left => 0.,
            Align::Center => free * 0.5,
            Align::Right => free,
        };
        // UiTransform scales around the box center. Preserve the authored
        // anchor and leave the line height and neighboring hit areas alone.
        let x = inset - width * (1. - scale) * 0.5;
        transform.set_if_neq(UiTransform {
            translation: Val2::px(
                (x * target.scale_factor()).round() / target.scale_factor(),
                0.,
            ),
            scale: vec2(scale, 1.),
            ..default()
        });
    }
}

const PINK: Color = Color::srgb_u8(252, 127, 237);

pub(super) const MINT: Color = Color::srgb_u8(0, 255, 153);
type Runs = Vec<(String, Color)>;

// The title and PipBuck share the same slot metadata, labels and emphasis.
pub(crate) fn save_preview(info: &crate::play::save::Preview, lang: &Language) -> (String, Runs) {
    let text = |key: &str| lang.0.get(key).map_or("", |(s, _)| s.as_str());
    let mut spans = vec![
        (info.level.to_string(), YELLOW),
        (
            format!("\n{}\n\n{}: ", text(&info.land), text("pip/diff")),
            MINT,
        ),
        (
            text(&format!("gui/dif{}", info.difficulty)).to_owned(),
            YELLOW,
        ),
    ];
    for (enabled, key, color) in [
        (info.hardcore && !info.dead, "gui/opt2", MINT),
        (info.dead, "pip/dead", Color::srgb_u8(255, 51, 51)),
        (info.limited_weight, "gui/opt6", MINT),
        (info.random_growth, "gui/opt4", MINT),
    ] {
        if enabled {
            spans.push((format!("\n{}", text(key)), color));
        }
    }
    for (label, value) in [
        ("gui/version", crate::VERSION_LABEL),
        ("pip/tgame", info.played.as_str()),
        ("pip/saved", info.date.as_str()),
    ] {
        spans.push((format!("\n{}: ", text(label)), MINT));
        spans.push((value.to_owned(), YELLOW));
    }
    (format!("{}: ", text("pip/level")), spans)
}

enum RowName<'a> {
    Plain(&'a str),
    Heading(&'a str),
    Rainbow(&'a str),
}

// Res.rainbow cycles PipPage's red, or, yel, green, blu and purp styles.
const RAINBOW: [Color; 6] = [
    Color::srgb_u8(255, 51, 51),
    Color::srgb_u8(255, 153, 0),
    Color::srgb_u8(255, 255, 51),
    Color::srgb_u8(51, 255, 51),
    Color::srgb_u8(0, 255, 255),
    Color::srgb_u8(180, 102, 255),
];

/// The menu has a different aspect ratio from the HUD. Keep logical window
/// pixels for pointer input and convert to Bevy UI units only for drawing.
#[derive(Clone, Copy)]
pub(super) struct Stage {
    pub(super) size: Vec2,
    origin: Vec2,
    scale: f32,
    pub(super) unit: f32,
    pub(super) dpi: f32,
}

impl Default for Stage {
    fn default() -> Self {
        Self::fit(vec2(1280., 720.))
    }
}

impl Stage {
    // visPipBuck.pr extends to x=1380.5, beyond the 1200-wide screen.
    const SIZE: Vec2 = vec2(1400., 800.);

    pub(super) fn fit(size: Vec2) -> Self {
        // PipBuck.resizeScreen centres the 1200-wide body 60 units left
        // of centre on wide screens. Scale this offset along with the page.
        let scale = crate::hud::fit_scale(size, Self::SIZE);
        let bounds = vec2(1320., Self::SIZE.y) * scale;
        let origin = if size.x > 1320. && size.y >= Self::SIZE.y {
            let available = (size - Self::SIZE * scale).max(Vec2::ZERO);
            ((size - bounds) * 0.5).min(available)
        } else {
            Vec2::ZERO
        };
        Self {
            size,
            origin,
            scale,
            unit: scale / crate::hud::scale_factor(size),
            dpi: 1.,
        }
    }

    pub(super) fn resize(&mut self, size: Vec2, dpi: f32) -> bool {
        if size.min_element() <= 0. || (self.size == size && self.dpi == dpi) {
            return false;
        }
        *self = Self::fit(size);
        self.dpi = dpi;
        true
    }

    pub(super) fn text_size(self, size: f32) -> f32 {
        UiFont::snap(size * self.unit, self.dpi * self.scale / self.unit)
    }

    // Draw the mark on the physical pixel grid, independent of font
    // bearings. Disjoint strokes keep dimmed items uniformly translucent.
    fn mark_rects(
        self,
        center: Vec2,
        mark: crate::inventory::Mark,
    ) -> impl Iterator<Item = [f32; 4]> {
        let scale = self.scale * self.dpi;
        let origin = self.origin * self.dpi;
        let center = (center * scale + origin).round() - origin;
        let r = (5. * scale).round().max(3.);
        let cap = if matches!(mark, crate::inventory::Mark::New) {
            1.
        } else {
            0.
        };
        let arm = r - cap;
        [
            [-arm, -1., 2. * arm, 2.],
            [-1., -arm, 2., arm - 1.],
            [-1., 1., 2., arm - 1.],
            [-2., -r, 4., cap],
            [-2., arm, 4., cap],
            [-r, -2., cap, 4.],
            [arm, -2., cap, 4.],
        ]
        .into_iter()
        .filter(|s| s[2] > 0. && s[3] > 0.)
        .map(move |[x, y, w, h]| {
            [
                (center.x + x) / scale,
                (center.y + y) / scale,
                w / scale,
                h / scale,
            ]
        })
    }

    pub(super) fn point(self, pixel: Vec2) -> Vec2 {
        (pixel - self.origin) / self.scale
    }

    pub(super) fn pixel(self, point: Vec2) -> Vec2 {
        self.origin + point * self.scale
    }

    pub(super) fn rect(self, [x, y, w, h]: [f32; 4], by: Vec2) -> Node {
        Node {
            position_type: PositionType::Absolute,
            left: px((x + by.x) * self.unit),
            top: px((y + by.y) * self.unit),
            width: px(w * self.unit),
            height: px(h * self.unit),
            ..default()
        }
    }
}

#[test]
fn inventory_cross_is_centered_on_physical_pixels() {
    for (width, dpi) in [(1920., 1.), (960., 1.), (1280., 1.25)] {
        let mut stage = Stage::fit(vec2(width, width * 0.5625));
        stage.dpi = dpi;
        let center = vec2(211.275, 184.);
        let mut bounds = Rect::EMPTY;
        for [x, y, w, h] in stage.mark_rects(center, crate::inventory::Mark::New) {
            let a = stage.pixel(vec2(x, y)) * dpi;
            let b = stage.pixel(vec2(x + w, y + h)) * dpi;
            assert!(a.distance(a.round()) < 0.001 && b.distance(b.round()) < 0.001);
            bounds = bounds.union(Rect::from_corners(a, b));
        }
        assert!(
            bounds
                .center()
                .distance((stage.pixel(center) * dpi).round())
                < 0.001
        );
        assert!((bounds.width() - bounds.height()).abs() < 0.001);
    }
}

#[test]
fn pip_stage_keeps_the_right_column_and_pointer_together() {
    for size in [
        vec2(800., 600.),
        vec2(1280., 720.),
        vec2(1280., 800.),
        vec2(1400., 900.),
        vec2(1440., 900.),
        vec2(1920., 1080.),
        vec2(3440., 1440.),
    ] {
        let stage = Stage::fit(size);
        let edge = vec2(1380.5, 646.15);
        assert!(stage.pixel(edge).cmple(size).all());
        let drawn =
            (stage.origin / stage.scale + edge) * stage.unit * crate::hud::scale_factor(size);
        assert!(stage.point(drawn).distance(edge) < 0.001);
    }
    assert_eq!(Stage::fit(vec2(1920., 1080.)).origin, vec2(300., 140.));
    let qhd = Stage::fit(vec2(2560., 1440.));
    let page = Stage::fit(vec2(1920., 1080.));
    let point = vec2(1380.5, 646.);
    assert!(qhd.pixel(point).distance(page.pixel(point) * (4. / 3.)) < 0.001);
}

#[test]
fn binding_art_uses_the_full_cell_height_and_stays_centered() {
    for left in [285., 417.] {
        let [x, y, w, h] = fit_art([0., 0., 22., 23.], [left, 13., 130., 19.]);
        assert_eq!(h, 19.);
        assert!((x + w * 0.5 - (left + 65.)).abs() < 0.001);
        assert!((y + h * 0.5 - 22.5).abs() < 0.001);
    }
}

fn fit_art([_, _, w, h]: [f32; 4], [x, y, width, height]: [f32; 4]) -> [f32; 4] {
    let scale = (width / w).min(height / h);
    let (w, h) = (w * scale, h * scale);
    [x + (width - w) * 0.5, y + (height - h) * 0.5, w, h]
}

impl Canvas<'_, '_, '_, '_> {
    fn panel(&mut self, kind: Layer) {
        self.parent.spawn((
            Panel {
                footer_end: self.footer_end,
                kind,
            },
            self.stage
                .rect([0., 0., Stage::SIZE.x, Stage::SIZE.y], Vec2::ZERO),
        ));
    }

    fn image(&mut self, path: String, area: [f32; 4], by: Vec2, alpha: f32) {
        self.texture(self.server.load(path), area, by, alpha);
    }

    fn texture(&mut self, image: Handle<Image>, area: [f32; 4], by: Vec2, alpha: f32) {
        self.parent.spawn((
            self.stage.rect(area, by),
            ImageNode {
                image_mode: bevy::ui::widget::NodeImageMode::Stretch,
                color: Color::WHITE.with_alpha(alpha),
                ..ImageNode::new(image)
            },
        ));
    }
    fn outfit(&mut self, appearance: crate::room::Appearance, outfit: Option<&str>) -> f32 {
        let (image, area, info_y) = self.portraits.outfit(appearance, outfit, self.stage.scale);
        self.parent.spawn((
            self.stage.rect(
                [area.min.x, area.min.y, area.width(), area.height()],
                Vec2::ZERO,
            ),
            ImageNode::new(image),
        ));
        info_y
    }

    fn selection(&mut self, row: &str, by: Vec2) {
        let [x, y, w, h] = self.data.layout[row];
        let density = self.stage.scale * self.stage.dpi;
        let thickness = density.round().max(1.) * self.stage.unit / density;
        let mut frame = self.stage.rect([x, y - 0.5, w, h + 1.], by);
        frame.border = UiRect::all(px(thickness));
        self.parent.spawn((frame, BorderColor::all(MINT)));
    }

    fn art(&mut self, key: &str, by: Vec2) {
        self.image(format!("pip/{key}"), self.data.layout[key], by, 1.);
    }
    fn icon(&mut self, icon: &str, by: Vec2, alpha: f32) {
        if icon == "money" {
            let area = fit_art(self.data.layout["stat_9"], self.data.layout["icon_food"]);
            self.image("pip/stat_9".into(), area, by, alpha);
            return;
        }
        let key = format!("icon_{icon}");
        if let Some(&area) = self.data.layout.get(&key) {
            self.image(format!("pip/{key}"), area, by, alpha);
        }
    }
    fn label(&mut self, key: &str, by: Vec2, text: &str) {
        self.label_with_alpha(key, by, text, 1.);
    }
    fn label_with_alpha(&mut self, key: &str, by: Vec2, text: &str, alpha: f32) {
        let [r, g, b] = self.data.fields[key].rgb;
        self.colored(key, by, text, Color::srgb_u8(r, g, b).with_alpha(alpha));
    }
    fn rich_label(&mut self, c: &Content, field: &str, key: &str) {
        let [r, g, b] = self.data.fields[field].rgb;
        let palette = (Color::srgb_u8(r, g, b), YELLOW);
        let mut parts = c
            .story
            .formatted(&c.lang, key, &c.keys, palette, field == "top")
            .into_iter();
        if let Some((first, color)) = parts.next() {
            self.line(field, Vec2::ZERO, &first, color, parts);
        }
    }
    fn top(&mut self, c: &Content, id: &str) {
        let key = format!("pip/{id}");
        if !c.text(&key).is_empty() {
            self.art("top", Vec2::ZERO);
            self.rich_label(c, "top", &key);
        }
    }
    fn colored(&mut self, key: &str, by: Vec2, text: &str, color: Color) {
        self.line(key, by, text, color, None);
    }
    fn line(
        &mut self,
        key: &str,
        by: Vec2,
        text: &str,
        color: Color,
        spans: impl IntoIterator<Item = (String, Color)>,
    ) {
        if text.is_empty() {
            return;
        }
        let field = &self.data.fields[key];
        let align = match field.align {
            Align::Left => Justify::Left,
            Align::Center => Justify::Center,
            Align::Right => Justify::Right,
        };
        // Reserve an inset between the right-aligned count and the next
        // left-aligned column. Flash TextField has its own inner gutter.
        let mut area = field.rect;
        area[0] += 2.;
        area[2] -= 4.;
        let size = field.size;
        if key == "footer" {
            let Some(end) = self.footer_end else { return };
            area[2] = area[2].min(end - area[0] - size * 0.5);
        }
        if key == "ammo" || key == "fav" {
            area[2] -= field.size * 0.4;
        }
        if key == "fav" {
            // Keep the same right edge for single digits and e.g. ^Mouse5.
            let inset = field.size * 0.4;
            area[0] += inset;
            area[2] -= inset;
        }
        if matches!(key, "effect_value" | "skill_value") {
            let [left, _, width, _] = self.data.layout["save_row"];
            area[2] = left + width - area[0] - 2.;
        }
        let single = area[3] - 4. < 2. * field.size;
        let layout = if single {
            area[1] += (area[3] - size * UiFont::LINE) * 0.5;
            TextLayout::default().with_no_wrap()
        } else {
            area[1] += 2.;
            TextLayout::new(align, LineBreak::WordOrCharacter)
        };
        let mut node = self.stage.rect(area, by);
        if !single {
            node.overflow = Overflow::clip();
        }
        let font = self.font.text(self.stage.text_size(size));
        let mut label = self.parent.spawn((
            node,
            Text::new(text),
            layout,
            UiFont::DENSE,
            font.clone(),
            TextColor(color),
        ));
        if let Some(clock) = self.clock.take() {
            label.insert(clock);
        }
        if single {
            label.insert(FitLine::new(field.align));
        }
        for (text, shade) in spans {
            label.with_child((
                TextSpan::new(text),
                font.clone(),
                UiFont::DENSE,
                TextColor(shade),
            ));
        }
    }
    // Only the case and its fixed status lamps survive a Tab close.
    // These include native bitmaps as well as vector canvases.
    fn frame_art(&mut self, menu: &mut Menu, key: String) {
        let area = self.data.layout[&key];
        let image = menu
            .frame_images
            .entry(key)
            .or_insert_with_key(|key| self.server.load(format!("pip/{key}")));
        self.texture(image.clone(), area, Vec2::ZERO, 1.);
    }

    fn frame(&mut self, c: &Content, m: &mut Menu) {
        self.art("shadow", Vec2::ZERO);
        // Before entering a game, the title's lightweight options page
        // leaves the machine and its backlight hidden.
        if m.mode != MenuMode::Title {
            self.frame_art(m, "screen".into());
            self.frame_art(m, "frame".into());
        }
        self.art("page_border", Vec2::ZERO);
        if m.mode == MenuMode::Game {
            self.art("right_panel", Vec2::ZERO);
            for (section, by, field, label) in m.section_buttons() {
                let active = m.save_page().is_none() && m.section == section;
                if active {
                    self.art(&format!("{field}_active"), by);
                } else {
                    self.art(field, by);
                }
                self.label(field, by, c.pip(label));
            }
            self.art(
                if m.main_open() {
                    "save_main_active"
                } else {
                    "save_main"
                },
                Vec2::ZERO,
            );
            self.label("save_main", Vec2::ZERO, c.pip("main5"));
        }
        self.art("main", CLOSE);
        if m.mode == MenuMode::Title {
            self.label("main", CLOSE, c.pip("mainclose"));
        } else {
            let key = rebind::binding(&c.keys, Action::Pip);
            if !key.is_empty()
                && let Some((before, after)) = c.pip("main0").split_once("TAB")
            {
                self.label(
                    "main",
                    CLOSE,
                    &format!("{before}{}{after}", key.to_ascii_uppercase()),
                );
            } else {
                self.label("main", CLOSE, c.pip("mainclose"));
            }
        }
    }
    fn tabs(&mut self, c: &Content, m: &Menu, preferences: crate::options::GameOptions) {
        if m.shows_help() {
            self.art("help", Vec2::ZERO);
            self.label("help", Vec2::ZERO, "?");
        }
        if !m.main_open() && !m.showing(Section::Inventory) {
            return;
        }
        if m.main_open() {
            let active = match m.save_page() {
                Some(page) => Target::SaveTab(page),
                None if m.showing(Section::AutoTake) => Target::Section(Section::Options),
                None => Target::Section(m.section),
            };
            for (by, target, label) in m.main_tabs() {
                self.art(
                    if active == target {
                        "tab_active"
                    } else {
                        "tab"
                    },
                    by,
                );
                self.label("tab", by, c.pip(label));
            }
            if matches!(
                m.visible_section(),
                Some(Section::Options | Section::AutoTake)
            ) {
                for row in options::rows(self.data, m.showing(Section::AutoTake)) {
                    self.art("save_row", row.by);
                    self.label("save_slot", row.by, c.pip(row.key));
                    match row.item {
                        options::Item::Volume(channel) => options::slider(
                            self.parent,
                            self.stage,
                            self.data,
                            self.font,
                            row.by,
                            channel,
                            MINT,
                        ),
                        options::Item::Check(option) => {
                            let skin = if option.checked(&preferences) {
                                "dialNew_checkOpt1_active"
                            } else {
                                "dialNew_checkOpt1"
                            };
                            let icon = row.square(14.);
                            self.image(
                                format!("title/{skin}"),
                                [icon.min.x, icon.min.y, 14., 14.],
                                Vec2::ZERO,
                                1.,
                            );
                        }
                        options::Item::Selector(choice) => {
                            self.selector(&row, &choice.label(&preferences, c));
                        }
                        options::Item::AutoTake | options::Item::Fullscreen => {}
                    }
                }
                return;
            }
            if m.showing(Section::Log) {
                self.rows(None);
                return;
            }
            if m.showing(Section::Controls) {
                self.controls(c, m);
                return;
            }
        }
        if let Some(page) = m.save_page() {
            self.slots(c, m, page);
            return;
        }
        if m.limited_weight {
            self.art("mass", Vec2::ZERO);
        }
        self.top(c, &format!("invupr{}", m.tab));
        self.numbered_tabs(c, m, m.tab, "inv");
        for (i, by, icon) in m.filter_buttons() {
            self.art(
                if i == m.filter() {
                    "filter_active"
                } else {
                    "filter"
                },
                by,
            );
            if let Some(icon) = icon {
                self.icon(icon, by + vec2(641., -71.45), 1.);
            }
        }
    }
    fn numbered_tabs(&mut self, c: &Content, m: &Menu, current: u8, prefix: &str) {
        for (tab, by) in m.numbered_tabs() {
            self.art(if tab == current { "tab_active" } else { "tab" }, by);
            self.label("tab", by, c.pip(&format!("{prefix}{tab}")));
        }
    }
    fn log_row(&mut self, c: &Content, menu: &Menu, index: usize) {
        let Some(line) = c.history(menu).get(index) else {
            return;
        };
        let font = self.font.text(self.stage.text_size(12.));
        let mut row = self.parent.spawn((
            self.stage.rect([187., 159., 846., LOG_LINE], Vec2::ZERO),
            Text::default(),
            TextLayout::no_wrap(),
            font.clone(),
            UiFont::DENSE,
            TextColor(line.color),
            FitLine::new(Align::Left),
        ));
        for (part, bold) in line.parts() {
            if part.is_empty() {
                continue;
            }
            let mut style = font.clone();
            if bold {
                style.weight = bevy::text::FontWeight::BOLD;
            }
            row.with_child((
                TextSpan::new(part),
                style,
                UiFont::DENSE,
                TextColor(line.color),
            ));
        }
    }

    fn centered_control(&mut self, area: [f32; 4], text: impl Into<String>) {
        self.parent
            .spawn(Node {
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..self.stage.rect(area, Vec2::ZERO)
            })
            .with_child((
                Text::new(text),
                TextLayout::default().with_no_wrap(),
                self.font.text(self.stage.text_size(16.)),
                UiFont::DENSE,
                TextColor(MINT),
            ));
    }

    fn selector(&mut self, row: &options::Row, label: &str) {
        let [(_, left), (_, right)] = row.arrows();
        for (side, button) in [(1, left), (2, right)] {
            let center = button.center();
            self.image(
                format!("title/dialVid_b{side}Eye"),
                [center.x - 4., center.y - 8., 8., 16.],
                Vec2::ZERO,
                1.,
            );
        }
        self.centered_control(
            [
                left.max.x,
                left.min.y,
                right.min.x - left.max.x,
                left.height(),
            ],
            label,
        );
    }

    fn controls(&mut self, c: &Content, m: &Menu) {
        self.art("top", Vec2::ZERO);
        let tip = if m.listening.is_some() {
            "gui/setkeyinfo"
        } else {
            "pip/infokeys"
        };
        self.rich_label(c, "top", tip);
        self.rows(None);
    }

    fn controls_row(&mut self, c: &Content, m: &Menu, index: usize) {
        let by = Vec2::ZERO;
        let (action, id) = rebind::EDITABLE[index];
        self.art("save_row", by);
        let title = c.control_label(action, id);
        let column = self.data.layout["key1"];
        self.pair(
            ["save_slot", "save_land"],
            by,
            RowName::Plain(title),
            None,
            column[0] - 4.,
            MINT,
        );
        for (second, field) in [(false, "key1"), (true, "key2")] {
            self.art(field, by);
            let area = self.data.layout[field];
            if m.listening == Some((action, second)) {
                self.parent.spawn((
                    Node {
                        border: UiRect::all(px(1.)),
                        ..self.stage.rect(area, by)
                    },
                    BorderColor::all(YELLOW),
                ));
                continue;
            }
            let key = rebind::slot_name(&c.keys, action, second);
            if key.is_empty()
                && let Some(icon) = rebind::slot_mouse(&c.keys, action, second)
            {
                let name = format!("key_{icon}");
                let bounds = fit_art(self.data.layout[&name], area);
                self.image(format!("pip/{name}"), bounds, by, 1.);
                continue;
            }
            if !key.is_empty() {
                self.centered_control(area, key);
            }
        }
    }

    fn slots(&mut self, c: &Content, m: &Menu, page: Page) {
        let saves = m.saves.as_ref().unwrap();
        let load = page == Page::Load;
        self.top(c, if load { "infoload" } else { "infosave" });
        let selected = saves.selection();
        for (i, slot) in saves.slots.iter().enumerate() {
            let by = vec2(0., i as f32 * ROW_HEIGHT);
            self.art("save_row", by);
            if matches!(selected, Some(SaveTarget::Slot(slot)) if *slot == i) {
                self.selection("save_row", by);
            }
            let label = match slot {
                Slot::Empty => c.pip("freeslot").to_owned(),
                _ if i == 0 => c.pip("autoslot").to_owned(),
                _ => format!("{} {i}", c.pip("saveslot")),
            };
            self.label("save_label", by, &label);
            match slot {
                Slot::Empty => {}
                Slot::Invalid => self.colored("save_date", by, c.text("info/noLoadGame"), YELLOW),
                Slot::Saved(info) => {
                    self.label(
                        "save_player",
                        by,
                        &format!("{} ({})", c.character(&info.name), info.level),
                    );
                    self.label("save_land", by, c.text(&info.land));
                    self.label("save_stamp", by, &info.date);
                }
            }
        }
        if saves.file_allowed() {
            self.art("save_file", Vec2::ZERO);
            self.label(
                "save_file",
                Vec2::ZERO,
                c.pip(if load { "loadfile" } else { "savefile" }),
            );
        }
    }

    fn hint(&mut self, c: &Content, m: &Menu) {
        if m.hover == Target::File {
            let key = if m.save_page() == Some(Page::Load) {
                "flashRead"
            } else {
                "flashWrite"
            };
            self.colored("footer", Vec2::ZERO, c.pip(key), MINT);
            return;
        }
        // The live list remains available when help closes. Keep
        // its text from bleeding through the tinted panel meanwhile.
        self.parent.spawn((
            self.stage.rect(self.data.layout["help_panel"], Vec2::ZERO),
            BackgroundColor(Color::BLACK),
        ));
        self.art("help_panel", Vec2::ZERO);
        let key = if m.save_page().is_some() {
            "pip/helpSave".to_owned()
        } else if m.showing(Section::Journal) {
            "pip/helpWorld".to_owned()
        } else {
            format!("pip/helpInv{}", m.tab)
        };
        if m.hover == Target::Mass {
            let mut parts = rich(c, "pip/massInv0");
            parts.push(("\n\n".into(), MINT));
            parts.extend(rich(c, &format!("pip/massInv{}", m.tab.min(3))));
            let mut parts = parts.into_iter();
            if let Some((first, color)) = parts.next() {
                self.line("help_panel", Vec2::ZERO, &first, color, parts);
            }
        } else {
            self.rich_label(c, "help_panel", &key);
        }
    }

    fn stats(
        &mut self,
        m: &mut Menu,
        c: &Content,
        bag: &Inventory,
        v: &Vitals,
        weight: Option<[(f32, f32); 5]>,
    ) {
        let mut stat = |i: u8, value: String, color: Color, suffix: Option<String>| {
            let by = vec2(0., f32::from(i) * ROW_HEIGHT);
            self.art("stat_row", by);
            self.frame_art(m, format!("stat_{i}"));
            self.line("stat", by, &value, color, suffix.map(|text| (text, MINT)));
        };
        let medical = [
            (v.health, v.max_health),
            (v.organs[0], v.organ_hp),
            (v.organs[1], v.organ_hp),
            (v.organs[2], v.organ_hp),
            (v.blood, v.organ_hp),
            (v.magic_health, v.max_magic_health),
        ];
        for (i, (now, max)) in medical.into_iter().enumerate() {
            // PipBuck.ritem1 hides the disabled medical module's five rows
            // without moving equipment or currency up into their positions.
            if i == 0 || v.medical {
                stat(
                    i as u8,
                    now.round().to_string(),
                    condition_color(now / max),
                    Some(format!(" / {}", max.round())),
                );
            }
        }
        if let Some(kind) = v.pets.selected {
            let pet = v.pet_stats(kind);
            stat(
                6,
                pet.hp.round().to_string(),
                condition_color(pet.hp / pet.max_hp),
                Some(format!(" / {}", pet.max_hp.round())),
            );
        }
        for (i, equipped) in [(7, bag.held()), (8, bag.worn())] {
            if let Some(hp) = equipped.and_then(|id| bag.durability(id)) {
                stat(i, percent(hp), condition_color(hp), None);
            }
        }
        let money = c.count(bag, "money");
        stat(9, money.to_string(), YELLOW, None);
        if let Some(weight) = weight {
            for (i, (n, max)) in weight.into_iter().enumerate() {
                let by = Vec2::Y * ((10 + i) as f32 * ROW_HEIGHT);
                self.art("stat_row", by);
                self.frame_art(m, format!("stat_{}", i + 10));
                self.line(
                    "stat",
                    by,
                    &n.round().to_string(),
                    mass_color(n, max),
                    [(format!(" / {}", max.round()), MASS)],
                );
            }
        }
    }

    // Keep the same right edge while scrolling. If the list has no second
    // number, leave one em before the category and reclaim the unused space.
    fn value_edge(&self, second_number: bool) -> f32 {
        let hp = &self.data.fields["hp"];
        if second_number {
            hp.rect[0] + hp.rect[2]
        } else {
            self.data.fields["type"].rect[0] - hp.size
        }
    }

    // The two authored text boxes overlap. Reserve exactly the width of
    // the right-hand value, leaving the rest of this line for the name.
    fn item_name(&mut self, by: Vec2, name: &str, value: Option<String>, edge: f32, color: Color) {
        self.pair(["name", "hp"], by, RowName::Plain(name), value, edge, color);
    }

    fn pair(
        &mut self,
        fields: [&str; 2],
        by: Vec2,
        name: RowName<'_>,
        value: Option<String>,
        edge: f32,
        color: Color,
    ) {
        let label = &self.data.fields[fields[0]];
        let number = &self.data.fields[fields[1]];
        let mut area = label.rect;
        area[0] += 2.;
        area[2] = edge - area[0];
        area[1] += (area[3] - label.size * UiFont::LINE) * 0.5;
        let trailing = value.map(|value| {
            let count = self.parent.spawn((
                self.stage.rect(area, by),
                FitLine::new(Align::Right),
                Text::new(value),
                TextLayout::default().with_no_wrap(),
                self.font.text(self.stage.text_size(number.size)),
                UiFont::DENSE,
                TextColor(color),
            ));
            (count.id(), label.size * self.stage.unit * 0.5)
        });
        let mut font = self.font.text(self.stage.text_size(label.size));
        if matches!(name, RowName::Heading(_)) {
            font.weight = bevy::text::FontWeight::BOLD;
        }
        let mut text = self.parent.spawn((
            self.stage.rect(area, by),
            FitLine {
                align: Align::Left,
                trailing,
            },
            Text::new(match name {
                RowName::Plain(name) | RowName::Heading(name) => name,
                RowName::Rainbow(_) => "",
            }),
            TextLayout::default().with_no_wrap(),
            font.clone(),
            UiFont::DENSE,
            TextColor(color),
        ));
        if let RowName::Rainbow(name) = name {
            for (ch, shade) in name.chars().zip(RAINBOW.into_iter().cycle()) {
                text.with_child((
                    TextSpan::new(ch.to_string()),
                    font.clone(),
                    UiFont::DENSE,
                    TextColor(shade.with_alpha(color.alpha())),
                ));
            }
        }
    }

    fn list(&mut self, c: &Content, m: &Menu) {
        if m.rows.is_empty() {
            self.label("empty", Vec2::ZERO, c.pip("emptyinv"));
            return;
        }
        let head = vec2(0., -ROW_HEIGHT);
        self.colored("fav", head, c.pip("ii1"), YELLOW);
        let kind = m.inventory_kind();
        let show_weight = m.limited_weight && kind == Kind::Item;
        if show_weight {
            self.label("weight", head, c.pip("ii8"));
        }
        let edge = self.value_edge(
            show_weight
                || m.rows.iter().any(|&id| {
                    let item = c.entry(id);
                    if kind != Kind::Item {
                        !item.ammo.is_empty() || c.data.toss.contains_key(&item.id)
                    } else {
                        item.category == "valuables" && item.price > 0.
                    }
                }),
        );
        let heading = c.pip(if kind == Kind::Item { "ii5" } else { "ii3" });
        self.item_name(head, c.pip("ii2"), Some(heading.into()), edge, MINT);
        if kind != Kind::Armor {
            self.label(
                "type",
                head,
                c.pip(if kind == Kind::Weapon { "ii4" } else { "ii6" }),
            );
        }
        self.rows(Some(edge));
    }

    fn inventory_row(
        &mut self,
        c: &Content,
        m: &Menu,
        id: Id,
        actor: (&Inventory, &Vitals),
        edge: f32,
        counts: &impl Fn(Id) -> Option<u32>,
    ) {
        let by = Vec2::ZERO;
        let (bag, stats) = actor;
        let equipment = [
            bag.selected(),
            bag.selected_paint(),
            bag.selected_ammo(),
            bag.spell(),
            bag.spell_item(),
            bag.worn(),
            bag.accessory(),
        ];
        let it = c.entry(id);
        let selected = equipment.contains(&Some(id));
        self.art("row", by);
        if selected {
            self.selection("row", by);
        }
        let alpha = if bag.hidden(id) || (!selected && c.armor_locked(id, stats)) {
            0.4
        } else {
            1.
        };
        let color = MINT.with_alpha(alpha);
        if let Some(slot) = bag.shortcut(id) {
            let key = rebind::shortcut_label(&c.keys, slot);
            self.colored("fav", by, &key, YELLOW.with_alpha(alpha));
        } else if let Some(mark) = bag.mark(id) {
            let row = self.data.layout["row"];
            let right = self.data.fields["fav"].rect;
            let center = vec2((row[0] + right[0] + right[2]) * 0.5, row[1] + row[3] * 0.5);
            for rect in self.stage.mark_rects(center, mark) {
                self.parent.spawn((
                    self.stage.rect(rect, Vec2::ZERO),
                    BackgroundColor(YELLOW.with_alpha(alpha)),
                ));
            }
        }
        self.icon(&it.icon, by, alpha);
        if it.kind != Kind::Item {
            let thrown = c.data.toss.contains_key(&it.id);
            let condition = match c.catalog.get(id).role {
                Role::Outfit => bag.durability(id),
                Role::Equipment if it.shows_weapon_condition(thrown) => bag.durability(id),
                _ => None,
            }
            .map(percent);
            let title = c.gear_name(id, bag);
            let name = if c.catalog.get(id).alicorn_only {
                RowName::Rainbow(&title)
            } else {
                RowName::Plain(&title)
            };
            let text_color = if c.unavailable(id, bag, stats) {
                MINT.with_alpha(alpha * 0.6)
            } else {
                color
            };
            self.pair(["name", "hp"], by, name, condition, edge, text_color);
            if thrown || !it.ammo.is_empty() {
                self.colored(
                    "ammo",
                    by,
                    &counts(id).unwrap_or_default().to_string(),
                    color,
                );
            }
            if !thrown && !it.ammo.is_empty() {
                self.colored("type", by, c.text(&format!("item/{}", it.ammo)), color);
            }
        } else {
            self.item_name(
                by,
                c.name(id),
                Some(bag.quantity(id).to_string()),
                edge,
                color,
            );
            if let InventoryAction::Discard(items) = &m.inventory_action
                && let Some(n) = items.get(&id)
            {
                self.colored("type", by, &format!("{}: {n}", c.pip("drop")), YELLOW);
            } else {
                let category = c.category(it);
                self.colored(
                    "type",
                    by,
                    category.split_once(' ').map_or(category, |(_, name)| name),
                    color,
                );
            }
            if m.limited_weight {
                if it.mass > 0. {
                    self.label_with_alpha(
                        "weight",
                        by,
                        &mass_text(it.mass * bag.quantity(id) as f32),
                        alpha,
                    );
                }
            } else if it.category == "valuables" && it.price > 0. {
                self.colored("ammo", by, &it.price.to_string(), color);
            }
        }
    }

    fn detail_title(&mut self, title: &str) -> f32 {
        self.label("title", Vec2::ZERO, title);
        self.data.fields["info"].rect[1]
    }

    fn detail(&mut self, c: &Content, id: Id, bag: &Inventory, stats: &Vitals) {
        let item = c.entry(id);
        if item.tab == 5 {
            // Explosives share an inventory stack and a launchable weapon.
            // Their blast belongs in both views, not in the bullet modifier list.
            if let (gear, ItemUse::Weapon(_)) =
                c.data.item_use(&c.catalog, id, SelectionSource::Ordinary)
            {
                let y = self.detail_title(c.name(id));
                self.product_info(c, gear, bag, stats, y, None);
            } else {
                self.ammunition(c, id, stats);
            }
            return;
        }
        let mut y = self.detail_title(&c.gear_name(id, bag));
        if item.category == "scheme" {
            let plan = self
                .data
                .recipes
                .iter()
                .find(|r| r.plan == item.id)
                .expect("compiled plan");
            let product = plan.display_id(&c.catalog);
            self.product_info(c, product, bag, stats, y, Some(plan));
            return;
        }
        let def = c.catalog.get(id);
        match &def.detail {
            Detail::Image {
                symbol,
                frame,
                scale,
            } => {
                let preview = &self.data.previews[&(symbol.to_string(), *frame)];
                // Preview positions reported by setIco are relative to the page.
                self.image(
                    format!("details/{}", preview.path),
                    [
                        preview.x,
                        preview.y,
                        preview.width * scale,
                        preview.height * scale,
                    ],
                    vec2(165., 72.),
                    1.,
                );
                y = preview.info_y + 72.;
            }
            Detail::Outfit => {
                y = self.outfit(stats.appearance, Some(&item.id));
            }
            _ => {}
        }
        self.product_info(c, id, bag, stats, y, None);
    }

    // A plan shows its product's description without equipping it, looking
    // up a magazine in the bag, or reserving space for an owned-item preview.
    fn product_info(
        &mut self,
        c: &Content,
        id: Id,
        bag: &Inventory,
        stats: &Vitals,
        y: f32,
        plan: Option<&Recipe>,
    ) {
        let (intro, text) = Self::product_text(c, id, bag, stats, plan);
        self.description("info", Some(y), intro, text);
    }

    fn product_text(
        c: &Content,
        id: Id,
        bag: &Inventory,
        stats: &Vitals,
        plan: Option<&Recipe>,
    ) -> (Runs, Runs) {
        let def = c.catalog.get(id);
        let item = c.entry(id);
        let key = c.key(id);
        let mut detail_key = format!("info_{key}");
        if def.variant > 0 {
            let variant = format!("{detail_key}^{}", def.variant);
            if !c.text(&variant).is_empty() {
                detail_key = variant;
            }
        }
        let mut description = rich(c, &detail_key);
        if description.is_empty() && item.paint.is_some() {
            description = rich(c, "info_pip/paint");
        }
        // PipPage.infoStr treats a defensive spell as its inventory item.
        // The attack weapon's level gate does not apply to Spell.cast.
        let mut spans = if item.kind == Kind::Weapon && def.role != Role::Spell {
            weapon::details(c, id, bag, stats, plan.is_none())
        } else {
            Runs::new()
        };
        let level = if plan.is_some() {
            0
        } else {
            bag.armor_level(id)
        };
        if let Some(armor) = c.data.armor_for(def, level) {
            armor_values(c, armor, &mut spans);
        }
        if item.perk_limit > 0 {
            let current = stats.progress.perk(&item.perk);
            spans.push((c.text(&format!("eff/{}", item.perk)).to_owned(), PINK));
            spans.push((
                format!(": {} {current}/{}", c.pip("level"), item.perk_limit),
                MINT,
            ));
        }
        consumable_values(c, item, bag, stats, &mut spans);
        if item.kind == Kind::Item {
            inventory_values(c, item, stats, &mut spans);
        }
        // PipPage.infoStr puts the item description before its effects.
        let has_values = !spans.is_empty();
        let item_first = (item.kind == Kind::Item || def.role == Role::Spell)
            && has_values
            && !description.is_empty();
        let intro = if item_first {
            description.push(("\n\n".into(), MINT));
            std::mem::take(&mut description)
        } else {
            Vec::new()
        };
        if !description.is_empty() {
            if has_values {
                spans.push(("\n\n".into(), MINT));
            }
            spans.extend(description);
        }
        if let Some(recipe) = plan {
            work::append_recipe(&mut spans, c, recipe, bag, stats);
        }
        (intro, spans)
    }

    fn description(
        &mut self,
        key: &str,
        y: Option<f32>,
        intro: Vec<(String, Color)>,
        spans: impl IntoIterator<Item = (String, Color)>,
    ) {
        let mut intro = intro.into_iter();
        let (text, color) = intro.next().unwrap_or_else(|| (String::new(), MINT));
        let field = &self.data.fields[key];
        let mut area = field.rect;
        if let Some(top) = y {
            area[3] -= top - area[1];
            area[1] = top;
        }
        // The authored info height extends underneath the action buttons.
        // Keep the last line reachable even when the confirmation row is open.
        let [left, bottom, width, _] = self.data.fields["footer"].rect;
        // The curved right edge narrows at the footer. Keep wrapped text
        // inside the same safe width and scroll in complete line increments.
        area[0] += 2.;
        area[1] += 2.;
        area[2] = (area[2] - 4.).min(left + width - area[0]);
        let line = field.size * UiFont::LINE;
        area[3] = (area[3].min(bottom - area[1]) / line).floor() * line;
        let mut pane = self.stage.rect(area, Vec2::ZERO);
        pane.flex_direction = FlexDirection::Column;
        pane.overflow = Overflow {
            x: OverflowAxis::Clip,
            y: OverflowAxis::Scroll,
        };
        let size = field.size * self.stage.unit;
        let font = self.font.text(size);
        // Let Bevy wrap the entire rich text at its actual display width.
        // Only the enclosing viewport clips it. Text spans share the font.
        self.parent
            .spawn((
                pane,
                ScrollPosition::default(),
                scroll::Pane(line * self.stage.unit),
            ))
            .with_children(|parent| {
                let mut body = parent.spawn((
                    Node {
                        width: Val::Percent(100.),
                        flex_shrink: 0.,
                        ..default()
                    },
                    Text::new(text),
                    TextLayout::linebreak(bevy::text::LineBreak::WordOrCharacter),
                    font.clone(),
                    UiFont::DENSE,
                    TextColor(color),
                ));
                for (text, color) in intro.chain(spans) {
                    body.with_child((
                        TextSpan::new(text),
                        font.clone(),
                        UiFont::DENSE,
                        TextColor(color),
                    ));
                }
            });
        scroll::draw(self.parent, scroll::Rail::Detail);
    }
}

const MASS: Color = Color::srgb_u8(153, 204, 255);

fn mass_color(n: f32, max: f32) -> Color {
    if n > max {
        Color::srgb_u8(255, 51, 51)
    } else {
        MASS
    }
}
fn mass_text(n: f32) -> String {
    ((n * 100.).round() / 100.).to_string()
}

fn condition_color(fraction: f32) -> Color {
    if fraction < 0.25 {
        Color::srgb_u8(255, 51, 51)
    } else if fraction < 0.5 {
        Color::srgb_u8(255, 153, 0)
    } else {
        MINT
    }
}

fn percent(f: f32) -> String {
    format!("{}%", (f * 100.).round())
}

fn label_line(out: &mut Runs, c: &Content, key: &str) {
    let gap = if out.is_empty() { "" } else { "\n" };
    out.push((format!("{gap}{}: ", c.pip(key)), MINT));
}

fn line(out: &mut Runs, c: &Content, key: &str, value: impl ToString, tint: Color) {
    label_line(out, c, key);
    out.push((value.to_string(), tint));
}

fn inventory_values(c: &Content, item: &Entry, stats: &Vitals, out: &mut Runs) {
    inventory_mass(c, item, stats, out);
    if item.sell > 0. {
        line(out, c, "sell", item.sell, YELLOW);
    }
}

fn inventory_mass(c: &Content, item: &Entry, stats: &Vitals, out: &mut Runs) {
    if stats.progress.rules.limited_weight && item.mass > 0. {
        if !out.is_empty() {
            out.push(("\n".into(), MINT));
        }
        line(out, c, "mass", mass_text(item.mass), MASS);
        if item.vault_tab != 0 {
            let tab = c.pip(&format!("vault{}", item.vault_tab));
            out.push((format!(" ({tab})"), MINT));
        }
    }
}

// PipPage.infoStr shows nominal protection before the durability adjustment.
fn armor_values(c: &Content, a: &ArmorSpec, out: &mut Runs) {
    if a.qual > 0. {
        line(out, c, "aqual", percent(a.qual), YELLOW);
    }
    for (key, value) in [("armor", a.armor), ("marmor", a.marmor)] {
        if value > 0. {
            line(out, c, key, value.round(), YELLOW);
        }
    }
    for (key, value) in [("dexter", a.dexter), ("sneak", a.sneak)] {
        if value != 0. {
            line(out, c, key, percent(value), YELLOW);
        }
    }
    for (key, value) in [
        ("meleedamage", a.melee - 1.),
        ("gunsdamage", a.guns - 1.),
        ("spelldamage", a.magic - 1.),
        ("critch", a.crit),
    ] {
        if value != 0. {
            line(
                out,
                c,
                key,
                format!("{:+}%", (value * 100.).round()),
                YELLOW,
            );
        }
    }
    for (key, value) in [
        ("radx", a.radx),
        ("bullet", a.bullet),
        ("expl", a.expl),
        ("phis", a.phis),
        ("blade", a.blade),
        ("fang", a.fang),
        ("fire", a.fire),
        ("laser", a.laser),
        ("plasma", a.plasma),
        ("spark", a.spark),
        ("crio", a.crio),
        ("venom", a.venom),
        ("acid", a.acid),
        ("necro", a.necro),
    ] {
        if value != 0. {
            line(out, c, key, percent(value), YELLOW);
        }
    }
}

fn rich(c: &Content, key: &str) -> Vec<(String, Color)> {
    c.story
        .formatted(&c.lang, key, &c.keys, (MINT, YELLOW), false)
}

fn effect_text_key(c: &Content, effect: &str, rank: u8) -> String {
    let key = format!("info_eff/{effect}");
    let ranked = format!("{key}/{rank}");
    if c.text(&ranked).is_empty() {
        key
    } else {
        ranked
    }
}

pub(super) fn draw(
    mut commands: Commands,
    (mut m, preferences): (ResMut<Menu>, Res<crate::options::GameOptions>),
    title: Option<Res<crate::client::title::Title>>,
    mut preview: Local<Option<Entity>>,
    screens: Query<Entity, With<Screen>>,
    surface: surface::Surface,
    c: Content,
    (server, font, mut outlines): (Res<crate::vector::Artwork>, Res<UiFont>, stand::Outlines),
    actor: Query<(Ref<Inventory>, &Vitals)>,
    mut portraits: crate::client::title::PortraitView,
) {
    let Some((bag, stats)) = m.actor(actor) else {
        return;
    };
    let bag_changed = bag.is_changed();
    let bag = &*bag;
    // Keep the hidden shell through one PostUpdate for layout, glyphs and
    // vector sizing. It never owns input, menu state or inventory rows.
    if let Some(root) = preview.take() {
        commands.entity(root).try_despawn();
    }
    if title.is_none() && !m.open && m.frame_images.is_empty() {
        let stage = m.stage;
        let mut shell = Menu {
            section: Section::Inventory,
            tab: 1,
            limited_weight: stats.progress.rules.limited_weight,
            ..default()
        };
        let mut root = commands.spawn((
            stage.rect(
                [0., 0., Stage::SIZE.x, Stage::SIZE.y],
                stage.origin / stage.scale,
            ),
            Visibility::Hidden,
        ));
        root.with_children(|parent| {
            let mut canvas = Canvas {
                portraits: &mut portraits,
                stage,
                parent,
                server: &server,
                font: &font,
                data: &c.data,
                clock: None,
                footer_end: None,
            };
            canvas.frame(&c, &mut shell);
            canvas.tabs(&c, &shell, *preferences);
            canvas.stats(&mut shell, &c, bag, stats, None);
        });
        let root = root.id();
        m.bind_root(&mut commands, root);
        *preview = Some(root);
        m.frame_images = shell.frame_images;
    }
    // A deferred use can finish after the click has rebuilt the rows.
    if m.open
        && m.showing(Section::Inventory)
        && bag_changed
        && m.inventory_kind() == Kind::Item
        && m.rows.iter().any(|&id| bag.quantity(id) == 0)
    {
        m.refresh(&c, bag, stats);
    }
    if !m.dirty {
        return;
    }
    m.dirty = false;
    m.changed_items.clear();
    for e in screens.iter().filter(|&e| surface.owns(&m, e)) {
        commands.entity(e).despawn();
    }
    if !m.open || !m.showing(Section::Stand) {
        outlines.clear();
    }
    if !m.open {
        portraits.clear();
        return;
    }

    let stage = m.stage;
    let offset = stage.origin / stage.scale;
    let extent = stage.size / stage.scale;
    let screen = commands
        .spawn((
            Screen,
            // Flash adds vpip below vgui in World. All in-game pages share
            // this layer; their darkener covers the world, not its live HUD.
            GlobalZIndex(if m.mode == MenuMode::Defeat {
                300
            } else if m.covers_gameplay_hud() {
                100
            } else {
                -1
            }),
            ZIndex(1), // above world captions in the same global layer
            stage.rect([0., 0., Stage::SIZE.x, Stage::SIZE.y], offset),
        ))
        .with_children(|parent| {
            parent.spawn((
                stage.rect([0., 0., extent.x, extent.y], -offset),
                BackgroundColor(Color::BLACK.with_alpha(0.72)),
            ));
            // Transient messages replace the totals, keeping both the file
            // and confirmation buttons clear of the active footer line.
            let confirm = m.confirmation();
            let notice = if m.confirm_title {
                Some("info_pip/returnTitle")
            } else {
                m.notice.map(|(key, _)| key)
            };
            let footer_end =
                if m.save_page().is_some() || m.showing(Section::Status) && m.status.page == 6 {
                    c.data.layout["save_file"][0]
                } else if confirm.is_some() {
                    c.data.layout["ok"][0]
                } else {
                    c.data.fields["footer"].rect[0] + c.data.fields["footer"].rect[2]
                };
            let mut canvas = Canvas {
                portraits: &mut portraits,
                stage,
                parent,
                server: &server,
                font: &font,
                data: &c.data,
                clock: None,
                footer_end: notice.is_none().then_some(footer_end),
            };
            if m.showing(Section::Stand) {
                canvas.stand(&c, &m, &mut outlines);
                canvas.panel(Layer::Detail);
                return;
            }
            canvas.frame(&c, &mut m);
            if m.system_error(stats) {
                canvas.label("pip_error_title", Vec2::ZERO, c.pip("piperror"));
                canvas.label("pip_error_info", Vec2::ZERO, c.text("info_pip/piperror"));
                return;
            }
            let weight = (m.mode == MenuMode::Game && m.limited_weight)
                .then(|| stats.carried_mass(bag, &c.catalog, &c.data));
            if m.showing(Section::Appearance) {
                canvas.stats(&mut m, &c, bag, stats, weight);
                let hover = if let Target::Mirror(control) = m.hover {
                    Some(control)
                } else {
                    None
                };
                if let Some(editor) = m.mirror.as_mut() {
                    canvas.portraits.draw_editor(
                        canvas.parent,
                        editor,
                        hover,
                        (&font, &server, &c.lang),
                        stage.unit,
                        stage.scale,
                    );
                }
                return;
            }
            canvas.tabs(&c, &m, *preferences);
            if m.mode == MenuMode::Game {
                canvas.stats(&mut m, &c, bag, stats, weight);
            }
            match m.visible_section() {
                Some(Section::Status) => canvas.status(&c, &m, stats),
                Some(Section::Journal) => canvas.journal(&c, &m, preferences.training),
                Some(Section::Work) => canvas.work(&c, &m),
                Some(Section::Vault) => canvas.vault(&c, &m, weight),
                Some(Section::Trade) => canvas.trade(&c, &m, bag, stats),
                Some(Section::Inventory) => {
                    let mut text = Vec::new();
                    if !m.limited_weight || m.inventory_kind() != Kind::Weapon {
                        text.push((format!("{}: ", c.pip("caps")), MINT));
                        text.push((c.count(bag, "money").to_string(), YELLOW));
                    }
                    if let Some(weight) = weight
                        && notice.is_none()
                    {
                        let groups: &[(usize, &str)] = match m.tab {
                            1 => &[(0, "allweap"), (1, "allmagic")],
                            3 => &[(2, "allmass1")],
                            4 => &[(4, "allmass3")],
                            5 => &[(3, "allmass2")],
                            _ => &[],
                        };
                        for &(i, label) in groups {
                            let (n, max) = weight[i];
                            text.push((format!("    {}: ", c.pip(label)), MINT));
                            text.push((
                                format!("{}/{}", mass_text(n), max.round()),
                                mass_color(n, max),
                            ));
                        }
                    }
                    let mut parts = text.into_iter();
                    if let Some((first, color)) = parts.next() {
                        canvas.line("footer", Vec2::ZERO, &first, color, parts);
                    }
                    canvas.list(&c, &m);
                }
                _ => {}
            }
            if let Some((_, label)) = confirm {
                canvas.art("ok", Vec2::ZERO);
                canvas.label("ok", Vec2::ZERO, c.pip(label));
            }
            canvas.panel(Layer::Detail);
            if m.needs_list_rail() {
                scroll::draw(canvas.parent, scroll::Rail::List);
            }
            if m.shows_help() {
                canvas.panel(Layer::Hint(Target::Outside));
            }
            if let Some(key) = notice {
                canvas.footer_end = Some(footer_end);
                canvas.colored("footer", Vec2::ZERO, c.text(key), YELLOW);
            }
        })
        .id();
    m.bind_root(&mut commands, screen);
}

/// Mouse movement updates inspection and hints separately. Adding a fresh pane
/// also refreshes the same target after a purchase, repair or page change.
pub(super) fn inspect(
    mut commands: Commands,
    mut panels: Query<(Entity, &mut Panel)>,
    surface: surface::Surface,
    mut m: ResMut<Menu>,
    options: Res<crate::options::GameOptions>,
    c: Content,
    server: Res<crate::vector::Artwork>,
    font: Res<UiFont>,
    mut portraits: crate::client::title::PortraitView,
    actor: Query<(&Inventory, &Vitals)>,
) {
    if !m.open {
        portraits.clear();
        return;
    }
    let Some((bag, stats)) = m.actor(actor) else {
        return;
    };
    for (entity, mut panel) in &mut panels {
        if !surface.owns(&m, entity) {
            continue;
        }
        let added = panel.is_added();
        match panel.kind {
            Layer::Detail => {
                if !added && m.detail.rendered {
                    continue;
                }
                m.detail.rendered = true;
            }
            Layer::Hint(previous) => {
                let next = match m.hover {
                    Target::Help => Target::Help,
                    Target::Mass => Target::Mass,
                    Target::File => Target::File,
                    _ => Target::Outside,
                };
                if previous == next {
                    continue;
                }
                panel.kind = Layer::Hint(next);
                if next == Target::Outside {
                    commands.entity(entity).despawn_children();
                    continue;
                }
            }
        }
        commands
            .entity(entity)
            .despawn_children()
            .with_children(|parent| {
                let mut canvas = Canvas {
                    parent,
                    stage: m.stage,
                    server: &server,
                    font: &font,
                    data: &c.data,
                    portraits: &mut portraits,
                    clock: None,
                    footer_end: panel.footer_end,
                };
                if matches!(panel.kind, Layer::Hint(_)) {
                    canvas.hint(&c, &m);
                    return;
                }
                if let Some(saves) = m.saves.as_ref().filter(|s| s.page.is_some()) {
                    let preview = match saves.selection() {
                        Some(SaveTarget::File(path)) => {
                            canvas.colored("title", Vec2::ZERO, c.pip("savefile"), MINT);
                            let prompt =
                                format!("{}\n\n{}", c.pip("confirmOverwrite"), path.display());
                            canvas.colored("save_info", Vec2::ZERO, &prompt, YELLOW);
                            return;
                        }
                        Some(SaveTarget::Slot(i)) => Some(*i),
                        None => match m.inspected {
                            Target::Slot(i) => Some(i),
                            _ => None,
                        },
                    };
                    if let Some(Slot::Saved(info)) = preview.and_then(|i| saves.slots.get(i)) {
                        canvas.label("title", Vec2::ZERO, c.character(&info.name));
                        canvas.outfit(info.appearance, info.outfit.as_deref());
                        let (label, spans) = save_preview(info, &c.lang);
                        canvas.line("save_info", Vec2::ZERO, &label, MINT, spans);
                    }
                    return;
                }
                match m.section {
                    Section::Inventory | Section::Vault => {
                        if let Target::Row(Line::Item(id) | Line::Vault(id)) = m.inspected {
                            canvas.detail(&c, id, bag, stats);
                        }
                    }
                    Section::Status => canvas.status_info(&c, &m, bag, stats),
                    Section::Trade => canvas.trade_info(&c, &m, bag, stats),
                    Section::Journal => {
                        canvas.journal_info(&c, &m, bag, stats, options.filter_language)
                    }
                    Section::Work => canvas.work_info(&c, &m, bag, stats),
                    Section::Stand => {
                        if let Target::Exhibit(id) = m.inspected
                            && let Some(item) =
                                m.stand.exhibits.iter().find(|e| id == e.id && e.owned)
                        {
                            canvas.stand_info(&c, item, bag, stats);
                        }
                    }
                    Section::Options | Section::AutoTake => {
                        if let Some(row) = options::rows(&c.data, m.showing(Section::AutoTake))
                            .find(|row| row.inspected(m.inspected))
                        {
                            canvas.rich_label(&c, "info", &format!("info_pip/{}", row.key));
                        }
                    }
                    Section::Controls => {
                        if let Some((a, id)) = m.control_tip() {
                            canvas.label("title", Vec2::ZERO, c.control_label(a, id));
                            canvas.rich_label(&c, "info", &format!("controls/{id}"));
                        }
                    }
                    Section::Log | Section::Appearance => {}
                }
            });
    }
}

fn consumable_values(c: &Content, item: &Entry, bag: &Inventory, stats: &Vitals, out: &mut Runs) {
    use crate::pip::status::round_tenth;
    if item.category == "book"
        && c.data
            .progression
            .find(&item.id)
            .is_some_and(|ability| !ability.perk)
    {
        line(out, c, "skillup", c.text(&format!("eff/{}", item.id)), PINK);
    }
    if let Some(spell) = c.data.spells.get(&item.id) {
        let strain = round_tenth(spell.mana * stats.spell_cost_factor());
        let cooldown = round_tenth(stats.spell_cooldown(spell.cooldown));
        let sec = c.text("gui/sec");
        let skill = if spell.tele { "eff/tele" } else { "eff/magic" };
        line(
            out,
            c,
            "dmana2",
            format!("{} ({strain})", spell.mana),
            YELLOW,
        );
        line(
            out,
            c,
            "culd",
            format!("{}{sec} ({cooldown}{sec})", spell.cooldown),
            YELLOW,
        );
        line(out, c, "is1", c.text(skill), PINK);
    }
    if item.hp > 0. || item.gradual > 0. {
        let (hp, gradual) = item.hp_recovery(stats.heal_mult);
        line(out, c, "healhp", hp.round(), YELLOW);
        if item.gradual > 0. {
            out.push(("+".into(), MINT));
            out.push((gradual.round().to_string(), YELLOW));
        }
    }
    for (key, amount) in [
        ("healrad", item.radiation * stats.heal_mult),
        ("healcut", item.cut),
        ("healpoison", item.poison),
        ("healorgan", item.organ),
        ("healorgans", item.organs),
        ("healblood", item.blood),
        ("healmana", item.mana),
    ] {
        if amount != 0. {
            line(out, c, key, amount.round(), YELLOW);
        }
    }

    if let Some(food) = c.data.consumables.get(&item.id)
        && food.kind != crate::pip_data::UseKind::Device
    {
        if food.effect.as_deref() == Some("drunk") {
            line(out, c, "alcohol", food.seconds / 10., YELLOW);
        }
        if food.contamination > 0. {
            line(out, c, "rad", food.contamination, YELLOW);
        }
        if let Some(effect) = &food.effect
            && effect != "drunk"
        {
            let spec = &c.data.timed_effects[effect];
            let rank = stats
                .drug_rank(spec)
                .unwrap_or_else(|| spec.rank(food.seconds));
            label_line(out, c, "refeff");
            out.extend(rich(c, &effect_text_key(c, effect, rank)));
            let bonus = rich(c, &format!("effect_bonus/{effect}/{rank}"));
            if !bonus.is_empty() {
                out.push(("\n".into(), MINT));
                out.extend(bonus);
            }
        }
    }
    if item.id == "rep" {
        match stats.kit_repair(bag, &c.catalog, &c.data) {
            Ok(plan) => {
                out.push((c.name(plan.weapon).to_owned(), MINT));
                line(
                    out,
                    c,
                    "ii3",
                    format!("{} -> {}", percent(plan.before), percent(plan.after)),
                    YELLOW,
                );
            }
            Err(reason) => out.push((c.text(reason).to_owned(), MINT)),
        }
    }
    if let Some(kind) = item.pet_info() {
        let pet = stats.pet_stats(kind);
        line(
            out,
            c,
            "hp",
            format!("{}/{}", pet.hp.round(), pet.max_hp.round()),
            YELLOW,
        );
        line(out, c, "skin", pet.skin.round(), YELLOW);
        if pet.vulnerability < 1. {
            let percent = ((1. - pet.vulnerability) * 100.).round();
            line(out, c, "allresist", format!("{percent}%"), YELLOW);
        }
        line(out, c, "damage", pet.damage.round(), YELLOW);
    }
}
