//! Inventory counters use the same reference clock as the character controller.
//! Menu actions can queue a change while only the fixed schedule transfers items.
use crate::{
    catalog::{Catalog, Id, Kind},
    input::{Action, ApplyControls, Controls},
    inventory::{Inventory, advance_switches},
    pip_data::{Entry, PipData},
    play::{AttackStep, Cue, Focus, SpatialCue, ranged::Aim},
    room::REFERENCE_HZ,
};
use bevy::prelude::*;
use std::collections::BTreeMap;

pub(crate) struct MagazinePlugin;

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct MagazineStep;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttackError {
    Busy,
    Reloading,
    Empty,
    Disabled,
    Broken,
    Misfire,
    Jammed,
}

pub(crate) enum FirePhase {
    Pull(f32),
    FollowUp(f32),
}

impl Plugin for MagazinePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PostStartup, initialize)
            // Settle pickups before a following frame can open a paused menu.
            .add_systems(FixedPostUpdate, initialize)
            .add_systems(
                FixedUpdate,
                (
                    sync_held
                        .in_set(MagazineStep)
                        .after(ApplyControls)
                        .after(advance_switches),
                    // UnitPlayer.control checks attack before processing R.
                    tick.after(MagazineStep).after(AttackStep),
                ),
            )
            .add_systems(Update, feedback);
    }
}

#[derive(Debug, Clone, Copy)]
struct Counter {
    ammo: Id,
    amount: u32,
    charge: f32,
    jammed: bool,
}

#[derive(Debug, Clone)]
struct Reload {
    gear: Id,
    target: Id,
    duration: f32,
    elapsed: f32,
}

impl Reload {
    const TAIL: f32 = 10.;

    fn transfer(&self) -> f32 {
        self.duration - Self::TAIL
    }
}

