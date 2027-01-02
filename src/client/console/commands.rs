use crate::{
    catalog::{Catalog, Kind},
    inventory::Inventory,
    motor::Player,
    pip_data::SATS_MAX_OD,
    play::{
        Health, Journey, Pointer, Prop, Vitals,
        debug::{self, Teleport},
        sats::Sats,
    },
    room::{Language, Room},
};
use bevy::{ecs::system::SystemParam, prelude::*};

#[derive(SystemParam)]
pub(super) struct Actions<'w, 's> {
    player: Query<
        'w,
        's,
        (
            &'static mut Player,
            &'static mut Vitals,
            &'static mut Inventory,
            &'static mut crate::play::Focus,
            &'static mut Sats,
        ),
        Without<crate::RemotePlayer>,
    >,
    commands: Commands<'w, 's>,
    experience: crate::play::health::ExperienceFeedback<'w>,
    actors: Query<
        'w,
        's,
        (
            Entity,
            &'static Prop,
            &'static avian2d::prelude::Position,
            &'static Health,
        ),
        Without<crate::creature::Intangible>,
    >,
    pointer: Option<crate::LocalActor<'w, 's, &'static Pointer>>,
    room: Res<'w, Room>,
    journey: Res<'w, Journey>,
    pip: Res<'w, crate::pip_data::PipData>,
    catalog: Res<'w, Catalog>,
    language: Res<'w, Language>,
}

pub(super) fn execute(In(line): In<String>, mut actions: Actions) -> String {
    match actions.run(&line) {
        Ok(reply) | Err(reply) => reply,
    }
}

