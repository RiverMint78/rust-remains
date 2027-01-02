//! Assemble authored regions and procedural room libraries from verified tables.
use super::{PickupSizes, Result, Writer, read};
use rust_remains::{catalog::Kind as GoodKind, pip_data::PipTable, room::*};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

#[path = "waves.rs"]
mod waves;

use crate::scene::{Prop, Scene, Shelf};

#[derive(Deserialize)]
struct Size {
    id: String,
    width: f32,
    height: f32,
    shadow_offset: f32,
    #[serde(skip)]
    overhang: Option<Box<Overhang>>,
}

/// export_room positions the closed art around the box center, including
/// transparent padding below it. Preserve that registration when turning
/// a backrest or a pair of bed posts into contacts above the original box.
fn overhang(pixels: &image::RgbaImage, size: &Size) -> Option<Box<Overhang>> {
    use avian2d::parry::transformation::convex_hull;
    use bevy::prelude::vec2;

    const ZOOM: f32 = 2.; // export_room.ZOOM
    if pixels.height() as f32 <= (size.height + 2.) * ZOOM {
        return None;
    }
    let center = vec2(pixels.width() as f32, pixels.height() as f32) * 0.5;
    let base = size.height * 0.5;
    let rows = (center.y - (base + 1.) * ZOOM).ceil() as u32;
    let mut parts = Vec::new();
    let mut area = 0.;
    let mut points = Vec::new();
    // Only the upper silhouette matters. Ignore the antialias fringe and
    // details under one native pixel. Split at gaps so the seat stays open.
    for x in 0..=pixels.width() {
        if x < pixels.width()
            && let Some(y) = (0..rows).find(|&y| pixels.get_pixel(x, y)[3] >= 128)
        {
            let left = (x as f32 - center.x) / ZOOM;
            let top = (center.y - y as f32) / ZOOM;
            points.extend([vec2(left, top), vec2(left + 1. / ZOOM, top)]);
            continue;
        }
        if points.len() >= 4 {
            let left = points[0].x;
            let right = points.last().unwrap().x;
            points.extend([vec2(left, base), vec2(right, base)]);
            let hull = convex_hull(&points);
            area += hull
                .iter()
                .zip(hull.iter().cycle().skip(1))
                .map(|(a, b)| a.perp_dot(*b))
                .sum::<f32>()
                * 0.5;
            parts.push(hull.into_iter().map(|p| (p / TILE).to_array()).collect());
        }
        points.clear();
    }
    (!parts.is_empty()).then(|| {
        Box::new(Overhang {
            parts,
            area: area / (TILE * TILE),
        })
    })
}

fn silhouette(pixels: &image::RgbaImage) -> picking::Mask {
    let alpha = pixels.pixels().map(|p| p[3]).collect::<Vec<_>>();
    picking::Mask::from_alpha(pixels.dimensions().into(), &alpha)
}

#[test]
#[ignore = "requires staged room art"]
fn furniture_picking_follows_the_visible_backrest_gaps_and_open_lid() {
    use bevy::prelude::vec2;
    let room = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.build/reference/art/room");
    let mask = |file| silhouette(&image::open(room.join(file)).unwrap().into_rgba8());
    let couch = mask("couch-closed.png");
    assert!(couch.contains(vec2(0., 24.) / TILE));
    assert!(!couch.contains(vec2(0., -8.) / TILE));
    assert!(!couch.contains(vec2(37., 21.) / TILE));
    let closed = mask("ammobox-closed.png");
    let open = mask("ammobox-open.png");
    assert!((-40..40).any(|x| (14..40).any(|y| {
        let p = vec2(x as f32, y as f32) / TILE;
        open.contains(p) && !closed.contains(p)
    })));
}

#[derive(Deserialize)]
struct Loot {
    code: String,
    kind: GoodKind,
    id: String,
    variant: u8,
    count: u32,
    sound: String,
    important: u8,
}

#[derive(Deserialize)]
struct Script {
    owner: String,
    event: String,
    action: String,
    target: String,
    value: String,
    down: u8,
    entry_x: Option<i32>,
    entry_y: Option<i32>,
    number: String,
}

impl Script {
    fn effect(self) -> Result<Effect> {
        let target = if self.target == "this" {
            self.owner
        } else {
            self.target
        };
        Ok(match self.action.as_str() {
            "on" | "off" => Effect::Enable(target, self.action == "on"),
            "mess" => Effect::Message {
                id: self.value,
                down: self.down != 0,
            },
            "dialog" => Effect::Dialog(self.value),
            "quest" => Effect::Quest(self.value),
            "stage" => Effect::Stage(
                self.value,
                if self.number.is_empty() {
                    0
                } else {
                    self.number.parse()?
                },
            ),
            "onoff" => Effect::ToggleArea(target),
            "shoot" if !target.is_empty() => Effect::Shoot(target),
            "actprob" => Effect::ActivateTrial,
            "robots" => Effect::ActivateCells,
            "gotoland" => Effect::GoToLand(
                self.value,
                match (self.entry_x, self.entry_y) {
                    (None, None) => None,
                    (Some(x), Some(y)) => Some([x, y, 0]),
                    _ => return Err("incomplete destination coordinate".into()),
                },
            ),
            "passed" => Effect::Passed,
            "sign" => Effect::Sign(target, self.value == "1"),
            "weapch" => Effect::Equip(self.value),
            "unlock" => Effect::Unlock(target),
            "open" if !target.is_empty() => Effect::Open(target),
            "check" if !target.is_empty() => Effect::Check(target),
            "hack" if !target.is_empty() => Effect::DisableTurret(target),
            "fraction" if !target.is_empty() => Effect::Fraction(target, self.value.parse()?),
            "die" if !target.is_empty() => Effect::Break(target),
            "allact" if self.value == "move2" && !self.number.is_empty() => {
                Effect::ReturnGroup(self.number)
            }
            "pop" => Effect::Platform(target, Motion::Toggle),
            "move" => Effect::Platform(target, Motion::Start),
            "stop" => Effect::Platform(target, Motion::Stop),
            "move2" => Effect::Platform(target, Motion::Return),
            "dam" => Effect::Damage(
                target,
                if self.value.is_empty() {
                    0.
                } else {
                    self.value.parse()?
                },
            ),
            "alarm" => Effect::Alarm,
            "wave" => Effect::BeginWave,
            "up" if !target.is_empty() => Effect::Raise(target),
            "script" if !self.value.is_empty() => Effect::Script(self.value),
            other => return Err(format!("unknown script command {other}").into()),
        })
    }
}

