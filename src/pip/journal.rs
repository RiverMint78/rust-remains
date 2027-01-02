//! PipPageInfo sorts quests by state, main status and localized title.
//! Pinned notes come first, followed by the most recent conversations.
use super::*;
use crate::pip_data::{BestiaryEntry, BestiaryKind};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Local = 1,
    Quests = 2,
    World = 3,
    Notes = 4,
    Bestiary = 5,
}

pub(super) const TABS: [Tab; 5] = [
    Tab::Local,
    Tab::Quests,
    Tab::World,
    Tab::Notes,
    Tab::Bestiary,
];

pub(super) enum Body {
    Quest(usize),
    Land {
        index: usize,
        area: [f32; 4],
        travel: MapTravel,
        visited: bool,
    },
    Note(String),
    Bestiary {
        index: usize,
        kills: u32,
    },
}

// Flash records the initial help entries in the journal itself. Keep the
// first occurrence of each ID before sorting pinned and recent notes.
fn note_ids<'a>(initial: &'a [String], saved: &'a [String]) -> impl Iterator<Item = &'a String> {
    let mut seen = std::collections::HashSet::with_capacity(initial.len() + saved.len());
    initial
        .iter()
        .chain(saved)
        .filter(move |&id| seen.insert(id.as_str()))
}

#[test]
fn journal_notes_merge_saved_help_and_repeat_visits_in_first_seen_order() {
    let initial = ["helpControl", "helpGl1", "helpGl2"].map(String::from);
    let saved = [
        "helpGl1",
        "first",
        "helpControl",
        "second",
        "first",
        "helpGl2",
    ]
    .map(String::from);
    assert_eq!(
        note_ids(&initial, &saved)
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["helpControl", "helpGl1", "helpGl2", "first", "second"]
    );
}

/// The source order defines families. A recorded zero (e.g. a phoenix
/// encounter) reveals a species and its family without claiming a kill.
fn bestiary_count(
    entries: &[BestiaryEntry],
    index: usize,
    defeats: &BTreeMap<String, u32>,
) -> Option<u32> {
    match entries[index].kind {
        BestiaryKind::Section => Some(0),
        BestiaryKind::Group => entries[index + 1..]
            .iter()
            .take_while(|entry| matches!(entry.kind, BestiaryKind::Species))
            .filter_map(|entry| defeats.get(&entry.id).copied())
            .reduce(u32::saturating_add),
        BestiaryKind::Species => defeats.get(&entries[index].id).copied(),
    }
}

#[test]
fn bestiary_counts_only_discovered_species_in_their_own_group() {
    use BestiaryKind::*;
    let entries = [
        ("chapter", Section),
        ("birds", Group),
        ("phoenix", Species),
        ("insects", Group),
        ("ant", Species),
        ("roach", Species),
    ]
    .map(|(id, kind)| BestiaryEntry {
        id: id.into(),
        kind,
        icon: None,
        step: 5,
        facts: vec![],
    });
    let mut defeats = BTreeMap::from([("ant".into(), 2), ("roach".into(), 4)]);
    let counts =
        |defeats: &_| std::array::from_fn::<_, 6, _>(|i| bestiary_count(&entries, i, defeats));
    assert_eq!(
        counts(&defeats),
        [Some(0), None, None, Some(6), Some(2), Some(4)]
    );
    defeats.insert("phoenix".into(), 0);
    assert_eq!(
        counts(&defeats),
        [Some(0), Some(0), Some(0), Some(6), Some(2), Some(4)]
    );
}

pub(super) struct Row {
    pub title: String,
    pub icon: Option<u8>,
    pub done: bool,
    pub body: Body,
}

#[derive(Default)]
pub(super) struct Journal {
    pub tab: Tab,
    pub map: super::maps::Viewport,
    pub rows: Vec<Row>,
    pub travel: bool,
    pub destination: Option<String>,
    accept_all: bool,
}

