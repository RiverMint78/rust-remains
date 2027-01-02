//! Procedural geography is rebuilt from the expedition seed. Persistent object
//! changes remain keyed to a specific room instance, not its shared artwork.
use super::{Effect, Kind, Object, Region, Room, RoomKey, population::Population};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

mod trials;
#[cfg(feature = "client")]
pub(crate) use trials::trial_gallery;
pub use trials::{Trial, TrialPlan, Wave, WaveClock, WaveMember};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Run {
    pub seed: u64,
    pub stage: u8,
    pub difficulty: f32,
    pub cleared: bool,
    pub entrance: Option<RoomKey>,
}

impl Run {
    /// Game.upLandLevel records the unlocked floor immediately, while the
    /// current floor and its checkpoint remain reachable until departure.
    pub fn unlocked_stage(&self) -> u8 {
        self.stage.saturating_add(u8::from(self.cleared))
    }

    pub(crate) fn room_difficulty(&self, room: &Room, at: RoomKey, per_row: f32) -> f32 {
        // Land.buildProb constructs a separate room at (0, 0), even
        // when its entry door is on a deeper row of the main map.
        if room.trial.is_some() {
            self.difficulty
        } else {
            self.difficulty + at[1] as f32 * per_row
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Layout {
    pub region: String,
    /// Another layout can use the same read-only room and art definitions.
    pub source: Option<String>,
    pub color: String,
    /// Shared templates can belong to more than one soundtrack.
    pub music: String,
    pub width: i32,
    pub height: i32,
    pub start_x: i32,
    pub start_y: i32,
    pub exit: Option<String>,
    pub alternate_exit_from: Option<u8>,
    pub difficulty: f32,
    pub conf: u8,
    pub biome: u8,
    pub horseshoe_xp: u32,
}

impl Layout {
    /// The two towers share a column of suspended passages. The floor
    /// is entered from below and its exits are on the roofs.
    fn bridge_column(&self) -> Option<i32> {
        (self.conf == 3).then_some(self.width / 2)
    }

    // Land.buildRandomLand uses level zero throughout the base, including
    // its repeat layout. The saved stage selects the entrance on this map.
    fn template_level(&self, stage: u8) -> u8 {
        match self.conf {
            4 => 0,
            7 => 1,
            10 => 10,
            _ => stage,
        }
    }

    fn home_interior(&self) -> bool {
        matches!(self.conf, 10 | 11)
    }

    // The two visits use the same templates but different fixed rooms.
    // Their back rooms inherit the same orientation and contain the triggers
    // that advance the story to the next visit or the surface.
    fn home_role(&self, at: RoomKey) -> Option<&'static str> {
        match (self.conf, at) {
            (10, [x, y, 0]) if (x, y) == (self.start_x, self.start_y) => Some("beg0"),
            (10, [1, 1, 0]) => Some("roof"),
            (11, [x, 0, 0]) if x == self.width - 1 => Some("pass"),
            _ => None,
        }
    }

    fn tower_role(&self, x: i32, y: i32) -> Option<&'static str> {
        match (x == self.bridge_column()?, y == 0) {
            (true, true) => Some("passroof"),
            (true, false) => Some("pass"),
            (false, true) => Some("roof"),
            (false, false) => None,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Template {
    pub name: String,
    pub random: bool,
    pub role: String,
    pub level: u8,
    pub stock: u8,
    pub back: String,
    pub sockets: [u8; 22],
    pub color: String,
    pub music: String,
    pub shaft: bool,
    pub sky: Option<super::SkyLayer>,
    pub right_wall: bool,
    pub room: Room,
    pub population: Population,
}

#[derive(Serialize, Deserialize)]
pub struct Library {
    pub layout: Layout,
    #[serde(serialize_with = "Vec::serialize", deserialize_with = "read_templates")]
    pub templates: Arc<Vec<Template>>,
    pub encounters: BTreeMap<String, Object>,
    pub on_take: BTreeMap<String, Vec<Effect>>,
}

fn read_templates<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Arc<Vec<Template>>, D::Error> {
    Vec::deserialize(input).map(Arc::new)
}

/// Resolve shared banks only after the full directory has been decoded.
/// Layout-specific schedules, seeds and room state remain independent.
pub fn link_templates(books: &mut BTreeMap<String, Library>) -> Result<(), String> {
    let mut links = Vec::new();
    for (id, book) in books.iter() {
        if let Some(source) = &book.layout.source {
            let original = books
                .get(source)
                .filter(|src| src.layout.source.is_none() && !src.templates.is_empty())
                .ok_or_else(|| format!("missing template source {source} for {id}"))?;
            if !book.templates.is_empty() && !Arc::ptr_eq(&book.templates, &original.templates) {
                return Err(format!("conflicting template definitions for {id}"));
            }
            links.push((id.clone(), Arc::clone(&original.templates)));
        }
    }
    for (id, templates) in links {
        books.get_mut(&id).unwrap().templates = templates;
    }
    Ok(())
}

type Roll = fastrand::Rng;
type Doors = BTreeMap<RoomKey, [u8; 22]>;

/// Six horizontal openings per side, five vertical shafts above and below.
fn reflected(mut sockets: [u8; 22]) -> [u8; 22] {
    for i in 0..6 {
        sockets.swap(i, 11 + i);
    }
    sockets[6..11].reverse();
    sockets[17..].reverse();
    sockets
}

impl Room {
    // Interact disables all base loot sources, including information
    // terminals. Security controllers for the friendly turrets are inert.
    // Leave noBase objects, scripted consoles and the attack layout intact.
    fn prepare_home(&mut self, peaceful: bool) {
        self.base = peaceful;
        for object in &mut self.objects {
            if peaceful && !object.no_base {
                object.surface_pickup = None;
                if object.kind == Kind::Container
                    || object.kind == Kind::Terminal
                        && (object.has_loot() || object.all_action == "hack_robot")
                {
                    object.kind = Kind::Fixture;
                    object.interactive = false;
                    object.contents.clear();
                    object.pool = None;
                    object.hp = 0.;
                    object.xp = 0;
                }
            }
            if let Some(actor) = &mut object.actor {
                if peaceful {
                    actor.player_guard = true;
                }
                if actor.mount.is_some() {
                    // UnitTurret.hack(2) starts reprogrammed, without a
                    // player takeover or a future XP reward.
                    actor.ai = "ally".into();
                    actor.player_guard = true;
                    object.xp = 0;
                }
            }
        }
    }

    /// Location.createClouds runs only in the main grid. Keep its random
    /// stream separate from the layout and the horseshoe rollout.
    fn scatter_clouds(&mut self, at: RoomKey, biome: u8, prototype: &Object, rng: &mut Roll) {
        let [x, row, z] = at;
        if z != 0 || (x == 0 && row == 0) || self.columns <= 4 || self.rows <= 4 {
            return;
        }
        let limit = match (biome, row) {
            (1, 0 | 1) => 5,
            (5, 0) => 2,
            (5, _) => 3,
            _ => return,
        };
        let checkpoint = self
            .objects
            .iter()
            .find(|o| o.kind == Kind::Checkpoint)
            .map(|o| [o.center[0], o.center[1] - o.size[1] * 0.5]);
        for i in 0..rng.i32(0..limit) {
            let cx = rng.i32(2..self.columns - 2) as f32 + 0.5;
            let mut y = rng.i32(2..self.rows - 2);
            if biome == 1 && row == 1 {
                y = y.min(15);
            } else if biome == 5 && row == 0 {
                y = rng.i32(9..24);
            }
            let feet = (self.rows - y - 1) as f32 + 1. / super::TILE;
            if checkpoint.is_some_and(|[a, b]| (a - cx).powi(2) + (b - feet).powi(2) < 4.) {
                continue;
            }
            let mut cloud = prototype.clone();
            cloud.center = [cx, feet + cloud.size[1] * 0.5];
            cloud.code = format!("atmosphere_{i}");
            self.objects.push(cloud);
        }
    }

    /// Location.createXpBonuses. Try each quadrant before the room at large.
    fn scatter_horseshoes(&mut self, prototype: &Object, xp: u32, rng: &mut Roll) {
        let mut quadrant = 0;
        let mut misses = 0;
        let mut placed = 0;
        let mut spots = [[0, 0]; 5];
        for _ in 0..100 {
            let range = |length: i32, side| match side {
                Some(0) => 2..length / 2,
                Some(_) => length / 2..length - 2,
                None => 2..length - 2,
            };
            let section = (quadrant < 4).then_some(quadrant);
            let col = range(self.columns, section.map(|q| q % 2));
            let row = range(self.rows, section.map(|q| q / 2));
            if col.is_empty() || row.is_empty() {
                quadrant += 1;
                continue;
            }
            let x = rng.i32(col);
            let y = self.rows - 1 - rng.i32(row);
            let clear = |x| {
                let t = self.tile(x, y);
                !t.solid && !t.shelf && t.slope == 0
            };
            if !clear(x) || !(clear(x - 1) || clear(x + 1)) || spots[..placed].contains(&[x, y]) {
                misses += 1;
                if misses == 5 {
                    misses = 0;
                    quadrant += 1;
                }
                continue;
            }
            let mut token = prototype.clone();
            token.code = format!("horseshoe_{placed}");
            token.center = [x as f32 + 0.5, y as f32 + 0.5];
            token.xp = xp;
            self.objects.push(token);
            spots[placed] = [x, y];
            placed += 1;
            if placed == spots.len() {
                return;
            }
            quadrant += 1;
        }
    }

    fn assign_captive_portraits(&mut self, rng: &mut Roll) {
        // UnitCaptive reserves portrait 12 for a scripted resident.
        for obj in &mut self.objects {
            if let Some(person) = obj.actor.as_mut().and_then(|a| a.captive.as_mut())
                && person.variant == 0
            {
                person.variant = rng.u8(1..=11);
            }
        }
    }

    fn reflect(&mut self) {
        self.mirrored = true;
        for row in self.tiles.chunks_exact_mut(self.columns as usize) {
            row.reverse();
            for tile in row {
                tile.slope = -tile.slope;
                tile.ladder = -tile.ladder;
            }
        }
        for object in &mut self.objects {
            object.center[0] = self.columns as f32 - object.center[0];
            if let Some(actor) = &mut object.actor {
                actor.facing = -actor.facing;
                if let Some(mount) = &mut actor.mount {
                    mount.sweep = mount.sweep.map(super::TurretSweep::reflected);
                }
            }
            if let Some(path) = &mut object.path {
                path.delta[0] = -path.delta[0];
            }
        }
    }

    fn carve(&mut self, x: i32, y: i32) {
        let index = (y * self.columns + x) as usize;
        let tile = &mut self.tiles[index];
        if tile.solid && tile.door.is_none() {
            tile.hp = 0.;
            tile.solid = false;
            tile.opacity = 0.;
            tile.cut = 0;
            self.apertures.push([x, y]);
        }
    }

    fn connect(&mut self, slot: usize, factor: u8) -> Option<[f32; 2]> {
        // Location.setDoor works in source coordinates, with a two-tile
        // deep opening. Platform and ladder overlays survive carving.
        let other = slot >= 11;
        let n = (slot % 11) as i32;
        if n < 6 {
            let x = if other { 0 } else { self.columns - 2 };
            let y = self.rows - (n + 1) * 4;
            for dy in 0..if factor > 2 { 3 } else { 2 } {
                self.carve(x, y + dy);
                self.carve(x + 1, y + dy);
            }
            // Location.setDoor also calls addEnSpawn for horizontal
            // passages only. The feet are one source pixel above the sill.
            Some([(x + 1) as f32, y as f32 + 1. / super::TILE])
        } else {
            let x = 4 + (n - 6) * 9;
            let y = if other { self.rows - 2 } else { 0 };
            for dx in if factor > 2 { 0..4 } else { 1..3 } {
                self.carve(x + dx, y);
                self.carve(x + dx, y + 1);
            }
            None
        }
    }

    fn place(
        &mut self,
        prototype: &Object,
        kind: Kind,
        rng: &mut Roll,
        start_stage: Option<u8>,
    ) -> Result<(), String> {
        let markers: Vec<_> = self
            .objects
            .iter()
            .filter(|o| o.kind == Kind::Spawn)
            .map(|o| o.center)
            .collect();
        if markers.is_empty() {
            return Err(format!("missing marker in {}", self.name));
        }
        let spot = markers[rng.usize(..markers.len())];
        let mut obj = prototype.clone();
        // A trial has one logical entrance. Preserve its saved identity
        // when its artwork changes between ordinary and combat doors.
        let key = if kind == Kind::Trial {
            "doorprob"
        } else {
            &obj.id
        };
        obj.code = format!("generated_{key}");
        obj.kind = kind;
        obj.uid.clear();
        obj.actions.clear();
        obj.center = [spot[0], spot[1] + obj.size[1] * 0.5];
        if kind == Kind::StageGate {
            obj.action_time = 20. / super::REFERENCE_HZ;
            obj.sign = true;
        } else if kind == Kind::Checkpoint {
            // Location.createCheck guarantees the first floor entrance.
            // Campaign difficulty can enable additional points later.
            obj.teleporter = start_stage == Some(0);
            if start_stage.is_some() {
                self.objects
                    .iter_mut()
                    .find(|o| o.kind == Kind::Spawn)
                    .unwrap()
                    .center = spot;
                obj.xp = 0;
            }
        }
        self.objects.push(obj);
        if kind == Kind::Checkpoint {
            self.install_checkpoint(self.objects.len() - 1);
        }
        Ok(())
    }
}

impl Library {
    pub fn start(&self, level: u32, stage: u8) -> Run {
        Run {
            seed: fastrand::u64(..),
            stage,
            difficulty: self
                .layout
                .difficulty
                .max(crate::progression::land_difficulty(level) as f32),
            cleared: false,
            entrance: None,
        }
    }

    pub fn build(&self, run: &Run) -> Result<Region, String> {
        // Build a reproducible baseline with only the priority trial.
        let mut plan = TrialPlan::new();
        if let Some(at) = self.priority_slot(run)
            && let Some(t) = self
                .templates
                .iter()
                .find(|t| t.role == "priority" && t.level <= run.stage)
        {
            plan.insert(at, t.name.clone());
        }
        self.build_with_trials(run, &plan)
    }

    fn floor_height(&self, run: &Run) -> i32 {
        if self.layout.conf == 0 && run.stage == 0 {
            self.layout.height.min(3)
        } else {
            self.layout.height
        }
    }

    pub fn build_with_trials(&self, run: &Run, plan: &TrialPlan) -> Result<Region, String> {
        let design = &self.layout;
        if !run.difficulty.is_finite()
            || run.difficulty < 0.
            || run.difficulty > u32::MAX as f32
            || design.width < 1
            || design.height < 1
        {
            return Err("invalid expedition parameters".into());
        }
        let height = self.floor_height(run);
        let trials = self.resolve_trials(run, plan)?;
        let start = [design.start_x, design.start_y, 0];
        let mut rng = Roll::with_seed(run.seed);
        // Replay the same RNG stream when a draw disconnects the graph.
        // Bound attempts so an invalid custom pack cannot hang the client.
        for _ in self.templates.iter().filter(|t| t.role != "trial") {
            if let Some(mut region) = self.generate(run, height, start, &mut rng, &trials)? {
                // Location.createXpBonuses skips both visits. The only
                // checkpoint is the entrance, which never rolls security.
                if design.home_interior() {
                    return Ok(region);
                }
                let token = self.encounters.get("xp").ok_or("missing horseshoe")?;
                let mut scatter = rng.fork();
                let mut air = rng.fork();
                let mut security = rng.fork();
                let cloud = match design.biome {
                    1 => Some("tcloud1"),
                    5 => Some("pcloud1"),
                    _ => None,
                }
                .map(|id| self.encounters.get(id).ok_or("missing atmospheric source"))
                .transpose()?;
                for (&at, room) in &mut region.rooms {
                    if let Some(source) = cloud {
                        room.scatter_clouds(at, design.biome, source, &mut air);
                    }
                    // Location.createCheck only secures non-entry points.
                    // Keep both the saved ID and the spawn draw independent
                    // of the profile, including when a trial door is added.
                    if at[2] == 0
                        && at != start
                        && let Some(point) =
                            room.objects.iter_mut().find(|o| o.kind == Kind::Checkpoint)
                        && security.bool()
                    {
                        let slot = security.u8(1..=5);
                        let profile = self
                            .encounters
                            .get(&format!("checkpoint{slot}"))
                            .ok_or("missing checkpoint security profile")?;
                        let difficulty = run.difficulty + at[1] as f32 * region.difficulty_per_row;
                        point.lock.clone_from(&profile.lock);
                        point.lock.difficulty = difficulty;
                        point.lock.boost = point.lock.base > 0.;
                        point.trap = profile.trap;
                        if let Some(trap) = &mut point.trap {
                            trap.difficulty = difficulty;
                        }
                    }
                    if at[2] == 0 && !(at == start && matches!(design.conf, 4 | 7)) {
                        room.scatter_horseshoes(token, design.horseshoe_xp, &mut scatter);
                    }
                }
                return Ok(region);
            }
        }
        Err(format!("no connected layout for {}", design.region))
    }

    fn generate(
        &self,
        run: &Run,
        height: i32,
        start: RoomKey,
        rng: &mut Roll,
        trials: &BTreeMap<RoomKey, usize>,
    ) -> Result<Option<Region>, String> {
        let design = &self.layout;
        let mut choices = BTreeMap::new();
        let mut doors = Doors::new();
        let mut stock: Vec<u8> = self.templates.iter().map(|t| t.stock).collect();
        let find = |name: &str| {
            self.templates
                .iter()
                .position(|t| t.name == name)
                .ok_or_else(|| format!("unknown interior {name}"))
        };
        // Land.buildRandomLand walks columns. Keep the established row order
        // and mirror rolls when restoring the older expedition layouts.
        let tower = design.bridge_column().is_some();
        let base = matches!(design.conf, 4 | 7);
        let mirror_first = tower || design.conf == 6 || design.home_interior();
        let column_order = mirror_first || base;
        let level = design.template_level(run.stage);
        let (outer, inner) = if column_order {
            (design.width, height)
        } else {
            (height, design.width)
        };
        for a in 0..outer {
            for b in 0..inner {
                let (x, y) = if column_order { (a, b) } else { (b, a) };
                let at = [x, y, 0];
                let end = base && x == design.width - 1 && y == height - 1;
                let intro = !mirror_first
                    && y == 0
                    && (run.stage == 0 || design.conf == 7)
                    && (x == 0 || design.conf == 0);
                let role = if base && (x == 0 && y > 0 || x == design.width - 1) {
                    Some("vert")
                } else if design.conf == 5 && y == 0 {
                    Some("surf")
                } else {
                    design.tower_role(x, y)
                };
                let mirrored = mirror_first && rng.bool();
                let home = design.home_role(at);
                let fixed = intro || end || home.is_some();
                let index = if fixed {
                    let tag = match (home, end, design.conf) {
                        (Some(role), _, _) => role.into(),
                        (_, true, 7) => "end1".into(),
                        (_, true, _) => "end".into(),
                        (_, false, 7) => "beg1".into(),
                        _ => format!("beg{x}"),
                    };
                    self.templates
                        .iter()
                        .position(|t| t.role == tag)
                        .ok_or_else(|| format!("missing {tag}"))?
                } else {
                    let mut candidates = Vec::new();
                    for (i, t) in self.templates.iter().enumerate() {
                        if base && at == start && t.room.spawn_point().is_none() {
                            continue;
                        }
                        if !role.map_or(t.random, |role| t.role == role) {
                            continue;
                        }
                        // The roof passage is chosen by type alone. All other
                        // rooms use squared stock and exclude both neighbours.
                        if role == Some("passroof") {
                            candidates.push(i);
                            continue;
                        }
                        if stock[i] == 0
                            || t.level > level
                            || [[x - 1, y, 0], [x, y - 1, 0]]
                                .iter()
                                .any(|cell| matches!(choices.get(cell),Some(&(id,_)) if id==i))
                        {
                            continue;
                        }
                        let mut weight = usize::from(stock[i]).pow(2);
                        if weight == 4 && t.level == 0 && level > 1 {
                            weight = 2;
                        }
                        candidates.extend(std::iter::repeat_n(i, weight));
                    }
                    if candidates.is_empty() && base {
                        return Ok(None);
                    }
                    if candidates.is_empty() {
                        // Land.newRandomLoc retries with the complete random pool.
                        // Early sewer floors have fewer stock slots than rooms.
                        candidates.extend(
                            self.templates
                                .iter()
                                .enumerate()
                                .filter_map(|(i, t)| t.random.then_some(i)),
                        );
                        if candidates.is_empty() {
                            return Err("no random templates".into());
                        }
                    }
                    candidates[rng.usize(..candidates.len())]
                };
                stock[index] = if design.conf == 4 {
                    0
                } else {
                    stock[index].saturating_sub(1)
                };
                let t = &self.templates[index];
                let mirror = !fixed && (mirrored || !mirror_first && rng.bool());
                choices.insert(at, (index, mirror));
                doors.insert(
                    at,
                    if mirror {
                        reflected(t.sockets)
                    } else {
                        t.sockets
                    },
                );
                if !t.back.is_empty() {
                    choices.insert([x, y, 1], (find(&t.back)?, mirror));
                }
            }
        }
        let links = connections(&doors, rng);
        if !connected(start, &doors, &links) {
            return Ok(None);
        }
        // Some expeditions end inside the grid. Only a separate exit room
        // supplies a next-floor gate. Attached rooms still use ordinary links.
        let exit = if let Some(name) = &design.exit {
            let alternate = design
                .alternate_exit_from
                .is_some_and(|level| run.stage >= level);
            let last = if alternate {
                find(&format!("{name}1"))?
            } else {
                find(name)?
            };
            let at = [0, 0, 2];
            choices.insert(at, (last, false));
            Some((at, &self.templates[last].room))
        } else {
            None
        };
        let special = |kind, key: &str| {
            if let Some((_, room)) = exit {
                room.objects.iter().find(|o| o.kind == kind)
            } else {
                self.encounters.get(key).filter(|obj| obj.kind == kind)
            }
            .ok_or_else(|| format!("missing {key} in {}", design.region))
        };
        let checkpoint = special(Kind::Checkpoint, "checkpoint")?;
        let marker = special(Kind::Spawn, "player")?;
        let gate = exit.map(|_| special(Kind::NextStage, "exit")).transpose()?;
        let mut region = Region {
            start,
            exit: exit.map(|(at, _)| at),
            run: Some(run.clone()),
            difficulty_per_row: match design.conf {
                0 => 0.5,
                1 => 1.,
                2 => 2.5,
                3..=7 | 10 | 11 => 0.,
                _ => return Err("unsupported procedural layout".into()),
            },
            encounters: self.encounters.clone(),
            on_take: self.on_take.clone(),
            ..Default::default()
        };
        for (&origin, &i) in trials {
            let interior = [origin[0], origin[1], 3];
            choices.insert(interior, (i, false));
            region.trial_origins.insert(interior, origin);
        }
        // Only the original priority route takes draws from the old stream.
        // Optional doors and residents must not reroll any existing rooms.
        let mut side_rng = rng.clone().fork();
        let mut door_rng = side_rng.fork();
        // The tower's priority room can disappear after completion. Its own
        // draws must neither consume nor depend on optional trial placements.
        let mut priority_rng = side_rng.clone().fork();
        let mut priority_door = priority_rng.fork();
        let mut back_rooms = BTreeMap::new();
        let mut phoenixes = 0;
        for (at, (i, mirror)) in choices {
            let t = &self.templates[i];
            let rng = match t.role.as_str() {
                "priority" if tower => &mut priority_rng,
                "trial" => &mut side_rng,
                _ => &mut *rng,
            };
            let mut room = t.room.clone();
            let [x, y, z] = at;
            let difficulty = run.room_difficulty(&room, at, region.difficulty_per_row);
            if design.conf == 5 && z == 0 && y == 0 && t.role == "surf" {
                room.sight.range = 2.;
            }
            if design.conf == 2 && z == 0 && y > 1 {
                room.pet_off = true;
            }
            let flood = match (design.conf, z, y) {
                (2, 0, 1) => Some(17),
                (2, 0, 2..) => Some(0),
                (5, 0, 2) => Some(21),
                _ => None,
            };
            if let Some(level) = flood {
                // Source rows count from the top. Flood before rolling aquatic
                // species so the room art, swimming and encounters agree.
                for (y, row) in room
                    .tiles
                    .chunks_exact_mut(room.columns as usize)
                    .enumerate()
                {
                    if room.rows - 1 - y as i32 >= level {
                        for cell in row {
                            cell.water = true;
                        }
                    }
                }
            }
            // Only connected sockets reserve clearance. Population points are
            // still in the template's unreflected source coordinates here.
            let mut openings = [0; 22];
            let mut passages = Vec::new();
            for &(a, b, slot, size) in &links {
                let local = if a == at {
                    slot
                } else if b == at {
                    slot + 11
                } else {
                    continue;
                };
                openings[local] = size;
                // Drawing the same passage twice increases its chance as
                // an arrival site, never the room's shared quota.
                passages.push((local, size));
            }
            if mirror {
                openings = reflected(openings);
            }
            // The attached interior has its own points but the same enemy
            // group as its main room. RoomKey orders the main room first.
            let habitat = if z == 1 {
                back_rooms.remove(&[x, y]).ok_or("missing main room")?
            } else {
                let position = if room.trial.is_some() { [0; 3] } else { at };
                let habitat =
                    t.population
                        .habitat(position, difficulty, design.biome, design.conf, rng);
                if !t.back.is_empty() {
                    back_rooms.insert([x, y], habitat);
                }
                habitat
            };
            t.population
                .apply(&mut room, &self.encounters, habitat, &openings, mirror, rng);
            if design.home_interior() {
                room.prepare_home(design.conf == 10);
            }
            let themed = design.home_interior() || t.color.is_empty();
            room.template = Some(if design.conf == 10 {
                format!("@{}/{}@home", design.color, room.name)
            } else if t.right_wall && z == 0 && design.bridge_column().is_some_and(|mid| x > mid) {
                format!("{}@right", room.name)
            } else if (design.source.is_some() || design.home_interior())
                && themed
                && !design.color.is_empty()
            {
                format!("@{}/{}", design.color, room.name)
            } else {
                room.name.clone()
            });
            room.region.clone_from(&design.region);
            room.name = format!("{}/{:016x}/{x}_{y}_{z}", design.region, run.seed);
            if design.biome == 0 {
                t.population
                    .place_phoenixes(&mut room, run.seed, &mut phoenixes);
            }
            if mirror {
                room.reflect();
            }
            room.scale_placements(difficulty, room.trial.is_none());
            room.roll_elites(difficulty);
            room.assign_captive_portraits(rng);
            // Keep the floor's geometry, residents and item rolls independent
            // of the number of alarm gates. Explicit XML markers share the rule.
            let reserve = room
                .objects
                .iter()
                .find_map(|o| o.reinforcement.as_deref())
                .cloned()
                .unwrap_or_else(|| habitat.gate(&mut rng.clone().fork()));
            if z == 0 {
                let check = design.checkpoint_at(x, y);
                let exit = match design.conf {
                    2 => x == design.width - 1,
                    3 => check && y == 0,
                    4 | 7 | 10 | 11 => false,
                    5 => x == design.width - 1 && y == 0,
                    6 => y == 0 && (x == 0 || x == design.width - 1),
                    _ => check && y == height - 1,
                };
                if exit {
                    room.place(gate.ok_or("floor has no exit")?, Kind::StageGate, rng, None)?;
                } else if check && room.spawn_point().is_some() {
                    room.place(
                        checkpoint,
                        Kind::Checkpoint,
                        rng,
                        // The base's stage selects a story entrance, not a floor.
                        (at == start).then_some(if design.conf == 4 { 0 } else { run.stage }),
                    )?;
                } else if let Some(&i) = trials.get(&at) {
                    let target = &self.templates[i];
                    let trial = target.room.trial.as_ref().ok_or("missing trial metadata")?;
                    let door = self
                        .encounters
                        .get(if trial.combat { "doorboss" } else { "doorprob" })
                        .ok_or("missing trial entrance")?;
                    let placement = match target.role.as_str() {
                        "priority" if tower => &mut priority_door,
                        "priority" => rng,
                        _ => &mut door_rng,
                    };
                    room.place(door, Kind::Trial, placement, None)?;
                    // The doorway names the trial. The goal UID belongs only
                    // to its target inside the trial, where scripts resolve it.
                    room.objects.last_mut().unwrap().label.clone_from(&trial.id);
                }
            }
            for (ordinal, (slot, size)) in passages.into_iter().enumerate() {
                if let Some(feet) = room.connect(slot, size)
                    && reserve.limit > 0
                    && design.conf != 10
                {
                    let mut gate = marker.clone();
                    gate.kind = Kind::EnemySpawn;
                    gate.id = "enspawn".into();
                    gate.code = format!("entrance_{ordinal}");
                    gate.center = feet;
                    gate.reinforcement = Some(Box::new(reserve.clone()));
                    room.objects.push(gate);
                }
            }
            // Geometry is a set. Keep the authored order of gates and spawn points.
            room.apertures.sort_unstable();
            let color = if themed { &design.color } else { &t.color };
            if !color.is_empty() {
                region.colors.insert(at, color.clone());
            }
            if t.shaft {
                region.shafts.insert(at);
            }
            if let Some(sky) = &t.sky {
                region.skies.insert(at, sky.clone());
            }
            let music = if design.music.is_empty() {
                &t.music
            } else {
                &design.music
            };
            if !music.is_empty() {
                region.music.insert(at, music.clone());
            }
            region.rooms.insert(at, room);
        }
        for room in region.rooms.values_mut() {
            for t in room.rim_walls() {
                t.hp = 0.;
                t.opacity = 1.;
                t.slope = 0;
                t.ladder = 0;
            }
        }
        Ok(Some(region))
    }
}

type Link = (RoomKey, RoomKey, usize, u8);
fn connections(doors: &Doors, rng: &mut Roll) -> Vec<Link> {
    let mut out = Vec::new();
    for (&a, left) in doors {
        let [x, y, _] = a;
        for (b, range, count) in [([x + 1, y, 0], 0..6, 3), ([x, y + 1, 0], 6..11, 1)] {
            let Some(right) = doors.get(&b) else {
                continue;
            };
            let shared: Vec<_> = range
                .filter_map(|slot| {
                    let size = left[slot].min(right[slot + 11]);
                    (size >= 2).then_some((a, b, slot, size))
                })
                .collect();
            if !shared.is_empty() {
                for _ in 0..count {
                    out.push(shared[rng.usize(..shared.len())]);
                }
            }
        }
    }
    out
}

fn connected(start: RoomKey, doors: &Doors, links: &[Link]) -> bool {
    let mut seen = BTreeSet::from([start]);
    let mut todo = vec![start];
    while let Some(room) = todo.pop() {
        for &(a, b, ..) in links {
            let target = if a == room {
                b
            } else if b == room {
                a
            } else {
                continue;
            };
            if seen.insert(target) {
                todo.push(target);
            }
        }
    }
    seen.len() == doors.len()
}

#[test]
#[ignore = "requires the compiled base templates"]
fn base_routes_preserve_approach_vertical_shafts_and_connected_finale() {
    let book = &crate::content::LIBRARIES["random_mbase"];
    for (stage, seed) in [(0, 0), (1, 17)] {
        let map = book
            .build(&Run {
                seed,
                ..book.start(22, stage)
            })
            .unwrap();
        assert!(map.exit.is_none());
        let start = &map.rooms[&map.start];
        assert!(start.spawn_point().is_some());
        assert!(
            start
                .objects
                .iter()
                .any(|o| o.kind == Kind::Checkpoint && o.teleporter)
        );
        assert_eq!(
            start.objects.iter().any(|o| o.script == "rangerStory1"),
            stage == 0
        );
        let room = &map.rooms[&[4, 2, 0]];
        assert!(
            room.objects
                .iter()
                .any(|o| o.id == "bossdron" && !o.script.is_empty())
        );
        assert!(map.rooms[&[4, 2, 1]].objects.iter().any(|o| {
            o.actor
                .as_ref()
                .is_some_and(|actor| actor.dialogue == "rangerStoryOk")
        }));
    }
}

#[test]
#[ignore = "requires the compiled home templates"]
fn home_and_attack_keep_separate_story_rooms() {
    let books = &crate::content::LIBRARIES;
    let home = &books["stable_pi"];
    let attack = &books["stable_pi_atk"];
    // Exercise every console, including templates absent from this seed.
    for template in home.templates.iter() {
        let mut room = template.room.clone();
        room.prepare_home(true);
        for o in &room.objects {
            match o.id.as_str() {
                "term1" | "term3" if !o.no_base => {
                    assert_eq!(o.kind, Kind::Fixture);
                    assert!(!o.interactive && !o.has_loot());
                }
                "term" | "term2" => assert!(o.interactive),
                _ => {}
            }
        }
    }
    for (book, trigger, script) in [
        (home, [1, 1, 1], "stablePi1"),
        (attack, [5, 0, 1], "stablePi4"),
    ] {
        let map = book
            .build(&Run {
                seed: 31,
                ..book.start(30, 0)
            })
            .unwrap();
        assert!(map.exit.is_none());
        let goal = &map.rooms[&trigger];
        assert!(!goal.mirrored && goal.objects.iter().any(|o| o.script == script));
        let peaceful = book.layout.conf == 10;
        for (at, room) in &map.rooms {
            assert_eq!(room.base, peaceful);
            let checkpoint = room.objects.iter().find(|o| o.kind == Kind::Checkpoint);
            assert_eq!(checkpoint.is_some(), *at == map.start);
            if let Some(point) = checkpoint {
                assert!(point.teleporter);
            }
            for o in &room.objects {
                assert!(!matches!(o.kind, Kind::StageGate | Kind::Trial));
                if o.is_turret() {
                    assert_eq!(o.actor.as_ref().unwrap().ai, "ally");
                }
                if peaceful && o.kind == Kind::Container {
                    assert!(o.no_base);
                }
            }
        }
    }
}

#[test]
#[ignore = "requires the compiled expedition libraries"]
fn bunker_keeps_its_own_route_and_lighting() {
    let books = &crate::content::LIBRARIES;
    let book = &books["bunker"];
    let map = book
        .build(&Run {
            seed: 0,
            ..book.start(24, 0)
        })
        .unwrap();
    assert!(map.exit.is_none());
    let first = &map.rooms[&map.start];
    assert!(first.spawn_point().is_some());
    assert!(
        map.rooms[&[5, 2, 0]]
            .objects
            .iter()
            .any(|o| o.id == "sentinel")
    );
    for (at, room) in &map.rooms {
        assert_eq!(map.colors[at], "green");
        assert!(room.artwork().starts_with("@green/random_mbase/"));
        // Land adds a checkpoint only at the entrance. The final room
        // already contains its own teleporter in the source template.
        let checkpoint = room.objects.iter().find(|o| o.kind == Kind::Checkpoint);
        assert_eq!(checkpoint.is_some(), at == &map.start || at == &[5, 2, 0]);
        if at == &[5, 2, 0] {
            assert!(checkpoint.unwrap().teleporter);
        }
    }
}

#[test]
#[ignore = "requires the compiled expedition libraries"]
fn expedition_routes_and_flood_levels() {
    for (id, stage, exit) in [
        ("random_plant", 0, "exit_plant"),
        ("random_stable", 0, "exit_stable"),
        ("random_stable", 1, "exit_stable1"),
        ("random_sewer", 0, "exit_sewer"),
        ("random_mane", 0, "exit_mane"),
        ("random_mane", 1, "exit_mane1"),
        ("random_canter", 0, "exit_canter"),
        ("random_canter", 1, "exit_canter1"),
        ("random_encl", 0, "exit_encl"),
        ("random_encl", 1, "exit_encl1"),
    ] {
        let book = &crate::content::LIBRARIES[id];
        assert_eq!(
            book.start(30, stage).difficulty,
            book.start(100, stage).difficulty
        );
        let map = book
            .build(&Run {
                seed: 17,
                ..book.start(1, stage)
            })
            .unwrap();
        let mut phoenixes = 0;
        for (at, room) in &map.rooms {
            let birds = room.objects.iter().filter(|obj| obj.phoenix).count();
            assert!(birds <= 1, "{id} {at:?}");
            phoenixes += birds;
            let mut cells = BTreeSet::new();
            for o in room.objects.iter().filter(|o| o.kind == Kind::Bonus) {
                let [x, y] = o.center.map(|value| value.floor() as i32);
                assert!(cells.insert([x, y]) && !room.tile(x, y).solid);
            }
            if at[2] == 0 {
                assert_eq!(cells.len(), 5, "{id} {at:?}");
            }
        }
        if id == "random_plant" {
            assert!((1..=3).contains(&phoenixes));
        }
        let has = |at, kind| map.rooms[&at].objects.iter().any(|o| o.kind == kind);
        assert!(
            map.rooms
                .values()
                .any(|room| room.objects.iter().any(|o| o.kind == Kind::Checkpoint))
        );
        let last = &map.rooms[&map.exit.unwrap()];
        assert!(last.artwork().ends_with(exit));
        if id == "random_canter" {
            assert!(has([7, 0, 0], Kind::StageGate));
            for (at, r) in &map.rooms {
                if at[1] == 2 && at[2] == 0 {
                    assert!(r.tiles.iter().any(|tile| tile.water));
                    assert_eq!(r.radiation.contact, Some((19, 10.)));
                    assert_eq!(r.radiation.water, 0.);
                }
            }
        }
        if id == "random_mane" {
            assert_eq!(map.start, [0, 4, 0]);
            assert!(
                map.rooms[&map.start]
                    .objects
                    .iter()
                    .any(|o| o.kind == Kind::Checkpoint && o.teleporter == (stage == 0))
            );
            if stage == 0 {
                assert!(last.objects.iter().any(|o| o.script == "maneStory0"));
            } else {
                assert!(
                    last.objects
                        .iter()
                        .flat_map(|o| &o.actions)
                        .any(|event| matches!(event, Effect::GoToLand(id, None) if id == "mtn"))
                );
            }
        }
        if id == "random_sewer" {
            for (row, level) in [(1, 17), (2, 0)] {
                let room = &map.rooms[&[0, row, 0]];
                let flooded = (room.rows - level) * room.columns;
                assert!(room.tiles[..flooded as usize].iter().all(|tile| tile.water));
            }
            assert!(last.objects.iter().flat_map(|o| &o.actions).any(|e| {
                matches!(e, Effect::GoToLand(id, Some([2, 2, 0])) if id == "raiders")
            }));
        }
    }
}