fn compile_objects(
    specs: Vec<Prop>,
    rows: i32,
    sizes: &HashMap<String, Size>,
    pickups: &PickupSizes,
    pip: &PipTable,
) -> Result<Vec<Object>> {
    let mut objects = Vec::with_capacity(specs.len());
    for p in specs {
        if !p.difficulty.is_finite() || p.difficulty < 0. || p.hero > 4 {
            return Err(format!("invalid placement difficulty or hero on {}", p.code).into());
        }
        if p.kind == Kind::Captive && (p.captive_variant > 12 || p.cage > 2) {
            return Err(format!("invalid captive appearance on {}", p.code).into());
        }
        if !(0.0..=1.0).contains(&p.opacity) {
            return Err(format!("invalid opacity for {}", p.id).into());
        }
        if p.box_layer > 3 || p.box_priority > 3 {
            return Err(format!("invalid box order for {}", p.id).into());
        }
        let (size, shadow_offset) = match p.kind {
            Kind::Spawn | Kind::EnemySpawn => ([0., 0.], 0.),
            Kind::Bonus => ([1., 1.], 0.),
            Kind::Area => ([p.span, p.height], 0.),
            Kind::Fixture if p.width_px > 0. => ([p.width_px / TILE, p.height_px / TILE], 0.),
            // Register the physical casing at the authored foot cell. The
            // 30×20 interaction box includes empty space above the cap.
            Kind::Mine => (mine::shell(&p.id).size.to_array(), 0.),
            Kind::Spikes
            | Kind::Snare
            | Kind::Creature
            | Kind::Npc
            | Kind::Captive
            | Kind::Training => ([p.width_px / TILE, p.height_px / TILE], 0.),
            _ => sizes
                .get(if p.kind == Kind::Checkpoint {
                    "checkpoint"
                } else {
                    &p.id
                })
                .map(|s| ([s.width / TILE, s.height / TILE], s.shadow_offset))
                .ok_or_else(|| format!("no movieclip measurement for {}", p.id))?,
        };
        let mass = p
            .mass
            .map(|m| m / 50.)
            .unwrap_or(size[0] * size[1].powi(2) * TILE.powi(3) / 250_000.);
        let foot = rows as f32 - p.y - 1.0;
        let clearance = if matches!(p.kind, Kind::Bonus | Kind::Area) {
            0.
        } else {
            1. / TILE
        };
        let center = [p.x + p.span / 2., foot + size[1] / 2. + clearance];
        let on_die = if p.kind == Kind::Creature && !p.quest_id.is_empty() {
            vec![Effect::Count(p.quest_id.clone())]
        } else {
            Vec::new()
        };
        let turret = p.kind == Kind::Fixture && p.id.starts_with("turret");
        if p.command_slot.is_some_and(|slot| !(1..=3).contains(&slot)) {
            return Err(format!("invalid commander slot on {}", p.code).into());
        }
        if p.turret_variant
            .is_some_and(|v| !TURRET_PROFILES.contains(&v))
            || p.concealment > 2
            || p.turret_sweep.is_some() && !matches!(p.id.as_str(), "turret2" | "turret5")
        {
            return Err(format!("invalid turret placement {}", p.code).into());
        }
        let actor = (matches!(
            p.kind,
            Kind::Creature | Kind::Npc | Kind::Training | Kind::Captive | Kind::Mine | Kind::Snare
        ) || !p.variants.is_empty()
            || p.device
                .as_ref()
                .is_some_and(|d| d.kind == DeviceKind::Pulse)
            || turret)
            .then(|| ActorSpec {
                generation: 0,
                brood: Default::default(),
                deployments: p.deployments,
                deployed_by: None,
                area_group: p.area_group,
                guide: pip.bestiary.iter().position(|e| {
                    e.id == p.species && e.kind == rust_remains::pip_data::BestiaryKind::Species
                }),
                mount: turret.then_some(TurretMount {
                    variant: p.turret_variant,
                    concealment: p.concealment,
                    sweep: p.turret_sweep,
                    ..Default::default()
                }),
                facing: p.facing,
                flying: p.flying,
                always_visible: p.always_visible,
                no_agro: p.no_agro,
                start_dead: p.start_dead,
                command_slot: p.command_slot.map(|slot| slot - 1),
                hero: p.hero,
                elite_names: p.elite_names,
                wave: None,
                campaign: 0,
                base_hp: None,
                no_drop: p.no_drop,
                unres: p.unres,
                difficulty: p.difficulty,
                captive: (p.kind == Kind::Captive).then_some(Captive {
                    variant: p.captive_variant,
                    cage: p.cage,
                    quest_id: p.quest_id,
                }),
                spawn_hp: None,
                observ: p.observ,
                // Source placements may override the species allegiance.
                // Reuse turret control state so terminals respect prior control.
                player_guard: !turret && p.faction == 100,
                ai: if turret && p.faction == 100 {
                    "ally".into()
                } else {
                    p.ai
                },
                alarm: p.alarm,
                dialogue: p.dialogue,
                exclude_trigger: p.exclude_trigger,
                gear: Vec::new(),
                variants: p.variants,
                equipped: None,
            });
        let path = (p.travel > 0.).then_some(PathMotion {
            delta: [p.dx, -p.dy],
            travel: p.travel / 30.,
            wait: p.wait / 30.,
            shuttle: p.shuttle,
        });
        let area = if p.kind == Kind::Area {
            // Area.teleport uses the right edge and one pixel above the
            // bottom of the destination tile, in Flash's top-down space.
            let portal = p.portal.map(|[x, y]| {
                [
                    f32::from(x) + 1.,
                    rows as f32 - f32::from(y) - 1. + 1. / TILE,
                ]
            });
            Some(Box::new(AreaSpec {
                unit_group: p.area_group,
                gravity: p.gravity,
                portal,
                no_rad: p.no_rad,
                visual: p.area_visual,
                emitter: p.area_emitter,
                density: p.area_density,
                on_exit: Vec::new(),
            }))
        } else {
            None
        };
        if p.kind.resident()
            && (p.body
                || p.device.is_some()
                || path.is_some()
                || actor.as_ref().is_some_and(|a| a.mount.is_some()))
        {
            return Err(format!(
                "resident {} cannot have a physics body, track, device or mount",
                p.id
            )
            .into());
        }
        objects.push(Object {
            actor,
            path,
            code: p.code,
            impact: match p.impact_type {
                None => None,
                Some(_) if p.kind != Kind::Button => {
                    return Err(format!("unsupported impact action on {}", p.id).into());
                }
                Some(value) => Some(ImpactSwitch {
                    damage_type: (value >= 0).then(|| u8::try_from(value)).transpose()?,
                }),
            },
            // Mine's body gets its durability from its weapon definition,
            // including when this is an encounter template.
            hp: if p.kind == Kind::Mine {
                let def = pip.entries[&GoodKind::Weapon]
                    .get(&p.id)
                    .filter(|entry| entry.max_hp > 0 && pip.toss.contains_key(&p.id))
                    .ok_or_else(|| format!("invalid mine definition {}", p.id))?;
                def.max_hp as f32
            } else {
                p.hp
            },
            // Lab glassware is scenery above the source's load-bearing tabletop.
            overhang: if p.body && !(p.kind == Kind::Station && p.all_action == "lab") {
                sizes.get(&p.id).and_then(|s| s.overhang.clone())
            } else {
                None
            },
            id: p.id,
            kind: p.kind,
            center,
            angle: 0.,
            raised_rank: None,
            placement: Default::default(),
            size,
            shadow_offset,
            box_layer: p.box_layer,
            box_priority: p.box_priority,
            light: p.light,
            opacity: p.opacity,
            permeable: p.permeable,
            triggered: p.triggered,
            condition: p.condition,
            teleporter: p.teleporter,
            main: p.main,
            revealed: false,
            rearmed: false,
            device: p.device,
            reinforcement: p.reinforcement,
            radiation: p.radiation,
            radiation_radius: p.radiation_radius,
            radiation_kind: p.radiation_kind,
            terrain: p.terrain,
            hazard: p.hazard,
            mat: p.mat,
            opened: p.opened,
            pushed_open: false,
            buoyancy: p.buoyancy,
            mass: mass * p.mass_factor,
            link: p.link,
            uid: p.uid,
            no_base: p.nobase,
            body: p.body,
            cover: p.cover,
            interactive: p.interactive,
            enabled: p.enabled,
            sign: p.sign,
            down: p.down,
            script: p.script,
            script_on_touch: p.script_on_touch,
            sticky_target: p.explcrack,
            threshold: p.threshold,
            xp: p.xp,
            summoned: false,
            montdam: p.montdam,
            die_sound: p.die_sound,
            broken: false,
            lock: p.lock,
            trap: p.trap,
            hack: p.hack,
            all_action: p.all_action,
            consumes: p.consumes,
            lock_key: p.lock_key,
            unlock_activates: p.unlock_activates,
            group: p.group,
            area,
            auto_close: p.auto_close / REFERENCE_HZ,
            actions: Vec::new(),
            on_die,
            message: p.message,
            label: p.label,
            open_sound: p.open_sound,
            close_sound: p.close_sound,
            // The lab's source key spells "small" with the Cyrillic keyboard layout.
            fall_sound: match p.fall_sound.as_str() {
                "fall_wood_ыьфдд" => "fall_wood_small".into(),
                _ => p.fall_sound,
            },
            action_time: p.time as f32 / REFERENCE_HZ,
            phoenix: false,
            surface_pickup: if let Some(id) = p.surface_pickup {
                Some(Box::new(LootSpec {
                    origin: Default::default(),
                    size: pickups.get(&id)?,
                    kind: GoodKind::Item,
                    id,
                    variant: 0,
                    quantity: Quantity::Fixed(1),
                    fall_sound: "fall_item".into(),
                }))
            } else {
                None
            },
            contents: Vec::new(),
            pool: None,
            prize: false,
        });
    }
    Ok(objects)
}

