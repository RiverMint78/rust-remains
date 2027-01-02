use super::*;
use crate::pip::journal::{Body, Tab};
use crate::pip_data::{BestiaryKind, Quest};

// PipPage.setStyle(".dark") marks completed objectives.
const DARK: Color = Color::srgb_u8(0, 126, 75);

// PipPage.infoQuest supplies the same text to the journal and the shop.
// An unaccepted job has a description, but its objectives are still private.
pub(super) fn quest_body(c: &Content, bag: &Inventory, quest: &Quest) -> Runs {
    let mut text = rich(c, &quest.info_key());
    let campaign = c.journey.campaign.read();
    if !quest.active(&campaign) {
        return text;
    }
    if let Some(vendor) = &quest.vendor {
        let employer = c.text(&format!("unit/{vendor}"));
        if !employer.is_empty() {
            text.push((format!("\n\n{employer}"), MINT));
        }
    }
    let stages = quest.stages.iter().filter(|s| s.visible(&campaign));
    for (i, stage) in stages.enumerate() {
        let status = stage.status(&campaign, &c.catalog, bag);
        let (color, highlight) = if status.done {
            (DARK, YELLOW.with_alpha(0.5))
        } else {
            (MINT, YELLOW)
        };
        let gap = match i {
            0 if text.is_empty() => "",
            0 => "\n\n",
            _ => "\n",
        };
        let name = if status.hidden {
            "?????"
        } else {
            c.text(&stage.name_key())
        };
        text.push((format!("{gap}{}.", i + 1), highlight));
        text.push((format!(" {name}"), color));
        if let Some((count, needed)) = status.progress {
            text.push((" (".into(), color));
            text.push((format!("{count}/{needed}"), highlight));
            text.push((")".into(), color));
            if status.pending > 0 {
                text.push((" (".into(), color));
                text.push((format!("+{}", status.pending), highlight));
                text.push((")".into(), color));
            }
        }
        if stage.optional {
            text.push((format!(" ({})", c.text("pip/nn")), color));
        }
    }
    text
}

impl Canvas<'_, '_, '_, '_> {
    pub(super) fn journal(&mut self, c: &Content, m: &Menu, help: bool) {
        let journal = &m.journal;
        self.numbered_tabs(c, m, journal.tab as u8, "info");
        if journal.tab == Tab::Local {
            if !maps::allowed(&c.room, c.journey.scene.at) {
                self.label("journal_empty", Vec2::ZERO, c.pip("emptymap"));
                return;
            }
            self.art("map_local", Vec2::ZERO);
            self.parent.spawn((
                maps::Panel,
                Node {
                    overflow: Overflow::clip(),
                    ..self.stage.rect(self.data.layout["map_local"], Vec2::ZERO)
                },
            ));
            for key in maps::BUTTONS {
                self.parent.spawn((
                    maps::Button {
                        key,
                        hovered: false,
                    },
                    self.stage.rect(self.data.layout[key], Vec2::ZERO),
                    ImageNode {
                        image_mode: bevy::ui::widget::NodeImageMode::Stretch,
                        ..ImageNode::new(self.server.load(format!("pip/{key}")))
                    },
                ));
            }
            return;
        }
        if journal.rows.is_empty() && journal.tab == Tab::Quests {
            self.label("journal_empty", Vec2::ZERO, c.pip("emptytasks"));
        }
        if journal.tab == Tab::Bestiary {
            self.label("bestiary_count", -Vec2::Y * ROW_HEIGHT, c.pip("frag"));
        }
        if journal.tab == Tab::World && journal.travel {
            self.top(c, "infotravel");
        }
        if journal.tab == Tab::World {
            self.art("map_world", Vec2::ZERO);
            let mut hints = Vec::new();
            for row in &journal.rows {
                let Body::Land {
                    index,
                    travel,
                    area,
                    visited,
                } = row.body
                else {
                    continue;
                };
                let id = &c.data.destinations[index].id;
                let selected = journal.destination.as_ref() == Some(id);
                let alpha = if travel == MapTravel::Available {
                    1.
                } else {
                    0.5
                };
                let ring = if selected {
                    "pip/map_ring2"
                } else {
                    "pip/map_ring1"
                };
                self.image(ring.into(), area, Vec2::ZERO, alpha);
                self.image(format!("pip/map_{id}"), area, Vec2::ZERO, alpha);
                if c.journey.at_destination(id, &c.room.region) {
                    let [x, y, w, h] = area;
                    let scale = w / 42.;
                    let center = x + w * 0.5;
                    let bottom = y + h - scale;
                    for (width, height, color) in [
                        (23., 7., Color::srgb_u8(0, 18, 8)),
                        (19., 3., Color::srgb_u8(255, 224, 83)),
                    ] {
                        let size = vec2(width, height) * scale;
                        self.parent.spawn((
                            self.stage.rect(
                                [center - size.x * 0.5, bottom - size.y * 0.5, size.x, size.y],
                                Vec2::ZERO,
                            ),
                            BackgroundColor(color),
                        ));
                    }
                }
                if help && !visited {
                    hints.push((area, alpha));
                }
            }
            // Nearby pins must not cover the tips of another pin's arrows.
            for (area, alpha) in hints {
                let [x, y, w, h] = area;
                let size = 120. * w / 42.;
                self.parent.spawn((
                    maps::Animation::Destination,
                    self.stage.rect(
                        [x + (w - size) * 0.5, y + (h - size) * 0.5, size, size],
                        Vec2::ZERO,
                    ),
                    ImageNode {
                        image_mode: bevy::ui::widget::NodeImageMode::Stretch,
                        color: Color::WHITE.with_alpha(alpha),
                        ..ImageNode::new(self.server.load("pip/map_new"))
                    },
                ));
            }
        }
        self.rows(None);
    }