#[derive(Debug, Default, Clone)]
struct ReloadKey {
    frames: f32,
    released: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum ReloadAction {
    Load,
    Unload,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WeaponCue {
    Reload(Id),
    Failure(Id),
}

impl ReloadKey {
    fn step(&mut self, controls: &Controls, ticks: f32) -> Option<ReloadAction> {
        // UnitPlayer.control returns before checking R during a cover
        // turn. Weapon.actions still advances a reload already in progress.
        if controls.suppressed() {
            return None;
        }
        let held = controls.held(Action::Reload);
        let pressed = controls.pressed(Action::Reload);
        let released = std::mem::take(&mut self.released);
        // attackForever ends an existing gesture through the key-up branch.
        // Losing focus clears input without generating a release.
        let tap = self.frames < 10.
            && (self.frames > 0. || pressed)
            && (controls.released(Action::Reload)
                || !held && (released || controls.compulsion.is_some()));
        if pressed || !held {
            self.frames = 0.;
        }
        if held && self.frames < 30. {
            self.frames += ticks;
            if self.frames >= 30. {
                return Some(ReloadAction::Unload);
            }
        }
        tap.then_some(ReloadAction::Load)
    }
}

#[derive(Debug, Default, Clone)]
pub(crate) struct Magazines {
    counters: BTreeMap<Id, Counter>,
    pending: Vec<(Id, Option<Id>)>,
    // The recovering weapon owns the trigger while its time is positive.
    // Keep an overshoot for one step so immediate repeats retain their cadence.
    recovery: Option<(Id, f32)>,
    change: Option<Reload>,
    choice: Option<(Id, Id)>,
    key: ReloadKey,
    equipped: Option<Id>,
    cues: Vec<WeaponCue>,
    notice: Option<(&'static str, Option<Id>)>,
}

impl Magazines {
    fn recover(&mut self, gear: Id, frames: f32) {
        let carry = self.recovery.map_or(0., |(_, left)| left.min(0.));
        self.recovery = Some((gear, (frames + carry).max(0.)));
    }

    fn advance_recovery(&mut self, ticks: f32) -> f32 {
        if let Some((_, left)) = &mut self.recovery
            && *left > 0.
        {
            *left -= ticks;
            (-*left).max(0.)
        } else {
            self.recovery = None;
            ticks
        }
    }

    // Catalog ids alone do not encode a capacity. Resolve settings when the
    // compiled PipData is available, once per newly acquired instance.
    pub(crate) fn register(&mut self, id: Id, previous: Option<Id>) {
        // An upgrade keeps the same weapon and ammunition family. A pending
        // choice or reload must follow the variant without restarting it.
        if let Some(old) = previous {
            if let Some((gear, _)) = &mut self.choice
                && *gear == old
            {
                *gear = id;
            }
            if let Some(reload) = &mut self.change
                && reload.gear == old
            {
                reload.gear = id;
            }
        }
        self.pending.push((id, previous));
    }
}

#[cfg(feature = "client")]
pub(crate) mod save {
    use super::*;
    use crate::{catalog::Role, inventory::ItemKey};
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Serialize, Deserialize)]
    pub(crate) struct LoadSave {
        pub ammo: ItemKey,
        pub amount: u32,
    }

    impl Magazines {
        pub(crate) fn save_load(&self, catalog: &Catalog, mut id: Id) -> Option<LoadSave> {
            // A pickup can precede FixedPostUpdate. An upgrade still has its
            // counter under the previous variant until initialize runs.
            for &(new, previous) in self.pending.iter().rev() {
                if new == id {
                    id = previous?;
                }
            }
            self.counters.get(&id).map(|counter| LoadSave {
                ammo: ItemKey::new(catalog, counter.ammo),
                amount: counter.amount,
            })
        }

        pub(crate) fn restore_load(
            &mut self,
            catalog: &Catalog,
            data: &PipData,
            id: Id,
            saved: Option<LoadSave>,
        ) -> Result<(), String> {
            let def = catalog.get(id);
            let entry = data.entry(def);
            let uses_ammo =
                def.role == Role::Equipment && catalog.find(Kind::Item, &entry.ammo, 0).is_some();
            let Some(load) = saved else {
                if uses_ammo {
                    self.register(id, None);
                }
                return Ok(());
            };
            let ammo = load.ammo.resolve(catalog, data)?;
            let item = catalog.get(ammo);
            if !uses_ammo
                || item.role.kind() != Kind::Item
                || data.entry(item).base != entry.ammo
                || load.amount > entry.magazine(def.variant).capacity
            {
                return Err(format!("invalid ammunition for {}", def.name));
            }
            self.counters.insert(
                id,
                Counter {
                    ammo,
                    amount: load.amount,
                    charge: 0.,
                    jammed: false,
                },
            );
            Ok(())
        }
    }
}

impl Inventory {
    /// A new workshop weapon includes a full magazine. Upgrades retain
    /// the existing counter and ordinary pickups use loose ammunition.
    pub(crate) fn load_crafted_weapon(&mut self, catalog: &Catalog, data: &PipData, id: Id) {
        self.initialize_counters(catalog, data);
        if let Some(counter) = self.magazines.counters.get_mut(&id) {
            let def = catalog.get(id);
            counter.amount = data.entry(def).magazine(def.variant).capacity;
        }
    }

    fn initialize_counters(&mut self, catalog: &Catalog, data: &PipData) {
        for (id, previous) in self.magazines.pending.drain(..) {
            let def = catalog.get(id);
            let entry = data.entry(def);
            let Some(ammo) = catalog.find(Kind::Item, &entry.ammo, 0) else {
                continue;
            };
            let capacity = entry.magazine(def.variant).capacity;
            let mut counter = previous
                .and_then(|old| self.magazines.counters.remove(&old))
                .unwrap_or(Counter {
                    ammo,
                    amount: 0,
                    charge: 0.,
                    jammed: false,
                });
            if entry.charge_ticks > 0 {
                counter.amount = capacity;
            }
            self.magazines.counters.insert(id, counter);
        }
    }

    pub(crate) fn attack_cooldown(&self) -> f32 {
        self.magazines.recovery.map_or(0., |(_, left)| left.max(0.))
    }

    pub(crate) fn reloading(&self) -> bool {
        self.magazines.change.is_some()
    }

    pub(crate) fn weapon_busy(&self) -> bool {
        self.reloading() || self.attack_cooldown() > 0.
    }

    // Weapon.actions keeps t_attack running even when shoot has no round
    // left. The last live shot already paid for its own interval.
    pub(crate) fn finish_empty_burst(&mut self, left: std::num::NonZeroU8, rapid: f32) {
        let (_, remaining) = self
            .magazines
            .recovery
            .as_mut()
            .expect("fired a burst round");
        *remaining += (f32::from(left.get()) + 1.) * rapid;
    }