#[derive(Deserialize)]
struct Gear {
    code: String,
    id: String,
    chance: f32,
    sound: String,
    #[serde(default)]
    difficulty: f32,
    elite_chance: f32,
}

fn equip(objects: &mut [Object], path: &Path, pickups: &PickupSizes) -> Result<()> {
    for Gear {
        code,
        id,
        chance,
        sound,
        difficulty,
        elite_chance,
    } in read::<Gear>(path)?
    {
        let actor = objects
            .iter_mut()
            .find(|o| o.code == code)
            .and_then(|o| o.actor.as_mut())
            .ok_or("missing gear owner")?;
        if !(0.0..=1.0).contains(&chance)
            || !(0.0..=1.0).contains(&elite_chance)
            || id.is_empty()
            || id.contains('/')
            || !difficulty.is_finite()
        {
            return Err(format!("invalid gear choice for {code}").into());
        }
        let size = pickups.get(&id)?;
        let (id, variant) = if let Some((name, variant)) = id.split_once('^') {
            (name.to_string(), variant.parse()?)
        } else {
            (id, 0)
        };
        let elite = if elite_chance > 0. && actor.elite_names.is_some() && variant == 0 {
            Some(EliteGear {
                chance: elite_chance,
                size: pickups.get(&loot_art_name(&id, 1))?,
            })
        } else {
            None
        };
        actor.gear.push(GearChoice {
            elite,
            chance,
            difficulty,
            item: LootSpec {
                origin: Default::default(),
                kind: GoodKind::Weapon,
                size,
                id,
                variant,
                quantity: Quantity::Fixed(0),
                fall_sound: sound,
            },
        });
    }
    Ok(())
}