impl Actions<'_, '_> {
    pub(super) fn run(&mut self, line: &str) -> Result<String, String> {
        let lang = &self.language.0;
        let message = |key: &str| {
            lang.get(key)
                .map_or_else(|| key.to_owned(), |s| s.0.clone())
        };
        let invalid = || message("console/invalid");
        let unavailable = || message("console/unavailable");
        let mut words = line.split_whitespace();
        let name = words.next().ok_or_else(invalid)?.to_ascii_lowercase();
        if name == "tp" {
            let coord = |s: &str| {
                s.parse::<f32>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .ok_or_else(invalid)
            };
            let index = |s: &str| s.parse::<i32>().map_err(|_| invalid());
            let request = match words.collect::<Vec<_>>().as_slice() {
                [] | ["cursor"] => Teleport::Point(
                    self.pointer
                        .as_ref()
                        .and_then(|p| p.0)
                        .ok_or_else(unavailable)?,
                ),
                ["spawn"] => Teleport::Spawn,
                [debug::QUEST_HALL] => Teleport::Quests,
                ["camp"] => Teleport::Camp,
                ["checkpoint"] => Teleport::Checkpoint,
                ["room", x, y] => Teleport::Room([index(x)?, index(y)?, self.journey.scene.at[2]]),
                ["room", x, y, z] => Teleport::Room([index(x)?, index(y)?, index(z)?]),
                [x, y] => Teleport::Point(vec2(coord(x)?, coord(y)?)),
                _ => return Err(invalid()),
            };
            self.commands.write_message(request);
            return Ok(String::new());
        }
        let arg = words.next();
        if words.next().is_some() {
            return Err(invalid());
        }
        let (mut player, mut stats, mut inventory, mut focus, mut sats) =
            self.player.single_mut().map_err(|_| unavailable())?;
        match name.as_str() {
            "room" if arg.is_none_or(|s| s.eq_ignore_ascii_case("info")) => {
                let room = &self.room;
                let [x, y, z] = self.journey.scene.at;
                Ok(format!(
                    "region={} room={} at=({x},{y},{z}) size={}x{}\n\
                     player=({:.2},{:.2}) battle={} base={} train={} sky={}",
                    room.region,
                    room.name,
                    room.columns,
                    room.rows,
                    player.feet.x,
                    player.feet.y,
                    u8::from(self.journey.in_battle()),
                    u8::from(room.base),
                    u8::from(room.train),
                    u8::from(room.open_sky),
                ))
            }
            "rooms" => {
                let mut keys: Vec<_> = self
                    .journey
                    .land
                    .region
                    .rooms
                    .keys()
                    .copied()
                    .chain([self.journey.scene.at])
                    .collect();
                keys.sort_by_key(|key| {
                    (
                        key.iter()
                            .zip(self.journey.scene.at)
                            .map(|(a, b)| u64::from(a.abs_diff(b)))
                            .sum::<u64>(),
                        *key,
                    )
                });
                let arg = if arg == Some("phoenix") {
                    keys.retain(|key| {
                        let room = if *key == self.journey.scene.at {
                            &*self.room
                        } else {
                            &self.journey.land.region.rooms[key]
                        };
                        crate::play::summon::wild::present(room, &self.journey)
                    });
                    if keys.is_empty() {
                        return Ok("no wild phoenix in this region".into());
                    }
                    None
                } else {
                    arg
                };
                page("rooms", arg, &keys, |&key| {
                    let [x, y, z] = key;
                    let (mark, room) = if key == self.journey.scene.at {
                        ("*", &*self.room)
                    } else {
                        (" ", &self.journey.land.region.rooms[&key])
                    };
                    format!("{mark} {x:>3} {y:>3} {z:>3}  {}", room.name)
                })
                .ok_or_else(invalid)
            }
            "enemies" | "kill" => {
                let mut targets: Vec<_> = self
                    .actors
                    .iter()
                    .filter(|(_, prop, _, hp)| {
                        hp.alive() && debug::enemy(&self.room.objects[prop.0])
                    })
                    .collect();
                targets.sort_by(|a, b| {
                    a.2.0
                        .distance_squared(player.feet)
                        .total_cmp(&b.2.0.distance_squared(player.feet))
                        .then(a.1.0.cmp(&b.1.0))
                });
                if name == "enemies" {
                    return page("enemies", arg, &targets, |(_, prop, pos, hp)| {
                        format!(
                            "{:>4}  {:<16} hp={:<7} ({:.1},{:.1})",
                            prop.0,
                            self.room.objects[prop.0].id,
                            number(hp.0),
                            pos.x,
                            pos.y
                        )
                    })
                    .ok_or_else(invalid);
                }
                match arg {
                    None | Some("nearest") => targets.truncate(1),
                    Some("all") => {}
                    Some(s) => {
                        let index = s.parse::<usize>().map_err(|_| invalid())?;
                        targets.retain(|(_, prop, _, _)| prop.0 == index);
                    }
                }
                if targets.is_empty() {
                    return Err(message("console/no_enemy"));
                }
                for (id, ..) in &targets {
                    self.commands.entity(*id).insert(debug::Execute);
                }
                Ok(format!(
                    "kill={}  {}",
                    targets.len(),
                    message("console/queued")
                ))
            }
            "recover" | "refill" if arg.is_none() => {
                if name == "recover" {
                    stats.recover(&self.pip);
                    player.recover();
                }
                let cap = stats.max_health;
                stats.set_health(cap);
                stats.mana = Vitals::MAX_MANA;
                stats.magic_health = stats.max_magic_health;
                stats.update_trauma();
                let ap = ap_limit(&sats, &stats);
                sats.set_available(ap);
                Ok(format!(
                    "hp={}  mana={}  ap={}",
                    number(stats.health),
                    number(stats.magic_health),
                    number(ap)
                ))
            }
            "rad" => {
                let limit = (stats.max_health - 1.).max(0.);
                meter(&name, arg, stats.radiation, limit, |n| {
                    stats.radiation = n;
                    stats.limit_radiation();
                })
                .ok_or_else(invalid)
            }
            "perk" | "skill" | "level" => {
                let progress = &mut stats.progress;
                let current = match name.as_str() {
                    "perk" => progress.perk_points,
                    "skill" => progress.skill_points,
                    _ => progress.level,
                };
                let Some(arg) = arg else {
                    return Ok(format!("{name}={current}"));
                };
                let amount = arg.parse::<i64>().map_err(|_| invalid())?;
                let value = if arg.starts_with(['+', '-']) {
                    i64::from(current).saturating_add(amount)
                } else {
                    amount
                };
                let value = value.clamp(
                    i64::from(name == "level"),
                    i64::from(crate::progression::MAX_UNSPENT_POINTS),
                ) as u32;
                match name.as_str() {
                    "perk" => progress.perk_points = value,
                    "skill" => progress.skill_points = value,
                    _ => {
                        if !progress.set_level(value) {
                            return Err(invalid());
                        }
                        stats.recalculate(&self.pip);
                    }
                }
                Ok(format!("{name}={value}"))
            }
            "xp" => {
                if let Some(arg) = arg {
                    let amount = arg.parse::<u32>().map_err(|_| invalid())?;
                    self.experience.grant(
                        (crate::play::PlayerId::HOST, &player, &mut stats, &mut focus),
                        &self.pip,
                        &self.room,
                        &crate::play::Experience {
                            amount,
                            center: None,
                        },
                    );
                }
                Ok(format!(
                    "xp={} level={}",
                    stats.progress.xp, stats.progress.level
                ))
            }
            "caps" => {
                let id = self
                    .catalog
                    .find(Kind::Item, "money", 0)
                    .ok_or_else(unavailable)?;
                let current = inventory.quantity(id);
                if let Some(arg) = arg {
                    let amount = arg.parse::<i64>().map_err(|_| invalid())?;
                    let next = if arg.starts_with(['+', '-']) {
                        i64::from(current).checked_add(amount).ok_or_else(invalid)?
                    } else {
                        amount
                    };
                    // InventorySave rejects stacks above i32::MAX and zero-count rows.
                    let next = i32::try_from(next.max(0)).map_err(|_| invalid())? as u32;
                    if next > current {
                        inventory.add_stack(id, next - current);
                    } else if next < current {
                        inventory.remove_up_to(id, current - next);
                    }
                }
                Ok(format!("caps={}", inventory.quantity(id)))
            }
            "hp" => {
                let limit = (stats.max_health - stats.radiation).max(0.);
                meter(&name, arg, stats.health, limit, |n| stats.set_health(n)).ok_or_else(invalid)
            }
            "mana" => meter(
                &name,
                arg,
                stats.magic_health,
                stats.max_magic_health,
                |n| {
                    stats.magic_health = n;
                    stats.update_trauma();
                },
            )
            .ok_or_else(invalid),
            "combat_mana" => meter(&name, arg, stats.mana, Vitals::MAX_MANA, |n| stats.mana = n)
                .ok_or_else(invalid),
            "ap" => {
                let limit = ap_limit(&sats, &stats);
                meter(&name, arg, sats.available(), limit, |n| {
                    sats.set_available(n)
                })
                .ok_or_else(invalid)
            }
            _ => Err(invalid()),
        }
    }
}