    pub(super) fn journal_row(&mut self, c: &Content, m: &Menu, index: usize) {
        let by = Vec2::ZERO;
        let journal = &m.journal;
        let row = &journal.rows[index];
        self.art("journal_row", by);
        if let Body::Bestiary { index, kills } = row.body {
            let [x, _, w, _] = self.data.fields["bestiary_count"].rect;
            let (indent, heading) = match c.data.bestiary[index].kind {
                BestiaryKind::Section => ("", true),
                BestiaryKind::Group => ("      ", true),
                BestiaryKind::Species => ("            ", false),
            };
            let label = format!("{indent}{}", row.title);
            self.pair(
                ["bestiary_name", "bestiary_count"],
                by,
                if heading {
                    RowName::Heading(&label)
                } else {
                    RowName::Plain(&label)
                },
                (kills > 0).then(|| kills.to_string()),
                x + w - 2.,
                MINT,
            );
            return;
        }
        let alpha = if row.done { 0.4 } else { 1. };
        if let Some(icon) = row.icon {
            let key = format!("journal_icon{icon}");
            if let Some(&rect) = self.data.layout.get(&key) {
                self.image(format!("pip/{key}"), rect, by, alpha);
            }
        }
        let name = if row.done {
            format!("{} ({})", row.title, c.pip("done"))
        } else {
            row.title.clone()
        };
        self.colored("journal_name", by, &name, MINT.with_alpha(alpha));
    }

    pub(super) fn journal_info(
        &mut self,
        c: &Content,
        m: &Menu,
        bag: &Inventory,
        stats: &Vitals,
        filter: bool,
    ) {
        let journal = &m.journal;
        let Target::Row(Line::Journal(index)) = m.inspected else {
            return;
        };
        let Some(row) = journal.rows.get(index) else {
            return;
        };
        match &row.body {
            Body::Quest(i) => {
                self.label("journal_title", Vec2::ZERO, &row.title);
                let text = quest_body(c, bag, &c.data.quests[*i]);
                self.description("journal_info", None, text, None);
            }
            Body::Land { index, visited, .. } => {
                self.label("world_title", Vec2::ZERO, &row.title);
                let land = &c.data.destinations[*index];
                let id = &land.id;
                let text = rich(c, &format!("info_map/{id}"));
                let mut spans = Vec::new();
                let campaign = c.journey.campaign.read();
                let passed = campaign.land_cleared(id);
                if !visited {
                    spans.push((format!("\n\n{}", c.pip("ls1")), Color::srgb_u8(0, 255, 255)));
                } else if passed || land.base {
                    let key = if passed { "ls2" } else { "ls4" };
                    spans.push((format!("\n\n{}", c.pip(key)), Color::srgb_u8(255, 153, 0)));
                } else if land.floors
                    && let Some(stage) = campaign.unlocked_stage(id)
                {
                    let floor = u32::from(stage) + 1;
                    spans.push((format!("\n\n{}: {floor}", c.pip("ls3")), YELLOW));
                }
                if let Some((done, total)) = c.atlas.trial_progress(id, &campaign.triggers) {
                    spans.push((format!("\n{}: {done}/{total}", c.pip("kolProb")), YELLOW));
                }
                if land.recommended > 0 {
                    spans.push((
                        format!("\n\n{} {}", c.pip("recLevel"), land.recommended),
                        MINT,
                    ));
                    if stats.progress.level < land.recommended {
                        spans.push((format!("\n\n{}", c.pip("wrLevel")), MINT));
                    }
                }
                let burden = stats.travel_burden(|| bag.mass(&c.catalog, &c.data));
                if burden > 0 {
                    let warning = c.pip(&format!("speedshtr{}", burden.min(3)));
                    spans.push((format!("\n\n{warning}"), Color::srgb_u8(255, 51, 51)));
                    spans.push((format!("\n{}", c.pip("speedshtr0")), MINT));
                }
                self.description("world_info", None, text, spans);
            }
            Body::Note(id) => {
                let top = self.data.fields["journal_title"].rect[1];
                let spans = c.story.note(id, &c.keys, &stats.name, filter);
                self.description("journal_info", Some(top), spans, None);
            }
            Body::Bestiary { index, kills } => {
                self.label("journal_title", Vec2::ZERO, &row.title);
                let [x, mut y, width, _] = self.data.fields["journal_info"].rect;
                if let Some(icon) = &c.data.bestiary[*index].icon {
                    let origin = Vec2::from_array(icon.origin);
                    let size = Vec2::from_array(icon.size);
                    // Keep at least half the right pane for the scrollable
                    // description, even with a large boss portrait.
                    let height = (self.data.fields["footer"].rect[1] - y - 20.) * 0.5;
                    let display = size * (vec2(width, height) / size).min_element().min(1.);
                    self.parent.spawn((
                        self.stage.rect(
                            [x + (width - display.x) * 0.5, y + 2., display.x, display.y],
                            Vec2::ZERO,
                        ),
                        ImageNode {
                            rect: Some(Rect::from_corners(origin, origin + size)),
                            image_mode: bevy::ui::widget::NodeImageMode::Stretch,
                            ..ImageNode::new(self.server.load(icon.path.clone()))
                        },
                    ));
                    y += display.y;
                }
                self.description(
                    "journal_info",
                    Some(y + 20.),
                    c.bestiary_text(*index, *kills),
                    None,
                );
            }
        }
    }
}