fn assign_loot(
    objects: &mut [Object],
    path: &Path,
    pickups: &PickupSizes,
    pip: &PipTable,
) -> Result<()> {
    for l in read::<Loot>(path)? {
        let owner = objects
            .iter_mut()
            .find(|o| o.code == l.code)
            .ok_or("missing loot container")?;
        if owner
            .device
            .as_ref()
            .is_some_and(|d| d.kind == DeviceKind::Burst)
            && (l.count != 1
                || !pip.toss.contains_key(&l.id)
                || owner.contents.first().is_some_and(|first| first.id != l.id))
        {
            return Err(format!("invalid grenade rack payload on {}", l.code).into());
        }
        let size = pickups.get(&loot_art_name(&l.id, l.variant))?;
        owner.contents.push(LootSpec {
            origin: if l.important != 0 {
                LootOrigin::Important(l.code)
            } else {
                LootOrigin::Ordinary
            },
            kind: l.kind,
            id: l.id,
            variant: l.variant,
            quantity: Quantity::Fixed(l.count),
            fall_sound: l.sound,
            size,
        });
    }
    Ok(())
}

fn population(folder: &Path, room: &Room, perches: Vec<usize>) -> Result<population::Population> {
    let mut result = population::Population {
        perches,
        ..Default::default()
    };
    let mut codes = std::collections::BTreeSet::new();
    type Placement = (
        Option<u8>,
        String,
        String,
        i32,
        i32,
        u8,
        Option<i16>,
        u8,
        String,
        i8,
        String,
    );
    for (enemy, code, id, x, y, span, variant, dig, shelf, facing, group) in
        read::<Placement>(&folder.join("population.csv"))?
    {
        if code.is_empty()
            || !codes.insert(code.clone())
            || id.is_empty()
            || x < 0
            || y < 0
            || span == 0
            || !(-1..=1).contains(&facing)
        {
            return Err(format!("invalid placement in {}: {code}", folder.display()).into());
        }
        if codes.len() > 1 && result.enemy != enemy {
            return Err(format!("conflicting enemy groups in {}", folder.display()).into());
        }
        result.enemy = enemy;
        if !shelf.is_empty() {
            let index = room
                .objects
                .iter()
                .position(|obj| obj.code == code && obj.body)
                .ok_or_else(|| format!("missing shelf for {code} in {}", folder.display()))?;
            if id != "transm" || !matches!(shelf.as_str(), "width" | "always") {
                return Err(format!("invalid shelf marker {code}").into());
            }
            if shelf == "always" || room.objects[index].size[0] >= 1. {
                result.transmitters.push(index);
            }
            continue;
        }
        result.points.push(population::Point {
            code,
            id,
            x,
            y,
            span,
            variant,
            dig,
            facing,
            group,
        });
    }
    Ok(result)
}

#[derive(Default)]
struct TrialActions {
    alarm: Vec<(usize, f32)>,
    close_on_exit: Vec<usize>,
    completion_script: Option<String>,
}

impl TrialActions {
    fn push(&mut self, script: Script, objects: &[Object]) -> Result<()> {
        match (script.event.as_str(), script.action.as_str()) {
            ("close", "script") if !script.value.is_empty() && self.completion_script.is_none() => {
                self.completion_script = Some(script.value);
            }
            ("alarm", "dam") if !script.target.is_empty() => {
                let index = objects
                    .iter()
                    .position(|o| {
                        o.kind == Kind::Area && (o.code == script.target || o.uid == script.target)
                    })
                    .ok_or("missing trial alarm area")?;
                let damage = script.value.parse::<f32>()?;
                if !damage.is_finite() || damage <= 0. {
                    return Err("invalid trial tile damage".into());
                }
                self.alarm.push((index, damage));
            }
            ("out", "allact") if script.value == "close" && !script.number.is_empty() => {
                let before = self.close_on_exit.len();
                self.close_on_exit
                    .extend(objects.iter().enumerate().filter_map(|(index, o)| {
                        (o.group == script.number && matches!(o.kind, Kind::Door | Kind::Button))
                            .then_some(index)
                    }));
                if self.close_on_exit.len() == before {
                    return Err(format!("unresolved trial switch group {}", script.number).into());
                }
            }
            _ => return Err(format!("unsupported trial event {}", script.event).into()),
        }
        Ok(())
    }
}

// Location.createPhoenix checks the 38px square above the measured box top.
// Location.collisionUnit ignores other props and cells outside the map.
// Convert from the top first to preserve the inclusive pixel boundaries.
fn phoenix_clear(room: &Room, support: &Object, row: f32) -> bool {
    let x = support.center[0] * TILE;
    // One pixel between box and floor, another between bird and box.
    let feet = (row + 1.) * TILE - support.size[1] * TILE - 2.;
    let mut columns = ((x - 19.) / TILE).floor() as i32..=((x + 19.) / TILE).floor() as i32;
    let rows = ((feet - 38.) / TILE).floor() as i32..=(feet / TILE).floor() as i32;
    !columns.any(|i| {
        (0..room.columns).contains(&i)
            && rows
                .clone()
                .any(|j| (0..room.rows).contains(&j) && room.tile(i, room.rows - 1 - j).solid)
    })
}