fn ap_limit(sats: &Sats, stats: &Vitals) -> f32 {
    let reserved = sats.points() - sats.available();
    (stats.bonuses.value("maxOd", SATS_MAX_OD) - reserved).max(0.)
}

fn page<T>(
    label: &str,
    arg: Option<&str>,
    items: &[T],
    row: impl Fn(&T) -> String,
) -> Option<String> {
    const ROWS: usize = super::LINES - 2;
    let pages = items.len().div_ceil(ROWS).max(1);
    let index = arg.unwrap_or("1").parse::<usize>().ok()?;
    if !(1..=pages).contains(&index) {
        return None;
    }
    let mut text = format!("{label}={}  page={index}/{pages}", items.len());
    for item in items.iter().skip((index - 1) * ROWS).take(ROWS) {
        text.push('\n');
        text.push_str(&row(item));
    }
    Some(text)
}

fn meter(
    name: &str,
    arg: Option<&str>,
    current: f32,
    limit: f32,
    set: impl FnOnce(f32),
) -> Option<String> {
    let value = match arg {
        None => current,
        Some(s) if s.eq_ignore_ascii_case("max") => limit,
        Some(s) => {
            let n = s.parse::<f32>().ok().filter(|n| n.is_finite())?;
            let next = if s.starts_with(['+', '-']) {
                current + n
            } else {
                n
            };
            next.clamp(0., limit)
        }
    };
    if value != current {
        set(value);
    }
    Some(format!("{name}={}/{}", number(value), number(limit)))
}