    pub(crate) fn firing_weapon(&self) -> Option<Id> {
        self.magazines
            .recovery
            .and_then(|(gear, left)| (left > 0.).then_some(gear))
    }

    // Weapon.setNull cancels work, keeping any transfer already completed.
    pub(crate) fn reset_action(&mut self) {
        self.magazines.choice = None;
        self.magazines.change = None;
        self.magazines.recovery = None;
    }

    // Unit.teleport calls setNull on the main weapon, not on G and T.
    pub(crate) fn reset_primary(&mut self) {
        if self
            .firing_weapon()
            .is_none_or(|id| self.held() == Some(id))
        {
            self.reset_action();
        } else {
            self.magazines.change = None;
        }
    }

    fn sync_recovery(&mut self, attached: bool) {
        let held = self.held();
        if self
            .magazines
            .change
            .as_ref()
            .is_some_and(|c| Some(c.gear) != held)
        {
            self.magazines.change = None;
        }
        if let Some(id) = self.firing_weapon() {
            // changeWeaponNow sets the newly attached weapon to idle. The
            // previous weapon continues ticking only if still on a quick hand.
            let primary = held == Some(id);
            if primary && attached
                || !primary && ![self.slot(29), self.slot(30)].contains(&Some(id))
            {
                self.magazines.recovery = None;
            }
        }
    }

    /// WThrow pays from the carried stack, keeping the selected slot
    /// after the last use. The trigger, not the stack, knows if this was
    /// a primary throw or a shortcut during a switch.
    pub(crate) fn try_toss(
        &mut self,
        gear: Id,
        item: Id,
        rapid: f32,
        train: bool,
    ) -> Result<(), AttackError> {
        if self.weapon_busy() {
            return Err(AttackError::Busy);
        }
        if self.quantity(item) == 0 {
            return Err(AttackError::Empty);
        }
        if !train {
            self.consume_one(item);
        }
        self.magazines.recover(gear, rapid);
        Ok(())
    }

    /// WMagic uses a resource cost instead of an ammunition counter.
    pub(crate) fn reserve_cast(&mut self, gear: Id, rapid: f32) -> Result<(), AttackError> {
        // The caller checks switching on primary casts only. Both shortcut
        // slots still share the weapon's reload and attack clocks.
        if self.weapon_busy() {
            return Err(AttackError::Busy);
        }
        self.magazines.recover(gear, rapid);
        Ok(())
    }

    pub(crate) fn check_condition(&mut self, gear: Id) -> Result<(), AttackError> {
        if self.held() != Some(gear) || self.is_switching() {
            return Err(AttackError::Busy);
        }
        if self.durability(gear) == Some(0.) {
            self.magazines.notice = Some(("info/brokenWeapon", Some(gear)));
            return Err(AttackError::Broken);
        }
        Ok(())
    }

    /// One attempt at the emission point. Only Ok spends a unit of condition
    /// and the configured stock cost. The caller owns input repeat and visuals.
    pub(crate) fn try_attack(
        &mut self,
        catalog: &Catalog,
        data: &PipData,
        gear: Id,
        phase: FirePhase,
        training: bool,
        bonuses: &crate::progression::Bonuses,
    ) -> Result<(), AttackError> {
        self.pay_round(catalog, data, gear, phase, training, Some(bonuses))?;
        self.wear(catalog, data, gear, 1, training);
        Ok(())
    }