fn room(
    data: &Path,
    pickups: &PickupSizes,
    pip: &PipTable,
    sizes: &HashMap<String, Size>,
    wild_phoenixes: bool,
) -> Result<(Room, TrialActions, Vec<usize>)> {
    let h: Scene = postcard::from_bytes(&std::fs::read(data.join("scene.pc"))?)?;
    let mut tiles = h.tiles;
    let specs = h.props;
    if !h.range.is_finite() || h.range < 0. || !(0.0..=1.0).contains(&h.water) {
        return Err("invalid room sight parameters".into());
    }
    let shelves: Vec<_> = specs
        .iter()
        .enumerate()
        .filter(|(_, p)| wild_phoenixes || p.phoenix)
        .filter_map(|(i, p)| Some((i, p.shelf?, p.phoenix, p.y)))
        .collect();
    let power_sources = specs
        .iter()
        .enumerate()
        .filter(|(_, p)| p.electro > 0.)
        .map(|(i, p)| (i, p.electro))
        .collect();
    // Location.zoom enlarges the flight boundaries, leaving the authored
    // positions in source pixels. The empty sky needs no enlarged bitmap.
    if h.zoom < 1
        || (h.zoom != 1
            && (!h.sky
                || tiles.iter().any(|tile| {
                    tile.solid || tile.water || tile.shelf || tile.ladder != 0 || tile.mat != 0
                })))
    {
        return Err("zoom requires an empty flight arena".into());
    }
    let columns = h.columns * h.zoom;
    let rows = h.rows * h.zoom;
    if h.zoom > 1 {
        tiles.resize((columns * rows) as usize, tiles[0]);
    }
    let mut objects = compile_objects(specs, rows, sizes, pickups, pip)?;
    if h.sky {
        // Airborne vehicles orbit the middle of the arena. Their source
        // marker is not a foot position and the damage box may span most
        // of the room. Keep a stable origin for saves and gun deployments.
        for hull in objects.iter_mut().filter(|o| o.id == "thunderhead") {
            hull.center = [columns as f32 * 0.5, rows as f32 * 0.5];
        }
    }
    let mut trial_actions = TrialActions::default();
    for s in read::<Script>(&data.join("events.csv"))? {
        if s.owner.is_empty() {
            trial_actions.push(s, &objects)?;
            continue;
        }
        let obj = objects
            .iter_mut()
            .find(|o| o.code == s.owner)
            .ok_or("missing event source")?;
        match s.event.as_str() {
            "act" => obj.actions.push(s.effect()?),
            "open" if obj.restores_power() => obj.actions.push(s.effect()?),
            "over" if obj.kind == Kind::Area => obj.actions.push(s.effect()?),
            "out" if obj.kind == Kind::Area => obj
                .area
                .as_mut()
                .ok_or("missing exit area")?
                .on_exit
                .push(s.effect()?),
            "die" => obj.on_die.push(s.effect()?),
            other => return Err(format!("unknown trigger {other}").into()),
        }
    }
    assign_loot(&mut objects, &data.join("loot.csv"), pickups, pip)?;
    equip(&mut objects, &data.join("gear.csv"), pickups)?;
    for (code, pool) in read::<(String, ContainerPool)>(&data.join("pools.csv"))? {
        let owner = objects
            .iter_mut()
            .find(|o| o.code == code)
            .ok_or("missing pool owner")?;
        if owner.pool.replace(pool).is_some() {
            return Err(format!("duplicate loot pool for {code}").into());
        }
    }
    let mut room = Room {
        trial: None,
        template: None,
        mirrored: false,
        apertures: Vec::new(),
        flow: None,
        last_spawn: 0,
        open_sky: h.sky,
        tremor: h.tremor,
        artillery: h.artillery,
        train: h.train,
        base: h.base,
        levit_off: h.levit_off,
        port_off: h.port_off,
        des_off: h.des_off,
        pet_off: h.pet_off,
        radiation: Radiation {
            air: h.radiation,
            water: h.water_radiation,
            contact: (h.water_damage > 0.).then_some((h.water_kind, h.water_damage)),
        },
        sight: Sight {
            map_off: h.map_off,
            clear: h.clear,
            fade: h.fade,
            range: h.range,
            water: h.water,
            ..Default::default()
        },
        source_region: None,
        region: h.region,
        name: h.room,
        columns,
        rows,
        player: BodySpec {
            width: h.width / TILE,
            height: h.height / TILE,
            speed: h.speed * REFERENCE_HZ / TILE,
            acceleration: h.accel * REFERENCE_HZ.powi(2) / TILE,
            terminal_speed: h.maxdy * REFERENCE_HZ / TILE,
        },
        tiles,
        objects,
        power_sources,
    };
    for i in 0..room.objects.len() {
        match room.objects[i].link.as_deref() {
            Some(SwitchLink::Call(ids))
                if ids.iter().any(|&i| room.objects[i].kind != Kind::Platform) =>
            {
                return Err("invalid platform target".into());
            }
            Some(SwitchLink::Open(ids) | SwitchLink::Toggle(ids) | SwitchLink::Barrier(ids))
                if ids
                    .iter()
                    .any(|&index| room.objects[index].kind != Kind::Door) =>
            {
                return Err("invalid door target".into());
            }
            _ => {}
        }
        if let Some(area) = &room.objects[i].area {
            if let Some([x, y]) = area.portal
                && (!(0.0..room.columns as f32).contains(&x)
                    || !(0.0..room.rows as f32).contains(&y))
            {
                return Err(format!("portal outside {}", room.name).into());
            }
            if area.gravity.is_some() {
                room.install_lift(i);
            }
        }
        if room.objects[i].kind == Kind::Door {
            room.set_door(i, room.objects[i].opened);
        } else if room.objects[i].kind == Kind::Checkpoint {
            room.install_checkpoint(i);
        }
    }

    let mut perches = Vec::new();
    for (i, shelf, authored, row) in shelves {
        let support = &room.objects[i];
        if (matches!(shelf, Shelf::Always) || support.size[0] >= 1.)
            && phoenix_clear(&room, support, row)
        {
            room.objects[i].phoenix = authored;
            perches.push(i);
        }
    }
    Ok((room, trial_actions, perches))
}