fn number(value: f32) -> String {
    format!("{value:.2}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

#[test]
#[ignore = "requires the compiled game and inventory tables"]
fn console_commands_update_live_player_state() {
    use bevy::ecs::system::SystemState;

    let game = crate::content::test_game();
    let (catalog, data) = game.test_inventory();
    let caps = catalog.find(Kind::Item, "money", 0).unwrap();
    let (journey, room) = Journey::enter(game.decode("region").unwrap(), None).unwrap();
    let mut world = World::new();
    world.insert_resource(room);
    world.insert_resource(journey);
    world.insert_resource(catalog);
    world.init_resource::<Language>();
    world.init_resource::<Time<Fixed>>();
    world.init_resource::<Messages<crate::play::CombatNumber>>();
    world.init_resource::<Messages<crate::play::LevelUp>>();
    world.init_resource::<Messages<crate::play::Cue>>();
    let mut stats = Vitals::new(data.physiology);
    stats.radiation = 20.;
    stats.health = 40.;
    let id = world
        .spawn((Player::new(Vec2::ONE), stats, Inventory::default()))
        .id();
    world.insert_resource(data);
    let mut state = SystemState::<Actions>::new(&mut world);
    {
        let mut actions = state.get_mut(&mut world).unwrap();
        for cmd in ["hp NaN", "mana 10%", "tp 1 NaN"] {
            assert!(actions.run(cmd).is_err(), "{cmd}");
        }
        for cmd in [
            "hp max",
            "hp -5",
            "mana 70",
            "combat_mana 900",
            "ap 12.5",
            "caps +35",
        ] {
            actions.run(cmd).unwrap();
        }
        assert!(actions.run("caps +2147483647").is_err());
    }
    let stats = world.get::<Vitals>(id).unwrap();
    assert_eq!(
        (stats.health, stats.magic_health, stats.mana),
        (75., 70., 900.)
    );
    assert_eq!(crate::local::<Sats>(&world).available(), 12.5);
    assert_eq!(world.get::<Inventory>(id).unwrap().quantity(caps), 35);
    world.get_mut::<Vitals>(id).unwrap().poison = 15.;
    state.get_mut(&mut world).unwrap().run("recover").unwrap();
    let v = world.get::<Vitals>(id).unwrap();
    assert_eq!(
        (v.health, v.mana, v.radiation, v.poison),
        (v.max_health, Vitals::MAX_MANA, 0., 0.)
    );

    {
        let mut actions = state.get_mut(&mut world).unwrap();
        for cmd in ["perk 30", "perk -1", "skill -5", "level 100", "level -200"] {
            actions.run(cmd).unwrap();
        }
        assert!(actions.run("xp -1").is_err());
    }
    assert!(
        world
            .resource::<Messages<crate::play::LevelUp>>()
            .is_empty()
    );
    let progress = &world.get::<Vitals>(id).unwrap().progress;
    assert_eq!(
        (progress.level, progress.skill_points, progress.perk_points),
        (1, 0, 29)
    );
    state.get_mut(&mut world).unwrap().run("xp 10000").unwrap();
    assert_eq!(world.get::<Vitals>(id).unwrap().progress.level, 2);
    assert_eq!(world.resource::<Messages<crate::play::LevelUp>>().len(), 1);
}