    // WClub spends power once at the start, then uses that cell's modifiers
    // for the entire stroke. Only contacts wear the tool.
    pub(crate) fn spend_charge<'a>(
        &mut self,
        catalog: &Catalog,
        data: &'a PipData,
        gear: Id,
        cooldown: f32,
        training: bool,
    ) -> Result<&'a Entry, AttackError> {
        let ammo = self.pay_round(
            catalog,
            data,
            gear,
            FirePhase::Pull(cooldown),
            training,
            None,
        )?;
        Ok(data.entry(catalog.get(ammo)))
    }

    fn pay_round(
        &mut self,
        catalog: &Catalog,
        data: &PipData,
        gear: Id,
        phase: FirePhase,
        training: bool,
        firearm: Option<&crate::progression::Bonuses>,
    ) -> Result<Id, AttackError> {
        // Weapon.actions finishes dkol while the barrel is still attached.
        // A requested reload waits for the last shot's recovery.
        let cooldown = match phase {
            FirePhase::Pull(ticks) => {
                self.check_condition(gear)?;
                if self.reloading() {
                    return Err(AttackError::Busy);
                }
                ticks
            }
            FirePhase::FollowUp(ticks) if self.held() == Some(gear) => ticks,
            FirePhase::FollowUp(_) => return Err(AttackError::Busy),
        };
        self.initialize_counters(catalog, data);
        let def = catalog.get(gear);
        let entry = data.entry(def);
        let Some(counter) = self.magazines.counters.get(&gear).copied() else {
            self.magazines.notice = Some(("info/disWeapon", None));
            return Err(AttackError::Disabled);
        };
        let cost = entry.magazine(def.variant).cost;
        // Weapon.attack checks stock first. An empty click requests a reload
        // even during recovery. With stock left, a held click stays live.
        if counter.amount < cost {
            return Err(if self.reload(catalog, data, None) {
                AttackError::Reloading
            } else {
                AttackError::Empty
            });
        }
        if counter.jammed && firearm.is_some() {
            let info = if entry.circuit {
                "info/weaponCircuit"
            } else {
                "info/weaponJammed"
            };
            self.magazines.notice = Some((info, None));
            self.magazines.cues.push(WeaponCue::Failure(gear));
            self.reload(catalog, data, None);
            return Err(AttackError::Jammed);
        }
        if self.attack_cooldown() > 0. {
            return Err(AttackError::Busy);
        }

        self.magazines.recover(gear, cooldown);
        if let Some(bonuses) = firearm {
            self.check_ignition(catalog, data, gear, bonuses.value("jammedMult", 1.))?;
            // Weapon.shoot uses the base class even with special ammunition.
            // A recycled round still wears the gun.
            if matches!(entry.ammo.as_str(), "batt" | "energ" | "crystal") {
                let recycle = bonuses.value("recyc", 0.);
                if recycle > 0. && fastrand::f32() < recycle {
                    return Ok(counter.ammo);
                }
            }
        }
        let active = self
            .magazines
            .counters
            .get_mut(&gear)
            .expect("active counter");
        active.jammed = false;
        active.amount -= cost;
        if training && entry.uses_reserves() {
            self.add_stack(counter.ammo, cost);
        }
        // Weapon.attack calls initReload on a single-shot weapon before
        // shoot spends the round. Its full holder rejects that request.
        Ok(counter.ammo)
    }

    // Weapon.shoot uses one roll below half condition. A persistent
    // fault is reported on the next attempt, a transient one immediately.
    fn check_ignition(
        &mut self,
        catalog: &Catalog,
        data: &PipData,
        gear: Id,
        jam_multiplier: f32,
    ) -> Result<(), AttackError> {
        let breaking = (1. - 2. * self.durability(gear).expect("held item")) * jam_multiplier;
        if breaking > 0. {
            let def = catalog.get(gear);
            let capacity = data.entry(def).magazine(def.variant).capacity;
            let roll = fastrand::f32();
            if roll < breaking / capacity.max(20) as f32 {
                self.magazines.counters.get_mut(&gear).unwrap().jammed = true;
                return Err(AttackError::Jammed);
            }
            if roll < breaking / 5. {
                // Weapon.shoot tests rapid, even on the last shot of a burst
                // whose recovery includes an extra interval.
                if data
                    .ranged_emitter(def)
                    .is_some_and(|(spec, _)| spec.rapid > 5.)
                {
                    self.magazines.notice = Some(("info/misfire", None));
                }
                self.magazines.cues.push(WeaponCue::Failure(gear));
                return Err(AttackError::Misfire);
            }
        }
        Ok(())
    }

    pub fn loaded(&self, id: Id) -> u32 {
        self.magazines.counters.get(&id).map_or(0, |c| c.amount)
    }

    pub fn ammo_id(&self, id: Id) -> Option<Id> {
        self.magazines.counters.get(&id).map(|c| c.ammo)
    }

    pub(crate) fn jammed(&self, id: Id) -> bool {
        self.magazines.counters.get(&id).is_some_and(|c| c.jammed)
    }

    pub fn reload_progress(&self) -> Option<f32> {
        self.magazines
            .change
            .as_ref()
            .map(|c| c.elapsed / c.duration)
    }

    pub(crate) fn cancel_ammo_choice(&mut self) {
        self.magazines.choice = None;
    }

    #[cfg(feature = "client")]
    pub(crate) fn selected_ammo(&self) -> Option<Id> {
        let gear = self.selected()?;
        self.magazines
            .choice
            .filter(|&(weapon, _)| weapon == gear)
            .map(|(_, id)| id)
            .or_else(|| {
                self.magazines
                    .change
                    .as_ref()
                    .filter(|r| r.gear == gear)
                    .map(|r| r.target)
            })
            .or_else(|| self.ammo_id(gear))
    }

    // One choice for the selected weapon. Nothing is transferred or played
    // until the simulation resumes and that hand actually attaches.
    pub(crate) fn choose_ammo(&mut self, catalog: &Catalog, data: &PipData, id: Id) {
        let Some(gear) = self.selected() else { return };
        self.initialize_counters(catalog, data);
        let Some(counter) = self.magazines.counters.get(&gear) else {
            return;
        };
        if !Self::compatible(catalog, data, gear, id) {
            self.magazines.notice = Some(("info/imprAmmo", Some(id)));
            return;
        }
        if self
            .magazines
            .change
            .as_ref()
            .is_some_and(|r| r.gear == gear && r.target == id)
        {
            self.cancel_ammo_choice();
            return;
        }
        let def = catalog.get(gear);
        let entry = data.entry(def);
        let mag = entry.magazine(def.variant);
        if mag.capacity == 0 || entry.charge_ticks > 0 {
            return;
        }
        // The rounds already in the gun remain a valid choice even without
        // reserves. Re-selecting them can undo a pending type change.
        if id != counter.ammo && self.quantity(id) < mag.cost {
            return;
        }
        self.magazines.choice = Some((gear, id));
    }

    fn compatible(catalog: &Catalog, data: &PipData, gear: Id, target: Id) -> bool {
        let item = catalog.get(target);
        item.role.kind() == Kind::Item
            && data.entry(item).base == data.entry(catalog.get(gear)).ammo
    }

    fn commit_ammo(&mut self, catalog: &Catalog, data: &PipData) {
        let Some((gear, target)) = self.magazines.choice else {
            return;
        };
        if self.selected() != Some(gear) {
            self.cancel_ammo_choice();
        } else if self.held() == Some(gear) {
            self.cancel_ammo_choice();
            self.reload(catalog, data, Some(target));
        }
    }

    pub fn reload(&mut self, catalog: &Catalog, data: &PipData, ammo_id: Option<Id>) -> bool {
        let Some(gear) = self.held() else {
            return false;
        };
        self.initialize_counters(catalog, data);
        let Some(counter) = self.magazines.counters.get(&gear) else {
            return false;
        };
        let def = catalog.get(gear);
        let entry = data.entry(def);
        let mag = entry.magazine(def.variant);
        let target = ammo_id.unwrap_or(counter.ammo);
        if !counter.jammed && (mag.capacity == 0 || entry.charge_ticks > 0) {
            return false;
        }
        if !Self::compatible(catalog, data, gear, target) {
            self.magazines.notice = Some(("info/imprAmmo", Some(target)));
            return false;
        }
        let current = target == counter.ammo;
        let missing = entry.uses_reserves() && self.quantity(target) < mag.cost;
        if !current && missing {
            self.magazines.notice = Some(("info/noAmmo", Some(target)));
            return false;
        }
        // A reload owns one clock and one cue. Before transfer just change
        // the destination. During recovery exchange the rounds already loaded.
        if let Some(change) = &mut self.magazines.change
            && change.gear == gear
        {
            if ammo_id.is_none() || change.target == target {
                return false;
            }
            change.target = target;
            if change.elapsed >= change.transfer() && !current {
                self.fill(catalog, data, gear, target);
            }
        } else if !counter.jammed && current && (counter.amount >= mag.capacity || missing) {
            if ammo_id.is_none() && counter.amount < mag.capacity {
                self.magazines.notice = Some(("info/noAmmo", Some(target)));
            }
            return false;
        } else if mag.reload_ticks == 0 {
            self.fill(catalog, data, gear, target);
        } else {
            self.magazines.change = Some(Reload {
                gear,
                target,
                duration: f32::from(mag.reload_ticks),
                elapsed: 0.,
            });
            self.magazines.cues.push(WeaponCue::Reload(gear));
        }
        true
    }

    fn fill(&mut self, catalog: &Catalog, data: &PipData, gear: Id, target: Id) {
        let def = catalog.get(gear);
        let entry = data.entry(def);
        let capacity = entry.magazine(def.variant).capacity;
        let mut counter = self.magazines.counters[&gear];
        counter.jammed = false;
        if entry.charge_ticks > 0 {
            self.magazines.counters.insert(gear, counter);
            return;
        }
        if !entry.uses_reserves() {
            counter.amount = capacity;
        } else {
            if target != counter.ammo {
                self.add_stack(counter.ammo, counter.amount);
                counter.ammo = target;
                counter.amount = 0;
            }
            counter.amount += self.remove_up_to(target, capacity.saturating_sub(counter.amount));
        }
        self.magazines.counters.insert(gear, counter);
    }

    pub(crate) fn retire_load(&mut self, catalog: &Catalog, data: &PipData, gear: Id) {
        self.initialize_counters(catalog, data);
        if self
            .magazines
            .change
            .as_ref()
            .is_some_and(|active| active.gear == gear)
        {
            self.magazines.change = None;
        }
        if let Some(counter) = self.magazines.counters.remove(&gear)
            && data.entry(catalog.get(gear)).uses_reserves()
        {
            self.add_stack(counter.ammo, counter.amount);
        }
    }

    fn unload(&mut self, catalog: &Catalog, data: &PipData, gear: Id) {
        let Some(counter) = self.magazines.counters.get_mut(&gear) else {
            return;
        };
        let entry = data.entry(catalog.get(gear));
        if counter.amount > 0 && entry.uses_reserves() {
            let ammo = counter.ammo;
            let amount = std::mem::take(&mut counter.amount);
            self.add_stack(ammo, amount);
            self.magazines.cues.push(WeaponCue::Reload(gear));
            self.magazines.notice = Some(("info/unloadWeapon", Some(gear)));
        }
    }

    fn advance_magazine(
        &mut self,
        catalog: &Catalog,
        data: &PipData,
        gear: Id,
        ticks: f32,
        reload_mult: f32,
    ) {
        // Weapon.actions pauses transfer and charge during attack recovery.
        // Retain fractional time when a boundary falls between fixed ticks.
        let offhand = self.firing_weapon().is_some_and(|owner| owner != gear);
        let remaining = self.magazines.advance_recovery(ticks);
        let ticks = if offhand { ticks } else { remaining };
        if ticks <= 0. {
            return;
        }
        let def = catalog.get(gear);
        let entry = data.entry(def);
        if entry.charge_ticks > 0
            && let Some(counter) = self.magazines.counters.get_mut(&gear)
        {
            let capacity = entry.magazine(def.variant).capacity;
            if counter.amount < capacity {
                counter.charge += ticks;
                let period = f32::from(entry.charge_ticks);
                while counter.charge >= period && counter.amount < capacity {
                    counter.amount += 1;
                    counter.charge -= period;
                }
            }
        }
        if let Some(change) = &mut self.magazines.change {
            // Track both phases in base frames so a bonus expiring mid-reload
            // cannot repeat the transfer.
            let before = change.elapsed;
            let transfer = change.transfer();
            let tail = (Reload::TAIL * reload_mult).round().max(1.);
            let start = ((change.duration * reload_mult).round() - tail).max(1.);
            let until_transfer = (transfer - before).max(0.) * start / transfer.max(1.);
            if ticks < until_transfer {
                change.elapsed += ticks * transfer / start;
            } else {
                change.elapsed =
                    before.max(transfer) + (ticks - until_transfer) * Reload::TAIL / tail;
            }
            let target = change.target;
            let commit = before < transfer && change.elapsed >= transfer;
            if change.elapsed >= change.duration {
                self.magazines.change = None;
            }
            if commit {
                self.fill(catalog, data, gear, target);
            }
        }
    }
}

