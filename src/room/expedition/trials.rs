//! Trial interiors share a land's difficulty, not its door graph. Freeze the
//! draw at floor creation so a completed goal never reshuffles an active floor.
use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Trial {
    pub id: String,
    /// Land.newRandomProb uses the combat entrance for type 2 trials.
    pub combat: bool,
    /// Close the entrance on entry, without waiting for a switch.
    pub sealed: bool,
    /// Local to this instance. A second door can reuse the same trial rules.
    #[serde(skip)]
    pub closed: bool,
    /// Resolved once during compilation, before population appends residents.
    pub goals: Vec<usize>,
    /// (area index, tile damage) executed for every room signal.
    pub alarm: Vec<(usize, f32)>,
    /// Group commands resolved to their local doors and switches.
    pub close_on_exit: Vec<usize>,
    pub completion_script: Option<String>,
    pub prize_active: bool,
    pub waves: Vec<Wave>,
    /// Wave summons and their timer belong to a single attempt.
    #[serde(skip)]
    pub wave_clock: Option<WaveClock>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Wave {
    /// Time before another wave may arrive with survivors still in the room.
    pub seconds: Option<u16>,
    pub members: Vec<WaveMember>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WaveMember {
    pub id: String,
    pub hero: u8,
}

impl WaveMember {
    fn variants(&self, difficulty: f32) -> Option<i16> {
        use crate::room::population::{raider_max, scorp_max};
        match self.id.as_str() {
            "raider" => Some(raider_max(difficulty)),
            "scorp" => Some(scorp_max(difficulty)),
            _ => None,
        }
    }

    /// Reject a missing prototype at build time. Silently skipping one
    /// arrival would change the victory condition of the whole room.
    pub fn validate(&self, prototypes: &BTreeMap<String, Object>) -> bool {
        let present = |id: &str| {
            prototypes.get(id).is_some_and(|o| {
                (o.kind == Kind::Creature || o.is_turret()) && o.actor.is_some() && o.hp > 0.
            })
        };
        match self.variants(f32::INFINITY) {
            Some(max) => (1..=max).all(|i| present(&format!("{}{i}", self.id))),
            None => present(&self.id),
        }
    }

    #[cfg(feature = "physics")]
    pub(crate) fn roll(
        &self,
        difficulty: f32,
        rng: &mut fastrand::Rng,
    ) -> std::borrow::Cow<'_, str> {
        match self.variants(difficulty) {
            Some(max) => format!("{}{}", self.id, rng.i16(1..=max)).into(),
            None => self.id.as_str().into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WaveClock {
    pub next: usize,
    pub remaining: f32,
}

pub type TrialPlan = BTreeMap<[i32; 2], String>;

impl Layout {
    /// Land.buildRandomLand gives exits precedence over checkpoint slots.
    /// Enclave checkpoints advance one column per floor row on the ascent.
    pub(super) fn checkpoint_at(&self, x: i32, y: i32) -> bool {
        let start = (x, y) == (self.start_x, self.start_y);
        let even = (x + y) % 2 == 0;
        match self.conf {
            2 => even && y < 2,
            3 => even && Some(x) != self.bridge_column(),
            4 => start || x == 3,
            5 => even && (x == 0 || y > 0),
            6 => y > 0 && (start || x == (self.height - 1 - y) % self.width),
            7 | 10 | 11 => start,
            _ => even,
        }
    }
}

impl Library {
    pub(super) fn priority_slot(&self, run: &Run) -> Option<[i32; 2]> {
        match self.layout.conf {
            2 => Some([3, 0]),
            3 if run.stage >= 1 => {
                Some([self.layout.bridge_column()? - 1, self.floor_height(run) - 1])
            }
            _ => None,
        }
    }

    fn allows_trial(&self, [x, y]: [i32; 2], run: &Run) -> bool {
        if self.layout.home_interior() {
            return false;
        }
        let width = self.layout.width - i32::from(matches!(self.layout.conf, 2 | 5));
        let height = self.floor_height(run);
        if !(0..width).contains(&x) || !(0..height).contains(&y) {
            return false;
        }
        if self.layout.conf == 6 {
            // The two ends of the top row lead to the next floor. Below
            // them every cell without a checkpoint can host a trial door.
            return if y == 0 {
                x == width / 2
            } else {
                !self.layout.checkpoint_at(x, y)
            };
        }
        (x + y) % 2 == 1
            && (self.layout.conf != 5 || y > 1)
            && self.layout.bridge_column().is_none_or(|mid| {
                x != mid && (y != height - 1 || Some([x, y]) == self.priority_slot(run))
            })
    }

    pub fn draw_trials(&self, run: &Run, triggers: &BTreeSet<String>) -> TrialPlan {
        let mut available: Vec<_> = self
            .templates
            .iter()
            .filter(|t| {
                t.room.trial.is_some()
                    && t.level <= run.stage
                    && !triggers.contains(&format!("prob_{}", t.name))
            })
            .collect();
        let mut rng = Roll::with_seed(run.seed).fork();
        let height = self.floor_height(run);
        let exit_row = if matches!(self.layout.conf, 3 | 6) {
            0
        } else {
            height - 1
        };
        let chance = if matches!(self.layout.conf, 2 | 3 | 6) {
            0.25
        } else {
            0.30
        };
        let mut plan = TrialPlan::new();
        // Land.newRandomProb tries the area's priority route first. The
        // remaining cells are visited bottom-up, left-to-right without repeats.
        let priority = self.priority_slot(run);
        let grid = (0..height)
            .rev()
            .flat_map(|y| (0..self.layout.width).map(move |x| [x, y]));
        for at in priority.into_iter().chain(grid) {
            if available.is_empty() {
                break;
            }
            if plan.contains_key(&at) || !self.allows_trial(at, run) {
                continue;
            }
            let guaranteed = Some(at) == priority || at[1] == exit_row;
            if !guaranteed && rng.f32() >= chance {
                continue;
            }
            let index = available
                .iter()
                .rposition(|t| guaranteed && t.role == "priority")
                .unwrap_or_else(|| {
                    if available.len() == 1 {
                        0
                    } else {
                        rng.usize(..available.len())
                    }
                });
            plan.insert(at, available.remove(index).name.clone());
        }
        plan
    }

    pub(super) fn resolve_trials(
        &self,
        run: &Run,
        plan: &TrialPlan,
    ) -> Result<BTreeMap<RoomKey, usize>, String> {
        let mut used = BTreeSet::new();
        let priority = self.priority_slot(run);
        plan.iter()
            .map(|(&at, id)| {
                let i = self
                    .templates
                    .iter()
                    .position(|t| t.name == *id && t.room.trial.is_some() && t.level <= run.stage)
                    .ok_or_else(|| format!("unknown trial {id}"))?;
                if !used.insert(i)
                    || !self.allows_trial(at, run)
                    || self.templates[i].role == "priority" && Some(at) != priority
                {
                    return Err(format!("invalid trial placement {id}"));
                }
                Ok(([at[0], at[1], 0], i))
            })
            .collect()
    }
}

#[test]
#[ignore = "requires compiled expedition libraries"]
fn trial_draws_exhaust_each_pool_without_moving_the_base_rooms() {
    for (id, totals) in [
        ("random_plant", &[3, 7, 14][..]),
        ("random_stable", &[5, 10, 14]),
        ("random_sewer", &[5, 6]),
        ("random_encl", &[2, 6]),
        ("random_mane", &[4, 7, 10]),
    ] {
        let book = &crate::content::LIBRARIES[id];
        for (stage, &expected) in totals.iter().enumerate() {
            let run = Run {
                seed: 17,
                ..book.start(12, stage as _)
            };
            // A floor need not have enough entrances for the entire trial pool.
            // Finish its draw, then check that only unseen trials remain.
            let mut completed = BTreeSet::new();
            let plan = book.draw_trials(&run, &completed);
            if id == "random_mane" {
                assert!(plan.keys().all(|[x, y]| *x != 2 && (*y != 4 || *x == 1)));
                assert_eq!(
                    plan.get(&[1, 4]).map(String::as_str),
                    (stage >= 1).then_some("griff")
                );
            }
            let mut draw = plan.clone();
            while !draw.is_empty() {
                for name in draw.values() {
                    assert!(completed.insert(format!("prob_{name}")));
                }
                draw = book.draw_trials(&run, &completed);
            }
            assert_eq!(completed.len(), expected, "{id} stage {stage}");
            // A single populated floor exercises the shared insertion path.
            if id == "random_encl" && stage == 1 {
                let original = book.build(&run).unwrap();
                let with = book.build_with_trials(&run, &plan).unwrap();
                for (at, room) in original.rooms {
                    let added = &with.rooms[&at];
                    assert_eq!(room.template, added.template, "room {at:?}");
                    assert!(
                        room.objects.iter().map(|o| &o.code).eq(added
                            .objects
                            .iter()
                            .filter(|o| o.kind != Kind::Trial)
                            .map(|o| &o.code)),
                        "resident or object changed in {at:?}"
                    );
                    assert_eq!(
                        added
                            .objects
                            .iter()
                            .find(|o| o.kind == Kind::Trial)
                            .map(|o| &o.label),
                        plan.get(&[at[0], at[1]])
                    );
                }
            }
        }
    }
}

/// Build only on console travel. Reuse the camp's three connected decks
/// without inheriting its NPCs, mission doors, or training reset rules.
#[cfg(feature = "client")]
pub(crate) fn trial_gallery(
    id: &str,
    mut home: Region,
    books: &BTreeMap<String, Library>,
) -> Result<Region, String> {
    let mut hall = home.rooms.remove(&home.start).ok_or("missing lobby")?;
    hall.template = Some(hall.artwork().to_owned());
    hall.name = id.into();
    hall.source_region = Some(std::mem::replace(&mut hall.region, id.into()));
    hall.base = false;
    hall.power_sources.clear();
    // Door cells belong to the discarded camp objects. Trial entrances
    // do not occupy terrain, even when they reuse the same object index.
    for tile in &mut hall.tiles {
        if tile.door.is_some() {
            *tile = Default::default();
        }
    }
    hall.objects.retain(|o| o.kind == Kind::Spawn);
    let spawn = hall.objects.first_mut().ok_or("missing lobby spawn")?;
    spawn.center = [24., 1.];
    let mut region = Region {
        encounters: home.encounters,
        ..Default::default()
    };
    let mut rooms = BTreeMap::new();
    for book in books.values().filter(|b| b.layout.source.is_none()) {
        for (key, prototype) in &book.encounters {
            region
                .encounters
                .entry(key.clone())
                .or_insert_with(|| prototype.clone());
        }
        for t in book.templates.iter().filter(|t| t.room.trial.is_some()) {
            let mut r = t.room.clone();
            let key = r.trial.as_ref().unwrap().id.clone();
            let mut rng = Roll::with_seed(rooms.len() as u64);
            let difficulty = book.layout.difficulty;
            let habitat = t.population.habitat(
                [0; 3],
                difficulty,
                book.layout.biome,
                book.layout.conf,
                &mut rng,
            );
            t.population
                .apply(&mut r, &book.encounters, habitat, &[0; 22], false, &mut rng);
            r.scale_placements(difficulty, false);
            r.assign_captive_portraits(&mut rng);
            rooms.insert(key, (r, t.sky.clone(), t.music.clone()));
        }
    }
    for (at, r) in home.rooms {
        if let Some(t) = &r.trial {
            rooms.entry(t.id.clone()).or_insert((
                r,
                home.skies.remove(&at),
                home.music.remove(&at).unwrap_or_default(),
            ));
        }
    }
    let mut slots = [1, 9, 17, 5, 13, 21]
        .into_iter()
        .flat_map(|y| (2..hall.columns - 1).step_by(2).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            (x - 1..=x).all(|col| {
                let floor = hall.tile(col, y - 1);
                (floor.solid || floor.shelf) && (y..y + 3).all(|cy| !hall.tile(col, cy).solid)
            })
        })
        .collect::<Vec<_>>()
        .into_iter();
    for (index, (key, (mut room, sky, music))) in rooms.into_iter().enumerate() {
        let (x, y) = slots.next().ok_or("not enough trial door positions")?;
        let at = [0, 0, index as i32 + 3];
        let model = if room.trial.as_ref().unwrap().combat {
            "doorboss"
        } else {
            "doorprob"
        };
        let mut door = region
            .encounters
            .get(model)
            .ok_or("missing challenge door")?
            .clone();
        door.code = format!("trial_{key}");
        door.label = key.clone();
        door.kind = Kind::Trial;
        door.uid.clear();
        door.actions.clear();
        door.center = [x as f32, y as f32 + door.size[1] * 0.5];
        hall.objects.push(door);
        room.template = Some(room.artwork().to_owned());
        room.name = format!("{id}/{key}");
        room.source_region = Some(std::mem::replace(&mut room.region, id.into()));
        region.rooms.insert(at, room);
        region.trial_origins.insert(at, region.start);
        if let Some(sky) = sky {
            region.skies.insert(at, sky);
        }
        if !music.is_empty() {
            region.music.insert(at, music);
        }
    }
    region.rooms.insert(region.start, hall);
    Ok(region)
}
