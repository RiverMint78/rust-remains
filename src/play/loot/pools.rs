//! LootGen.lootCont. Opened objects consume their pool once. Only the
//! generated items, cap counters and ambushes persist beyond this call.
use super::*;
use crate::{
    pip_data::{Candidate, DropLimit, LootPools},
    play::encounters::SAFE_SWARM,
    room::ContainerPool,
};
use std::collections::BTreeMap;

pub(super) enum Destination<'a, 'w, 's> {
    Current(&'a mut Commands<'w, 's>),
    Previous(&'a mut Vec<Drop>, &'a mut Option<Ambush>),
}

pub(super) struct Search<'a, 'w, 's> {
    pub data: &'a PipData,
    pub difficulty: f32,
    pub limit: f32,
    pub source: usize,
    pub rng: &'a mut fastrand::Rng,
    pub center: Vec2,
    pub stats: &'a Vitals,
    pub destination: Destination<'a, 'w, 's>,
    pub broken: bool,
    pub prize: bool,
    pub limits: &'a mut BTreeMap<String, u32>,
    pub generated: usize,
    #[cfg(feature = "client")]
    pub remark: Option<&'static str>,
}

/// Retain source ordering. getRandom draws only after filtering and
/// returns a singleton directly, even if its ordinary weight is zero.
fn weighted<'a>(
    entries: &'a [Candidate],
    level: f32,
    worth: Option<u8>,
    rng: &mut fastrand::Rng,
) -> Option<&'a Candidate> {
    let eligible = entries
        .iter()
        .filter(|c| c.level <= level && worth.is_none_or(|value| c.worth == value));
    let mut rows = eligible.clone();
    let first = rows.next()?;
    if rows.next().is_none() {
        return Some(first);
    }
    let total: f32 = eligible.clone().map(|c| c.weight).sum();
    let mut position = rng.f32() * total;
    for candidate in eligible {
        position -= candidate.weight;
        if position < 0. {
            return Some(candidate);
        }
    }
    None
}

fn pool_item(
    data: &PipData,
    kind: GoodKind,
    id: &str,
    variant: u8,
    quantity: Quantity,
) -> LootSpec {
    LootSpec {
        origin: Default::default(),
        kind,
        id: id.into(),
        variant,
        quantity,
        size: if variant == 0 {
            data.pickup_sizes[id]
        } else {
            data.pickup_sizes[&loot_art_name(id, variant)]
        },
        fall_sound: data.entries[&kind][id].fall.clone(),
    }
}

fn roll_group<'a>(
    choices: &'a [Candidate],
    group: &str,
    difficulty: f32,
    rng: &mut fastrand::Rng,
) -> Option<&'a Candidate> {
    let base = match group {
        "book" => f32::INFINITY,
        "e" | "uniq" => 1. + difficulty / 4.,
        _ => difficulty / 2.,
    };
    let level = (base + rng.f32() * 2. - 1.).max(1.);
    weighted(choices, level, None, rng).or_else(|| weighted(choices, f32::INFINITY, None, rng))
}

// Location.putRandomLoot probes just one interior cell. A solid tile
// wastes the attempt, and a failed caps roll falls back to regular ammo.
#[cfg(feature = "client")]
pub(in crate::play) fn detected_metal(
    room: &Room,
    difficulty: f32,
    data: &PipData,
    stats: &Vitals,
    rng: &mut fastrand::Rng,
) -> Option<Drop> {
    if room.columns <= 2 || room.rows <= 2 {
        return None;
    }
    let x = rng.i32(1..room.columns - 1);
    let y = rng.i32(1..room.rows - 1);
    let tile = room.tile(x, y);
    if tile.solid || tile.slope != 0 || tile.shelf {
        return None;
    }
    let feet = vec2(x as f32 + 0.5, y as f32 + 0.2);
    let level = difficulty.min(20.);
    // These finds already exist before the player enters the room. Roll
    // quantity and fortune without applying a container's ejection impulse.
    let place = |mut drop: Drop| {
        drop.feet.y = boxes::pickup_support(room, drop.feet, drop.size)?;
        drop.grounded = true;
        Some(drop)
    };
    if rng.bool() {
        let count = (5. + rng.f32() * 30. * (level * 0.15 + 1.)) as u32;
        let caps = pool_item(data, GoodKind::Item, "money", 0, Quantity::Fixed(count));
        if let Some(drop) = Drop::rolled(caps, feet, rng).with_fortune(stats) {
            return place(drop);
        }
    }
    let pool = data.loot_pools.get(room.loot_region())?.groups.get("a")?;
    let ammo = roll_group(pool, "a", difficulty, rng)?;
    let item = pool_item(
        data,
        GoodKind::Item,
        &ammo.id,
        ammo.variant,
        Quantity::Fixed(ammo.count),
    );
    place(Drop::rolled(item, feet, rng).with_fortune(stats)?)
}