pub(crate) fn initialize(
    catalog: Res<Catalog>,
    data: Res<PipData>,
    mut players: Query<&mut Inventory>,
) {
    for mut bag in &mut players {
        if !bag.magazines.pending.is_empty() {
            bag.initialize_counters(&catalog, &data);
        }
    }
}

fn sync_held(
    mut players: Query<(&mut Inventory, &Controls)>,
    catalog: Res<Catalog>,
    data: Res<PipData>,
) {
    for (mut bag, controls) in &mut players {
        let previous = bag.magazines.equipped;
        let held = bag.held();
        if previous != held || bag.is_added() {
            bag.magazines.key = default();
            if let Some(id) = held {
                bag.remember_hand(&catalog, &data, id);
            }
        } else if bag.magazines.key.frames > 0. && controls.released(Action::Reload) {
            // Read the real edge before route_cover_input masks this step.
            bag.magazines.key.released = true;
        }
        if bag.reloading() || bag.firing_weapon().is_some() {
            bag.sync_recovery(previous != held && held.is_some());
        }
        if bag.magazines.choice.is_some() {
            bag.commit_ammo(&catalog, &data);
        }
        if previous != held {
            bag.magazines.equipped = held;
        }
    }
}

pub(crate) fn tick(
    time: Res<Time<Fixed>>,
    catalog: Res<Catalog>,
    data: Res<PipData>,
    mut players: Query<(
        &mut Inventory,
        &crate::play::Vitals,
        &Controls,
        &crate::play::sats::Sats,
    )>,
) {
    for (mut bag, stats, controls, sats) in &mut players {
        let ticks = time.delta_secs() * REFERENCE_HZ;
        let Some(gear) = bag.held() else {
            if bag.magazines.recovery.is_some() {
                bag.magazines.advance_recovery(ticks);
            }
            continue;
        };
        if bag.magazines.key.frames > 0.
            || controls.held(Action::Reload)
            || controls.pressed(Action::Reload)
        {
            match bag.magazines.key.step(controls, ticks) {
                Some(ReloadAction::Load) => {
                    bag.reload(&catalog, &data, None);
                }
                Some(ReloadAction::Unload) => bag.unload(&catalog, &data, gear),
                None => {}
            }
        }
        if bag.magazines.recovery.is_some()
            || bag.reloading()
            || data.entry(catalog.get(gear)).charge_ticks > 0
        {
            let reload = stats.bonuses.value("reloadMult", 1.);
            // Tap/hold detection stays on the input clock. Advance only the
            // weapon that owns this recovery or the equipped reload.
            let owner = bag.firing_weapon().unwrap_or(gear);
            let ticks = sats.weapon_frames(owner, ticks);
            bag.advance_magazine(&catalog, &data, gear, ticks, reload);
        }
    }
}