#[test]
fn unlocked_map_markers_do_not_create_a_list_scrollbar() {
    let mut menu = Menu {
        section: Section::Journal,
        ..default()
    };
    menu.journal.tab = Tab::World;
    for index in 0..=ROWS {
        menu.journal.rows.push(Row {
            title: String::new(),
            icon: None,
            done: false,
            body: Body::Land {
                index,
                area: [0.; 4],
                travel: MapTravel::Available,
                visited: true,
            },
        });
    }
    assert_eq!(menu.list_len(), 0);
    assert_eq!(menu.journal.rows.len(), ROWS + 1);
}

impl Journal {
    /// World destinations are map markers. Only text lists own a row rail.
    pub(super) fn list(&self) -> &[Row] {
        match self.tab {
            Tab::Quests | Tab::Notes | Tab::Bestiary => &self.rows,
            Tab::Local | Tab::World => &[],
        }
    }

    pub(super) fn confirmation(&self) -> Option<(Target, &'static str)> {
        match self.tab {
            Tab::Quests if self.accept_all => Some((Target::AcceptAll, "alltask")),
            Tab::World if self.travel && self.destination.is_some() => {
                Some((Target::Travel, "trans"))
            }
            _ => None,
        }
    }

    /// Rebind the pinned destination to its row when the visible map changes.
    pub(super) fn refresh(
        &mut self,
        c: &Content,
        owner: PlayerId,
        stats: &Vitals,
    ) -> Option<usize> {
        let mut pinned = None;
        self.accept_all = false;
        match self.tab {
            Tab::Local => {}
            Tab::Quests => {
                let campaign = c.journey.campaign.read();
                for (index, q) in c.data.quests.iter().enumerate() {
                    if q.active(&campaign) {
                        self.rows.push(Row {
                            title: c.text(&q.name_key()).to_owned(),
                            icon: q.main.then_some(0),
                            done: q.done(&campaign),
                            body: Body::Quest(index),
                        });
                    } else if owner == PlayerId::HOST
                        && q.bulk_available(&c.room, &campaign, &c.data, &stats.progress)
                    {
                        self.accept_all = true;
                    }
                }
                self.rows.sort_by(|a, b| {
                    (a.done, a.icon.is_none(), &a.title).cmp(&(b.done, b.icon.is_none(), &b.title))
                });
            }
            Tab::World => {
                for (index, land) in c.data.destinations.iter().enumerate() {
                    let id = &land.id;
                    let here = c.journey.at_destination(id, &c.room.region);
                    let visited = {
                        let campaign = c.journey.campaign.read();
                        let visited = here || campaign.visited_land(id);
                        if !visited && !campaign.triggers.contains(&format!("openland_{id}")) {
                            continue;
                        }
                        visited
                    };
                    let Some(&area) = c.data.layout.get(&format!("map_{id}")) else {
                        continue;
                    };
                    if self.destination.as_ref() == Some(id) {
                        pinned = Some(self.rows.len());
                    }
                    self.rows.push(Row {
                        title: c.text(&format!("map/{id}")).into(),
                        icon: None,
                        done: false,
                        body: Body::Land {
                            index,
                            area,
                            travel: c.map_travel(id),
                            visited,
                        },
                    });
                }
            }
            Tab::Notes => {
                let mut others = Vec::new();
                for id in note_ids(c.story.initial_notes(), &c.journey.campaign.read().notes) {
                    let Some((title, icon)) = c.story.note_heading(id, &stats.name) else {
                        continue;
                    };
                    let row = Row {
                        title,
                        icon: Some(icon),
                        done: false,
                        body: Body::Note(id.clone()),
                    };
                    if icon == 3 {
                        self.rows.push(row);
                    } else {
                        others.push(row);
                    }
                }
                self.rows.extend(others.into_iter().rev());
            }
            Tab::Bestiary => {
                let entries = &c.data.bestiary;
                let campaign = c.journey.campaign.read();
                for (index, entry) in entries.iter().enumerate() {
                    if let Some(kills) = bestiary_count(entries, index, &campaign.defeats) {
                        self.rows.push(Row {
                            title: c.text(&format!("unit/{}", entry.id)).to_owned(),
                            icon: None,
                            done: false,
                            body: Body::Bestiary { index, kills },
                        });
                    }
                }
            }
        }
        pinned
    }
}