impl Search<'_, '_, '_> {
    pub(super) fn spawn(
        &mut self,
        spec: LootSpec,
        multiplier: f32,
        limit: Option<&DropLimit>,
    ) -> bool {
        let Some(mut drop) = Drop::reward(
            spec,
            self.center,
            self.rng,
            self.stats,
            self.data,
            multiplier,
            self.broken,
        ) else {
            return false;
        };
        drop.prize |= self.prize;
        if let Some(limit) = limit {
            let count = self.limits.entry(limit.name.clone()).or_default();
            if (limit.maximum > 0 && *count >= limit.maximum)
                || *count as f32 >= self.limit * limit.multiplier
            {
                return false;
            }
            *count += 1;
            drop.origin = LootOrigin::Limited(limit.name.clone());
        }
        match &mut self.destination {
            Destination::Current(commands) => {
                commands.spawn(drop);
            }
            Destination::Previous(floor, _) => floor.push(drop),
        }
        self.generated += 1;
        true
    }

    fn offer(
        &mut self,
        kind: GoodKind,
        id: &str,
        variant: u8,
        quantity: Quantity,
        multiplier: f32,
        limit: Option<&DropLimit>,
    ) -> bool {
        let spec = pool_item(self.data, kind, id, variant, quantity);
        self.spawn(spec, multiplier, limit)
    }

    fn chance(&mut self, chance: f32) -> bool {
        chance >= 1. || self.rng.f32() < chance
    }

    fn release(&mut self, id: &'static str, count: u8) {
        let ambush = Ambush {
            source: self.source,
            id,
            count,
            difficulty: self.difficulty,
            center: self.center,
        };
        match &mut self.destination {
            Destination::Current(commands) => {
                commands.write_message(ambush);
            }
            Destination::Previous(_, pending) => **pending = Some(ambush),
        }
    }

    fn ambush(&mut self, fridge: bool) {
        let id = if !fridge {
            if self.chance(0.6) { "tarakan" } else { "rat" }
        } else if self.chance(0.4) {
            "tarakan"
        } else if self.rng.bool() {
            "rat"
        } else {
            "bloat"
        };
        self.release(id, 1);
    }

    /// Unit.dropLoot is evaluated once at defeat. Levelled supplies, fixed
    /// components and fallback choices use the same Item and limit semantics
    /// as container rolls, independently of any equipped item.
    pub(super) fn resident(&mut self, obj: &crate::room::Object, area: &LootPools) {
        use crate::pip_data::{DropSource, RollCondition};
        let data = self.data;
        let hero = obj.actor.as_ref().is_some_and(|a| a.hero > 0);
        let mut success = false;
        for roll in data.resident_loot.get(&obj.id).into_iter().flatten() {
            match roll.condition {
                RollCondition::Hero if !hero => continue,
                RollCondition::Miss if success => continue,
                _ => {}
            }
            success = match &roll.source {
                DropSource::Group(group) => self.draw(area, roll.chance, group),
                DropSource::Item { id, max_stack: 1 } => {
                    self.fixed(&data.resident_items, roll.chance, id)
                }
                DropSource::Item { id, max_stack } => {
                    let count = u32::from(self.rng.u8(1..=*max_stack));
                    self.chance(roll.chance)
                        && self.offer(GoodKind::Item, id, 0, Quantity::Fixed(count), 1., None)
                }
            };
        }
        let treasure = self.stats.bonuses.value("dropTre", 0.) * obj.defeat_xp() as f32 / 4000.;
        if treasure > 0. {
            self.gem(&data.resident_items, treasure);
        }
    }

    fn fixed(&mut self, pools: &LootPools, chance: f32, id: &str) -> bool {
        if !self.chance(chance) {
            return false;
        }
        let (count, limit) = &pools.fixed[id];
        self.offer(
            GoodKind::Item,
            id,
            0,
            Quantity::Fixed(*count),
            1.,
            limit.as_ref(),
        )
    }

    /// LootGen passes a floating-point amount to newLoot's int argument.
    fn stack(&mut self, chance: f32, id: &str, base: f32, spread: f32) {
        let count = (base + self.rng.f32() * spread) as u32;
        if self.chance(chance) {
            self.offer(GoodKind::Item, id, 0, Quantity::Fixed(count), 1., None);
        }
    }

    pub(super) fn draw(&mut self, pools: &LootPools, chance: f32, group: &str) -> bool {
        self.draw_stack(pools, chance, group, None)
    }

    fn draw_stack(
        &mut self,
        pools: &LootPools,
        chance: f32,
        group: &str,
        count: Option<u32>,
    ) -> bool {
        if !self.chance(chance) {
            return false;
        }
        // A stage may have no eligible members, even on the unlevelled retry.
        let Some(choices) = pools.groups.get(group) else {
            return false;
        };
        let selected = roll_group(choices, group, self.difficulty, self.rng);
        let Some(item) = selected else { return false };
        self.offer(
            if group == "uniq" {
                GoodKind::Weapon
            } else {
                GoodKind::Item
            },
            &item.id,
            item.variant,
            Quantity::Fixed(count.unwrap_or(item.count)),
            1.,
            item.limit.as_ref(),
        )
    }

    fn draw_weapon(
        &mut self,
        pools: &LootPools,
        chance: f32,
        worth: u8,
        condition: Quantity,
    ) -> bool {
        if !self.chance(chance) {
            return false;
        }
        let Some(choices) = pools.groups.get("weapon") else {
            return false;
        };
        let mut quality = 1.;
        let mut select = |worth| {
            let base = 1. + self.difficulty / 4.;
            let level = (base + self.rng.f32() * 2. - 1.).max(1.);
            weighted(choices, level, worth, self.rng)
        };
        // Each failed constraint halves durability before the breakage penalty.
        let mut selected = select(Some(worth));
        if selected.is_none() {
            quality *= 0.5;
            selected = select(None);
        }
        if selected.is_none() {
            quality *= 0.5;
            selected = weighted(choices, f32::INFINITY, None, self.rng);
        }
        let Some(item) = selected else { return false };
        self.offer(
            GoodKind::Weapon,
            &item.id,
            item.variant,
            condition,
            quality,
            item.limit.as_ref(),
        )
    }

    fn gem(&mut self, pools: &LootPools, chance: f32) {
        let id = self.rng.choice(["gem1", "gem2", "gem3"]).unwrap();
        self.fixed(pools, chance, id);
    }

    #[cfg(feature = "client")]
    fn remark(&mut self, full_above: usize) {
        if matches!(self.destination, Destination::Current(_))
            && !(2..=full_above).contains(&self.generated)
            && fastrand::bool()
        {
            let key = if self.generated > full_above {
                "full"
            } else {
                "empty"
            };
            self.remark = Some(key);
        }
    }

    pub(super) fn open(
        &mut self,
        pool: ContainerPool,
        pools: &LootPools,
        challenge: u32,
        opener: Opener,
    ) {
        use ContainerPool::*;
        self.generated = 0;
        let level = self.difficulty.min(20.);
        match pool {
            Specalc | Speclp => {
                self.fixed(
                    pools,
                    1.,
                    if matches!(pool, Speclp) {
                        "lp_item"
                    } else {
                        "alc7"
                    },
                );
                self.gem(pools, 1.);
            }
            Specweap => {
                // LootGen.lootCont only excludes upgraded models. The player
                // may already own the ordinary version and still get its upgrade.
                let mut missing = pools.groups["specweap"].iter().filter(|item| {
                    let id = opener
                        .catalog
                        .find(GoodKind::Weapon, &item.id, item.variant);
                    id.is_some_and(|id| opener.bag.owned_variant(id) != Some(id))
                });
                let count = missing.clone().count();
                if count == 0 {
                    self.draw(pools, 1., "uniq");
                } else {
                    // Named upgrades are pristine. Only the fallback uses
                    // the ordinary unique pool's random condition tier.
                    let item = missing.nth(self.rng.usize(..count)).unwrap();
                    self.offer(
                        GoodKind::Weapon,
                        &item.id,
                        item.variant,
                        Quantity::Pristine,
                        1.,
                        None,
                    );
                }
            }
            Case => self.stack(0.9, "money", 5., 20. * (level * 0.11 + 1.)),
            Ammo => {
                for chance in [0.7, 0.25, 0.15] {
                    self.draw(pools, chance, "a");
                }
                if self.stats.bonuses.value("freel", 0.) > 0. {
                    self.draw(pools, 0.7, "a");
                }
            }
            Expl => {
                for _ in 0..self.rng.u8(0..=3) {
                    self.draw(pools, 1., "e");
                }
                self.draw(pools, 0.5, "compe");
                if self.stats.bonuses.value("freel", 0.) > 0. {
                    self.draw(pools, 0.5, "e");
                }
            }
            Bigexpl => {
                for _ in 0..self.rng.u8(3..=6) {
                    self.draw(pools, 1., "e");
                }
                if self.stats.bonuses.value("freel", 0.) > 0. {
                    self.draw(pools, 0.5, "e");
                }
                self.draw(pools, 0.5, "compe");
            }
            Cryo => {
                for _ in 0..self.rng.u8(1..=3) {
                    self.fixed(pools, 1., "pcryo");
                }
                self.fixed(pools, 0.5, "gel");
            }
            Robocell => {
                self.draw(pools, 1., "compm");
            }
            Trash | Food => {
                if pools.biome == 0 {
                    self.fixed(pools, 0.25, "radcookie");
                }
                if self.chance(0.25) {
                    self.ambush(false);
                } else if matches!(pool, Trash) {
                    let extra = if self.stats.bonuses.value("barahlo", 0.) > 0. {
                        2
                    } else {
                        0
                    };
                    for _ in 0..self.rng.u8(1..=2) + extra {
                        self.draw(pools, 1., "stuff");
                    }
                    self.stack(0.4, "money", 5., 10. * (level * 0.1 + 1.));
                } else {
                    self.draw(pools, 0.8, "food");
                    self.draw(pools, 0.5, "stuff");
                    self.stack(0.2, "herbs", 1., 6.);
                    self.draw(pools, 0.05, "co");
                }
            }
            Fridge => {
                self.fixed(pools, 0.5, "sparklecola");
                self.fixed(pools, 0.5, "sars");
                self.fixed(pools, 0.1, "radcola");
                if self.chance(0.2) {
                    self.ambush(true);
                } else {
                    for _ in 0..self.rng.u8(1..=2) {
                        self.draw(pools, 1., "food");
                    }
                    self.stack(0.3, "herbs", 1., 6.);
                }
            }
            Bloat => self.release("bloat", 1),
            Cup => {
                self.stack(0.06, "pin", 1., 3.);
                self.stack(0.3, "money", 0., 20.);
                self.draw(pools, 0.25, "compa");
                self.draw(pools, 0.75, "stuff");
                for id in ["kombu_comp", "antirad_comp", "antihim_comp"] {
                    self.fixed(pools, 0.2, id);
                }
            }
            Instr | Instr2 => {
                let first = matches!(pool, Instr);
                let (compa, compw, paint) = if first {
                    (0.85, 0.7, 0.5)
                } else {
                    (0.75, 0.4, 0.2)
                };
                self.stack(0.1, "pin", 1., 5.);
                if !self.draw_weapon(pools, 0.35, 2, Quantity::Fixed(1)) {
                    self.fixed(pools, 0.5, "rep");
                }
                self.draw(pools, compa, "compa");
                self.draw(pools, compw, "compw");
                if first {
                    self.draw(pools, 0.1, "compe");
                }
                self.draw(pools, 0.5, "compm");
                self.draw(pools, paint, "paint");
                if self.stats.bonuses.value("barahlo", 0.) > 0. {
                    self.draw(pools, compa, "compa");
                    self.draw(pools, compw, "compw");
                    if first {
                        self.draw(pools, 0.1, "compe");
                    }
                    self.draw(pools, 0.1, "compe");
                    self.draw(pools, 0.5, "compa");
                }
            }
            Wbattle => {
                if !self.draw(pools, 0.04, "uniq") {
                    let worth = if self.chance((level / 5.).min(0.7)) {
                        4
                    } else {
                        3
                    };
                    self.draw_weapon(pools, 1., worth, Quantity::Fixed(1));
                }
                self.draw(pools, 0.8, "a");
                if self.stats.bonuses.value("freel", 0.) > 0. {
                    self.draw(pools, 0.5, "a");
                }
                self.fixed(pools, 0.1, "stealth");
                if self.stats.bonuses.value("barahlo", 0.) > 0. {
                    self.fixed(pools, 0.1, "intel_comp");
                }
            }
            Wbig => {
                if !self.draw(pools, 0.08, "uniq") {
                    let worth = if self.rng.bool() { 5 } else { 4 };
                    self.draw_weapon(pools, 1., worth, Quantity::Fixed(1));
                }
                for group in ["e", "a"] {
                    let count = self.rng.u32(0..4);
                    self.draw_stack(pools, 0.5, group, Some(count));
                }
                if self.stats.bonuses.value("freel", 0.) > 0. {
                    self.draw(pools, 0.5, "a");
                }
                if self.stats.bonuses.value("barahlo", 0.) > 0. {
                    self.fixed(pools, 0.5, "intel_comp");
                }
            }
            Med => {
                self.stack(0.05, "pin", 1., 2.);
                for _ in 0..self.rng.u8(0..=2) {
                    self.draw(pools, 1., "med");
                }
                self.draw(pools, 0.25, "him");
                self.fixed(pools, 0.03, "firstaid");
                self.fixed(pools, 0.05, "potHP");
                self.fixed(pools, 0.25, "gel");
            }
            Med2 => {
                self.fixed(pools, 0.75, "potHP");
                for _ in 0..self.rng.u8(1..=3) {
                    self.draw(pools, 1., "med");
                }
                self.draw(pools, 1., "him");
                for id in ["firstaid", "doctor", "surgeon"] {
                    self.fixed(pools, 0.5, id);
                }
                self.fixed(pools, 0.8, "gel");
            }
            Info => {
                if pools.fixed.contains_key("datast") {
                    self.fixed(pools, 1., "datast");
                } else if !self.fixed(pools, 0.25, "disc") {
                    self.fixed(pools, 1., "data");
                }
                self.draw(pools, 0.5, "compm");
            }
            Table => {
                self.stack(0.1, "pin", 1., 3.);
                if !self.draw(pools, 0.08, "book") {
                    self.stack(0.5, "money", 5. + 3. * level, 50.);
                }
                self.draw(pools, 0.1, "food");
                self.draw_weapon(pools, 0.13, 3, Quantity::Pristine);
                self.draw(pools, 0.3, "a");
                self.fixed(pools, 0.1, "dart");
                self.fixed(pools, 0.1, "app");
                self.draw(pools, 0.04, "scheme");
                self.draw(pools, 0.25, "food");
                self.draw(pools, 0.08, "co");
                self.fixed(pools, 0.1, "potm1");
            }
            Filecab => {
                self.stack(0.1, "pin", 1., 3.);
                self.stack(0.5, "money", 0., 20.);
                self.fixed(pools, 0.1, "app");
                self.draw(pools, 0.02, "scheme");
                self.draw(pools, 0.08, "co");
            }
            Book | Bibl => {
                if !self.draw(pools, 0.3, "book") {
                    self.fixed(pools, 1., "lbook");
                }
                self.gem(pools, 0.1);
                self.draw(pools, 0.25, "scheme");
                self.draw(pools, 0.3, "co");
                if matches!(pool, Bibl) {
                    self.fixed(pools, 0.5, "book_cm");
                }
            }
            Chest => {
                self.stack(0.1, "pin", 1., 5.);
                self.draw_weapon(pools, 0.2, 3, Quantity::Fixed(2));
                self.stack(0.2, "bit", 2. + 7. * level, 50.);
                self.gem(pools, 0.3);
                self.draw(pools, 0.25, "compa");
                self.draw(pools, 0.03, "book");
                self.draw(pools, 0.5, "a");
                self.draw(pools, 0.03, "scheme");
                #[cfg(feature = "client")]
                self.remark(5);
            }
            RandomSafe if self.chance(0.05) => {
                self.release("bloat", SAFE_SWARM);
            }
            Safe | RandomSafe | PrizeSafe => {
                // Interact computes allDif before the trial clears the
                // lock and trap. Ordinary safes always use a fixed 50.
                let bonus = if matches!(pool, PrizeSafe) {
                    challenge as f32
                } else {
                    50.
                };
                self.draw(pools, bonus / 100., "uniq");
                self.fixed(pools, 0.1 + bonus / 100., "sphera");
                self.fixed(pools, 0.2 + bonus / 200., "stealth");
                self.gem(pools, 0.25 + bonus / 100.);
                self.draw(pools, 0.2, "med");
                self.fixed(pools, 0.25, "retr");
                self.fixed(pools, 0.1, "runa");
                self.fixed(pools, 0.1, "reboot");
                self.draw(pools, 0.2 + bonus / 100., "book");
                self.draw(pools, 0.1 + bonus / 100., "compp");
                self.stack(1., "bit", 2. + 4. * level, (bonus + 10.) * 8.);
                self.draw(pools, 0.1 + bonus / 300., "scheme");
                self.fixed(pools, 0.25, "potMP");
                self.fixed(pools, 0.1, "potHP");
                if !self.fixed(pools, 0.4, "potm2") {
                    self.fixed(pools, 0.3, "potm3");
                }
                if self.generated == 0 {
                    self.gem(pools, 1.);
                }
                #[cfg(feature = "client")]
                self.remark(6);
            }
        }
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled loot tables"]
fn metal_finds_start_at_rest_on_the_actual_surface() {
    let pip = &crate::content::PIP;
    let stats = Vitals::new(pip.physiology);
    let mut room = crate::creature::tests::arena();
    room.region = "random_plant".into();
    for tile in &mut room.tiles[..8] {
        tile.cut = 1;
    }
    let mut rng = fastrand::Rng::with_seed(1);
    let find = (0..16)
        .find_map(|_| detected_metal(&room, 3., pip, &stats, &mut rng))
        .unwrap();
    assert_eq!(find.feet.y, 0.75);
    assert!(find.grounded && !find.ejected);
    assert_eq!((find.velocity, find.angular_velocity), (Vec2::ZERO, 0.));
    room.tiles.fill(default());
    assert!(boxes::pickup_support(&room, vec2(2.5, 3.), find.size).is_none());
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled container tables"]
fn special_weapon_cache_gives_pristine_upgrades_until_the_set_is_complete() {
    let (catalog, pip) = crate::content::inventory_tables();
    let pools = &pip.loot_pools["bunker"];
    let stats = Vitals::new(pip.physiology);
    let mut bag = Inventory::default();
    let mut rng = fastrand::Rng::with_seed(10);
    let total = pools.groups["specweap"].len();
    for index in 0..=total {
        let mut drops = Vec::new();
        Search::new(
            &mut rng,
            (index, Vec2::ZERO),
            (pools.difficulty, 3.),
            &mut BTreeMap::new(),
            pip,
            &stats,
            Destination::Previous(&mut drops, &mut None),
        )
        .open(
            ContainerPool::Specweap,
            pools,
            0,
            Opener {
                stats: &stats,
                bag: &bag,
                catalog,
            },
        );
        let drop = drops.pop().unwrap();
        assert_eq!(drop.variant, 1);
        if index == total {
            assert!((0.6..=0.85).contains(&drop.condition));
        } else {
            let id = catalog.find(drop.kind, &drop.id, drop.variant).unwrap();
            assert_eq!(bag.owned_variant(id), None);
            assert_eq!(drop.condition, 1.);
            bag.take(catalog, id, Default::default()).unwrap();
        }
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
fn loot_limits_restore_only_collected_stacks_and_surviving_rolls() {
    let mut pip = PipData::default();
    pip.resident_items.fixed.insert(
        "repair".into(),
        (
            1,
            Some(DropLimit {
                name: "book".into(),
                multiplier: 1.,
                maximum: 0,
            }),
        ),
    );
    let spec = LootSpec {
        origin: Default::default(),
        kind: GoodKind::Item,
        id: "repair".into(),
        variant: 0,
        quantity: Quantity::Fixed(2),
        fall_sound: String::new(),
        size: [1., 1.],
    };
    let mut rng = fastrand::Rng::with_seed(1);
    let mut book = Drop::spill(spec.clone(), Vec2::ZERO, &mut rng);
    book.origin = LootOrigin::Limited("book".into());
    let discarded = Drop::discarded(spec, Vec2::ZERO, &mut rng);
    let mut loaded = Journey::default();
    loaded.campaign.write().book_drops.insert("book".into(), 5);
    journey::record_limited_pickup(&mut loaded.campaign.write().triggers, "book");
    assert!(loaded.campaign.read().triggers.contains("book"));
    journey::record_limited_pickup(&mut loaded.campaign.write().triggers, "book");
    assert!(!loaded.campaign.read().triggers.contains("book"));
    assert_eq!(loaded.campaign.read().book_drops["book"], 5);
    // Two unclaimed books belonged to a discarded map. One remains
    // on the saved floor, and two have been collected.
    let mut floor = [book, discarded];
    floor[1].origin = LootOrigin::Limited("unknown".into());
    loaded.restore_loot_limits(&pip, &mut floor, default());
    assert!(matches!(floor[1].origin, LootOrigin::Ordinary));
    assert_eq!(floor[1].count, 2);
    assert_eq!(loaded.campaign.read().book_drops["book"], 3);
    assert_eq!(loaded.trigger_value("book"), 2);
    loaded.restore_loot_limits(&pip, &mut [], default());
    assert_eq!(loaded.campaign.read().book_drops["book"], 2);
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires compiled container tables"]
fn books_share_one_limit_and_restore_without_becoming_discardable() {
    let (catalog, pip) = crate::content::inventory_tables();
    let region = crate::content::test_land("surf");
    let room = &region.rooms[&[2, 1, 0]];
    let pools = &pip.loot_pools[room.loot_region()];
    let stats = Vitals::new(pip.physiology);
    let mut world = World::new();
    let mut counts = BTreeMap::new();
    {
        let mut commands = world.commands();
        let mut rng = fastrand::Rng::with_seed(10);
        let mut search = Search::new(
            &mut rng,
            (0, Vec2::splat(5.)),
            (pools.difficulty, 3.),
            &mut counts,
            pip,
            &stats,
            Destination::Current(&mut commands),
        );
        // Compare prior count with 3 * 1.4 before incrementing.
        for attempt in 0..6 {
            assert_eq!(search.draw(pools, 1., "book"), attempt < 5);
        }
    }
    world.flush();
    assert_eq!(counts["book"], 5);
    let mut items = world.query::<&Drop>();
    assert_eq!(items.iter(&world).count(), 5);
    let mut floor = Vec::new();
    for book in items.iter(&world) {
        assert!(!pip.floor.contains_key(&book.id));
        let restored = DropSave::snapshot(book)
            .restore(room, catalog, pip)
            .unwrap();
        assert_eq!(restored.size, book.size);
        assert_eq!(restored.fall_sound, book.fall_sound);
        assert!(matches!(&restored.origin, LootOrigin::Limited(name) if name == "book"));
        floor.push(restored);
    }
    let mut loaded = Journey::default();
    loaded.restore_loot_limits(pip, &mut floor, default());
    assert_eq!(loaded.campaign.read().book_drops["book"], 5);
    assert_eq!(loaded.trigger_value("book"), 0);
}