// Menu validation reports immediately. Reload cues originate in simulation time.
pub(crate) fn feedback(
    mut players: Query<(&mut Inventory, &Aim, &mut Focus, Has<crate::RemotePlayer>)>,
    catalog: Res<Catalog>,
    data: Res<PipData>,
    mut spatial: MessageWriter<SpatialCue>,
    mut cues: MessageWriter<Cue>,
) {
    for (mut bag, aim, mut focus, remote) in &mut players {
        if bag.magazines.notice.is_none() && bag.magazines.cues.is_empty() {
            continue;
        }
        // A menu can switch gear before the next simulated pose.
        let held = bag.held();
        let hand = aim.primary();
        let origin = (held.is_some() && hand.id == held).then_some(hand.origin);
        if let Some((key, item)) = bag.magazines.notice.take() {
            let notice = focus.notify(key);
            notice.item = item;
            if matches!(key, "info/brokenWeapon" | "info/imprAmmo" | "info/noAmmo") {
                notice.at = origin;
            }
        }
        for event in bag.magazines.cues.drain(..) {
            let (gear, name) = match event {
                WeaponCue::Reload(id) => (id, data.entry(catalog.get(id)).reload_sound.as_str()),
                WeaponCue::Failure(id) => (id, "no_ammo"),
            };
            if name.is_empty() {
                continue;
            }
            let cue = Cue(name.into(), 1.);
            if let Some(at) = origin
                && held == Some(gear)
            {
                spatial.write(SpatialCue(cue, at));
            } else if !remote {
                cues.write(cue);
            }
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/magazine.rs"]
mod tests;