#[derive(Deserialize)]
struct Metadata {
    role: String,
    random: u8,
    goals: String,
    prizes: String,
    prize_active: u8,
    right_wall: u8,
    combat: u8,
    sealed: u8,
    level: u8,
    stock: u8,
    back: String,
    sockets: String,
}

#[derive(Deserialize)]
struct Location {
    z: i32,
    x: Option<i32>,
    y: Option<i32>,
    name: String,
    start: u8,
    color: String,
    music: String,
    shaft: u8,
    region: String,
    sky: String,
    outdoor: u8,
    sky_tint: String,
    folder: String,
    autolevel: u8,
}

fn attach_trial(
    r: &mut Room,
    name: &str,
    path: &Path,
    row: &Metadata,
    trial_actions: TrialActions,
    encounters: &BTreeMap<String, Object>,
) -> Result<()> {
    let waves = if row.goals == "wave" {
        waves::compile(path, r, encounters)?
    } else {
        Vec::new()
    };
    let goals = row
        .goals
        .split('|')
        .filter(|_| waves.is_empty())
        .map(|goal| {
            let (kind, code) = goal.split_once(':').ok_or("invalid trial goal")?;
            r.objects
                .iter()
                .position(|o| {
                    o.code == code
                        && matches!(
                            (kind, o.kind),
                            ("box", Kind::Button | Kind::Container | Kind::Terminal)
                                | ("unit", Kind::Creature)
                        )
                })
                .ok_or_else(|| format!("missing trial objective {goal} in {}", name))
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for code in row.prizes.split('|').filter(|id| !id.is_empty()) {
        let reward = r
            .objects
            .iter_mut()
            .find(|o| o.code == code && matches!(o.kind, Kind::Container | Kind::Door))
            .ok_or_else(|| format!("missing trial reward {code} in {}", name))?;
        reward.prize = true;
    }
    if r.spawn_point().is_none()
        || !r
            .objects
            .iter()
            .any(|o| o.kind == Kind::Backtrack && o.uid == "begin")
    {
        return Err(format!("missing return point in {}", name).into());
    }
    // Probation allows followers only on combat trials. A room
    // that already bars them keeps its own restriction.
    let combat = row.combat != 0;
    r.pet_off |= !combat;
    // Trials also load directly from templates, without expedition carving.
    // Seal the authored perimeter before it becomes the save baseline.
    r.protect_rim();
    if name == "moln" {
        for tile in r.tiles.iter_mut().filter(|t| t.door.is_none()) {
            tile.hp = 0.;
        }
    }
    r.trial = Some(Box::new(expedition::Trial {
        id: name.to_owned(),
        combat,
        sealed: row.sealed != 0,
        closed: false,
        goals,
        alarm: trial_actions.alarm,
        close_on_exit: trial_actions.close_on_exit,
        completion_script: trial_actions.completion_script,
        prize_active: row.prize_active != 0,
        waves,
        wave_clock: None,
    }));
    Ok(())
}

// Fixed challenge doors may share a lobby. Reserve their own planes,
// separate from the two floors connected by ordinary indoor passages.
fn challenge_cell(region: &mut Region, id: &str) -> Result<RoomKey> {
    let mut doors = region.rooms.iter().flat_map(|(&at, room)| {
        room.objects
            .iter()
            .filter(move |o| o.kind == Kind::Trial && o.label == id)
            .map(move |_| at)
    });
    let origin = doors
        .next()
        .ok_or_else(|| format!("missing entrance to {id}"))?;
    if doors.next().is_some() {
        return Err(format!("ambiguous entrance to {id}").into());
    }
    let mut cell = [origin[0], origin[1], 3];
    while region.rooms.contains_key(&cell) {
        cell[2] += 1;
    }
    region.trial_origins.insert(cell, origin);
    Ok(cell)
}

// A dropped item can outlive its source or cross into another room.
// Register its sound once, without making it discardable in the PipBuck.
fn register_drops(pip: &mut PipTable, objects: &[Object]) -> Result<()> {
    for obj in objects {
        let gear = obj
            .actor
            .iter()
            .flat_map(|a| a.gear.iter().map(|g| &g.item));
        for spec in obj
            .contents
            .iter()
            .chain(gear)
            .chain(obj.surface_pickup.as_deref())
        {
            let entry = pip
                .entries
                .get_mut(&spec.kind)
                .and_then(|items| items.get_mut(&spec.id))
                .ok_or_else(|| {
                    format!("missing pickup metadata for {:?}/{}", spec.kind, spec.id)
                })?;
            if entry.fall.is_empty() {
                if spec.fall_sound.is_empty() {
                    return Err(format!("missing landing sound for {}", spec.id).into());
                }
                entry.fall.clone_from(&spec.fall_sound);
            }
        }
    }
    Ok(())
}

/// A completed trial leaves the draw pool. Protect only a merchant's
/// one-off delivery with a single authored source, never its entire chest.
fn mark_trial_deliveries(
    pip: &PipTable,
    regions: &BTreeMap<String, Region>,
    libraries: &mut BTreeMap<String, expedition::Library>,
) -> Result<()> {
    let mut sources: BTreeMap<_, usize> = pip
        .quests
        .iter()
        .filter(|q| q.vendor.is_some())
        .flat_map(|q| &q.stages)
        .filter(|s| s.pay.is_some() && s.count == 1)
        .filter_map(|s| s.collection_item())
        .filter(|id| pip.entries[&GoodKind::Item][*id].category == "spec")
        .map(|id| (id, 0))
        .collect();
    let fixed = regions.values().flat_map(|r| r.rooms.values());
    let generated = libraries
        .values()
        .flat_map(|b| b.templates.iter().map(|t| &t.room));
    for item in fixed
        .chain(generated)
        .flat_map(|r| &r.objects)
        .flat_map(|o| &o.contents)
    {
        if item.kind == GoodKind::Item
            && let Some(n) = sources.get_mut(item.id.as_str())
        {
            *n += 1;
        }
    }
    for book in libraries.values_mut() {
        let templates = std::sync::Arc::get_mut(&mut book.templates)
            .ok_or("templates shared before compilation")?;
        for trial in templates.iter_mut().filter(|t| t.room.trial.is_some()) {
            for item in trial.room.objects.iter_mut().flat_map(|o| &mut o.contents) {
                if matches!(item.origin, LootOrigin::Important(_))
                    && item.kind == GoodKind::Item
                    && sources.get(item.id.as_str()) == Some(&1)
                {
                    item.origin = LootOrigin::TrialDelivery;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn compile(
    data: &Path,
    art: &Path,
    pickups: &PickupSizes,
    pip: &mut PipTable,
    game: &mut Writer,
) -> Result<()> {
    let [track]: [String; 1] = read(&data.join("music.csv"))?
        .try_into()
        .map_err(|_| "expected a single default music selection")?;
    let locations = read::<Location>(&data.join("region.csv"))?;
    let home = locations
        .first()
        .ok_or("missing start region")?
        .region
        .clone();
    let mut regions = std::collections::BTreeMap::<String, Region>::new();
    let mut encounters = std::collections::BTreeMap::new();
    let mut sizes = HashMap::new();
    let mut masks = picking::PickingTable::default();
    for mut s in read::<Size>(&art.join("room/sizes.csv"))? {
        let closed = art.join(format!("room/{}-closed.png", s.id));
        if closed.is_file() {
            let pixels = image::open(closed)?.into_rgba8();
            s.overhang = overhang(&pixels, &s);
            let frame = |state| -> Result<Option<picking::Mask>> {
                let path = art.join(format!("room/{}-{state}.png", s.id));
                Ok(if path.is_file() {
                    Some(silhouette(&image::open(path)?.into_rgba8()))
                } else {
                    None
                })
            };
            masks.props.insert(
                s.id.clone(),
                picking::PropMasks {
                    closed: silhouette(&pixels),
                    open: frame("open")?,
                    active: frame("active")?,
                },
            );
        }
        sizes.insert(s.id.clone(), s);
    }
    // A larger baked canvas includes glow and can have a different origin.
    // Its authored, unlit hull is a better target than the halo.
    for name in pip.loot_shapes.keys() {
        let path = art.join(format!("room/loot/{name}.png"));
        let size = pickups
            .get(name)?
            .map(|n| (n * picking::Mask::SCALE).round() as u32);
        if super::dimensions(&path)? == size {
            masks
                .loot
                .insert(name.clone(), silhouette(&image::open(path)?.into_rgba8()));
        }
    }
    let mut prototypes = compile_objects(
        postcard::from_bytes(&std::fs::read(data.join("encounters.pc"))?)?,
        1,
        &sizes,
        pickups,
        pip,
    )?;
    equip(&mut prototypes, &data.join("encounter_gear.csv"), pickups)?;
    assign_loot(
        &mut prototypes,
        &data.join("encounter_loot.csv"),
        pickups,
        pip,
    )?;
    register_drops(pip, &prototypes)?;
    for obj in prototypes {
        if !matches!(
            obj.kind,
            Kind::Creature
                | Kind::Snare
                | Kind::Mine
                | Kind::Fixture
                | Kind::Trial
                | Kind::Bonus
                | Kind::Spawn
                | Kind::Npc
                | Kind::Checkpoint
        ) || encounters.insert(obj.id.clone(), obj).is_some()
        {
            return Err("invalid encounter".into());
        }
    }
    let mut starts = std::collections::BTreeSet::new();
    let mut libraries = std::collections::BTreeMap::new();
    for layout in read::<expedition::Layout>(&data.join("expeditions.csv"))? {
        let mut on_take = std::collections::BTreeMap::<String, Vec<Effect>>::new();
        for script in read::<Script>(&data.join(&layout.region).join("take.csv"))? {
            on_take
                .entry(script.owner.clone())
                .or_default()
                .push(script.effect()?);
        }
        libraries.insert(
            layout.region.clone(),
            expedition::Library {
                layout,
                templates: Default::default(),
                on_take,
                encounters: encounters.clone(),
            },
        );
    }
    for loc in locations {
        let path = data.join(&loc.folder);
        let wild_phoenixes = libraries
            .get(&loc.region)
            .is_some_and(|b| b.layout.biome == 0);
        let (mut r, trial_actions, perches) = room(&path, pickups, pip, &sizes, wild_phoenixes)?;
        register_drops(pip, &r.objects)?;
        if r.region != loc.region {
            return Err("wrong room region".into());
        }
        if !loc.sky.is_empty() && !art.join("skies").join(format!("{}.png", loc.sky)).is_file() {
            return Err(format!("missing sky {}", loc.sky).into());
        }
        let sky = SkyLayer::new(loc.sky, &loc.sky_tint, loc.outdoor != 0);
        let template = libraries.get_mut(&loc.region);
        if template.is_some() || (loc.x.is_none() && loc.y.is_none()) {
            let [row]: [Metadata; 1] = read(&path.join("template.csv"))?
                .try_into()
                .map_err(|_| "expected one template record")?;
            if matches!(row.role.as_str(), "priority" | "trial") {
                attach_trial(&mut r, &loc.name, &path, &row, trial_actions, &encounters)?;
            }
            if let Some(book) = template {
                let sockets = row
                    .sockets
                    .split('.')
                    .map(str::parse::<u8>)
                    .collect::<std::result::Result<Vec<_>, _>>()?
                    .try_into()
                    .map_err(|_| "invalid opening count")?;
                let role = if book
                    .layout
                    .exit
                    .as_ref()
                    .is_some_and(|exit| &loc.name == exit || loc.name == format!("{exit}1"))
                {
                    "exit".to_string()
                } else {
                    row.role
                };
                std::sync::Arc::get_mut(&mut book.templates)
                    .ok_or("templates shared before compilation")?
                    .push(expedition::Template {
                        name: loc.name,
                        random: row.random != 0 && role != "exit",
                        role,
                        level: row.level,
                        stock: row.stock,
                        back: row.back,
                        sockets,
                        color: loc.color,
                        music: loc.music,
                        shaft: loc.shaft != 0,
                        sky,
                        right_wall: row.right_wall != 0,
                        population: population(&path, &r, perches)?,
                        room: r,
                    });
                continue;
            }
        }
        let region = regions.entry(loc.region.clone()).or_default();
        let cell = match (loc.x, loc.y, r.trial.as_deref()) {
            (Some(x), Some(y), None) => [x, y, loc.z],
            (None, None, Some(trial)) => challenge_cell(region, &trial.id)?,
            _ => return Err(format!("invalid location for {}", loc.name).into()),
        };
        r.prepare_fixed_placements(cell, &encounters);
        // Fixed maps already contain their openings. Protect both sides of
        // every seam independently, including edges facing an empty cell.
        r.protect_rim();
        if loc.start != 0 {
            r.spawn_point().ok_or("start room has no player marker")?;
            if !starts.insert(loc.region) {
                return Err("duplicate region start".into());
            }
            region.start = cell;
            region.scaled_level = (loc.autolevel != 0).then_some(0);
            region.encounters.clone_from(&encounters);
        }
        println!(
            "{}/{}: {} tiles, {} objects",
            r.region,
            loc.name,
            r.tiles.len(),
            r.objects.len()
        );
        if region.rooms.insert(cell, r).is_some() {
            return Err("duplicate room".into());
        }
        if !loc.color.is_empty() {
            region.colors.insert(cell, loc.color);
        }
        if let Some(sky) = sky {
            region.skies.insert(cell, sky);
        }
        if loc.music != track {
            region.music.insert(cell, loc.music);
        }
        if loc.shaft != 0 {
            region.shafts.insert(cell);
        }
    }
    mark_trial_deliveries(pip, &regions, &mut libraries)?;
    // Serialize references before resolving them for build-time validation.
    let encoded_libraries = postcard::to_allocvec(&libraries)?;
    expedition::link_templates(&mut libraries)?;
    for book in libraries.values() {
        for stage in 0..=book.layout.alternate_exit_from.unwrap_or(1) {
            let run = expedition::Run {
                seed: 0,
                ..book.start(1, stage)
            };
            let plan = book.draw_trials(&run, &Default::default());
            let region = book.build_with_trials(&run, &plan)?;
            region.rooms[&region.start]
                .spawn_point()
                .ok_or("missing entry spawn")?;
            println!(
                "{} stage {stage}: {} rooms",
                book.layout.region,
                region.rooms.len()
            );
        }
    }
    // A known destination can be outside the installed chapter. The atlas
    // checks availability again at activation, before moving the player.
    let destinations = read::<rust_remains::pip_data::Destination>(&data.join("destinations.csv"))?;
    let fixed = regions.values().flat_map(|r| r.rooms.values());
    let generated = libraries
        .values()
        .flat_map(|b| b.templates.iter().map(|t| &t.room));
    let objects = fixed.chain(generated).flat_map(|r| &r.objects);
    // Use the same silhouette wherever a piece of furniture appears, including
    // its non-interactive placements. Doors keep their authored action zones.
    let furniture = objects
        .clone()
        .filter(|o| o.body || matches!(o.kind, Kind::Container | Kind::Station))
        .map(|o| o.id.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    masks.props.retain(|id, _| furniture.contains(id.as_str()));
    game.encode("picking", &masks)?;
    for event in objects.flat_map(|obj| obj.actions.iter().chain(&obj.on_die)) {
        if let Effect::GoToLand(dest, at) = event {
            if !destinations.iter().any(|d| d.id == *dest) {
                return Err(format!("unknown destination {dest}").into());
            }
            if let (Some(at), Some(region)) = (at, regions.get(dest))
                && region.rooms.get(at).and_then(Room::spawn_point).is_none()
            {
                return Err(format!("missing arrival marker for {dest} {at:?}").into());
            }
        }
    }
    game.add("libraries", &encoded_libraries)?;
    let mut lands = std::collections::BTreeMap::new();
    for (id, mut region) in regions {
        if !starts.contains(&id) {
            return Err(format!("missing start for {id}").into());
        }
        for s in read::<Script>(&data.join(&id).join("take.csv"))? {
            region
                .on_take
                .entry(s.owner.clone())
                .or_default()
                .push(s.effect()?);
        }
        let bytes = postcard::to_allocvec(&region)?;
        if id == home {
            game.add("region", &bytes)?;
        } else {
            lands.insert(id, bytes);
        }
    }
    game.encode("lands", &lands)?;
    game.encode("music", &track)?;
    Ok(())
}
