//! Advance the triggered rooms in priority order, then commit all crossings.
//! A local object index or trigger must never leak into another room.
use super::*;
use crate::creature::support::{Board, ShelfSource};
use crate::{
    creature::{CreatureData, Passed, Penetration, ResidentMark, SlimeSurface, WallContact},
    pip_data::PipData,
};
use burst::{Burst, Tail};

mod impacts;
mod targets;

struct Blast {
    hit: Burst,
    entrance: Option<Pursuit>,
}

#[derive(Default)]
pub(in crate::play) struct Window {
    pub(super) shots: Vec<ranged::IncomingShot>,
    impacts: Vec<RemoteHit>,
    marks: Vec<ResidentMark>,
    surfaces: Vec<SlimeSurface>,
    scanned_objects: usize,
    reports: Vec<(Pursuit, f32)>,
    tails: Vec<Tail>,
    next: Vec<Blast>,
    pub(super) alert: encounters::Alert,
    bells: Vec<traps::Ringing>,
}

impl Window {
    pub(super) fn depart(residents: &mut Residents) -> Self {
        let tails = residents
            .tails
            .iter()
            .cloned()
            .map(|mut tail| {
                tail.burst.attached = None;
                tail
            })
            .collect();
        Self {
            tails,
            bells: residents.bells.iter().copied().collect(),
            // The active resolver drains its queue. Any remaining blasts
            // came from later hits and still belong to this room.
            next: residents.bursts.drain().map(Blast::local).collect(),
            ..default()
        }
    }

    pub(super) fn report_shot(&mut self, route: Pursuit, noise: f32) {
        if let Some((_, peak)) = self
            .reports
            .iter_mut()
            .find(|(prev, _)| prev.to == route.to && prev.exit.distance_squared(route.exit) < 1.)
        {
            *peak = peak.max(noise);
        } else if noise > 0. {
            self.reports.push((route, noise));
        }
    }

    // Keep flight and damage, but never revive an expired pursuit on a later visit.
    pub(super) fn forget_entrances(&mut self) {
        self.reports.clear();
        for shot in &mut self.shots {
            shot.set_entrance(None);
        }
        for blast in &mut self.next {
            blast.entrance = None;
        }
    }

    fn cross_projectiles(
        &mut self,
        motion: &mut RoomMotion,
        journey: &mut Journey,
        active: Option<&Room>,
        key: RoomKey,
    ) {
        for mut shot in self.shots.extract_if(.., |s| s.pending_edge().is_some()) {
            let (edge, dir) = shot.pending_edge().unwrap();
            if let Some((to, entry)) = journey.projectile_passage(active, key, edge, dir) {
                shot.arrive(entry);
                journey.land.move_shot(to, shot);
            } else if let Some(hit) = shot.detonate_here() {
                self.next.push(Blast::local(hit));
            }
        }
        motion
            .projectiles
            .retain_mut(|ParkedToss { item, hp, .. }| {
                let Some(dir) = item.outward() else {
                    return true;
                };
                if let Some((to, _)) = item.resolve_exit(journey, active, key, dir) {
                    journey.land.move_toss(to, item.clone(), *hp, None);
                    return false;
                }
                !item.spent()
            });
    }

    fn has_impacts(&self) -> bool {
        !self.impacts.is_empty()
            || !self.reports.is_empty()
            || !self.shots.is_empty()
            || !self.next.is_empty()
    }

    fn explode(&mut self, hit: Burst, pulses: u8, entrance: Option<Pursuit>) {
        self.tails.extend(hit.tail(pulses));
        self.next.push(Blast { hit, entrance });
    }

    fn advance(
        &mut self,
        room: &mut Room,
        motion: &mut RoomMotion,
        frames: f32,
        mines: &mut MineSamples,
        opponent: impl Fn(&Room, Vec2, i32) -> bool,
        data: &PipData,
        catalog: &Catalog,
        sound: &mut impl FnMut(Vec2, &str, f32),
    ) {
        self.tails.retain_mut(|tail| {
            if tail.tick(frames) {
                self.next.push(Blast::local(tail.burst));
            }
            tail.left > 0
        });
        let near = |room: &Room, scan: &mut hazards::proximity::Scan| {
            mines
                .targets
                .iter()
                .any(|t| scan.contains(room, t.feet) && scan.trips(t.side, t.tier, t.emp))
        };
        let mut sensors = std::mem::take(&mut motion.sensors);
        sensors.retain(|index, clock| {
            let obj = &room.objects[*index];
            if !obj.enabled || obj.broken {
                return false;
            }
            if obj.kind != Kind::Mine {
                return true;
            }
            let spec = &data.toss[&obj.id];
            let point = obj.center.into();
            if let Some(hit) =
                clock.step_offscreen(room, *index, spec, frames, near, &mut |key, gain| {
                    sound(point, key, gain)
                })
            {
                self.explode(hit, spec.pulses, None);
                motion.remove_body(*index);
                return false;
            }
            true
        });
        motion.sensors = sensors;
        let contact = |point, side| opponent(room, point, side);
        if motion.projectiles.iter().any(|p| p.item.placed()) {
            mines
                .shells
                .charges(motion.projectiles.iter().map(|p| (&p.item, p.hp.as_ref())));
            sample_boards(
                &mut mines.boards,
                room,
                &motion.tracks,
                Some(&mut mines.shells),
            );
        }
        let mut shelves = ParkedShelves {
            boards: &mines.boards,
            boxes: &mut motion.boxes,
        };
        motion
            .projectiles
            .retain_mut(|ParkedToss { item, hp, entrance }| {
                let spec = &data.toss[catalog.get(item.gear).name.as_ref()];
                let point = item.bounds().center();
                if let Some(hit) = item.step_offscreen(
                    *hp,
                    room,
                    spec,
                    frames,
                    Some((&mut shelves, &mines.shells)),
                    contact,
                    |scan| near(room, scan),
                    &mut |key, gain| sound(point, key, gain),
                ) {
                    self.explode(hit, spec.pulses, *entrance);
                    motion.support_lost |= item.placed();
                } else if hp.is_none() && item.deployed() {
                    *hp = Some(Health(item.charge_hp(data, catalog)));
                }
                !item.spent()
            });
    }

    /// A return can precede the next background tick, including when
    /// another explosion just destroyed a parked mine. Resume its blast
    /// after clearing the outgoing queue, without respawning the mine.
    pub(super) fn finish_charges(
        &mut self,
        motion: &mut RoomMotion,
        data: &PipData,
        catalog: &Catalog,
    ) {
        for ParkedToss { item, .. } in motion
            .projectiles
            .extract_if(.., |p| p.hp.is_some_and(|hp| !hp.alive()))
        {
            if !item.spent() {
                let spec = &data.toss[catalog.get(item.gear).name.as_ref()];
                self.explode(item.burst(spec), spec.pulses, None);
            }
        }
    }

    pub(in crate::play) fn resume(&mut self, commands: &mut Commands) {
        commands.spawn_batch(
            std::mem::take(&mut self.bells)
                .into_iter()
                .map(|bell| (Terrain, bell)),
        );
        commands.spawn_batch(
            std::mem::take(&mut self.tails)
                .into_iter()
                .map(|t| (Terrain, t)),
        );
        if !self.shots.is_empty() {
            let shots = std::mem::take(&mut self.shots);
            commands.queue(move |world: &mut World| {
                let mut flights = world.resource_mut::<ranged::Flights>();
                for shot in shots {
                    flights.resume(shot);
                }
            });
        }
        for blast in self.next.drain(..) {
            commands.write_message(blast.hit);
        }
    }
}

// A piercing round needs the actual armor before the first scheduled AI
// step. Build the same controller once, without advancing it on a hit.
fn wake_resident<'a>(
    room: &Room,
    index: usize,
    data: &CreatureData,
    hardcore: bool,
    units: &'a mut BTreeMap<usize, SleepingCreature>,
    guns: &mut BTreeMap<usize, SleepingTurret>,
    bosses: Option<&'a mut BTreeMap<usize, SleepingCreature>>,
) -> Option<&'a mut SleepingCreature> {
    use std::collections::btree_map::Entry;
    if let Some(boss) = bosses.and_then(|b| b.get_mut(&index)) {
        return Some(boss);
    }
    let obj = &room.objects[index];
    if obj.kind == Kind::Creature {
        return match units.entry(index) {
            Entry::Occupied(unit) => Some(unit.into_mut()),
            Entry::Vacant(slot) if data.entries.contains_key(&obj.id) => {
                Some(slot.insert(SleepingCreature::new(room, obj, data, hardcore)))
            }
            Entry::Vacant(_) => None,
        };
    }
    if obj.is_turret()
        && let Entry::Vacant(slot) = guns.entry(index)
        && let Some(spec) = data.turrets.get(&obj.id)
    {
        slot.insert(SleepingTurret {
            position: Position(obj.center.into()),
            mount: Turret::mounted(obj, spec, &room.name, obj.hp),
            resistance: spec.resistance(obj),
            travel: None,
        });
    }
    None
}

fn broadcast(
    room: &Room,
    data: &CreatureData,
    ear: f32,
    units: &mut BTreeMap<usize, SleepingCreature>,
    turrets: &mut BTreeMap<usize, SleepingTurret>,
    signal: (crate::creature::Alarm, Option<crate::creature::Offender>),
) {
    for (&i, unit) in units {
        let obj = &room.objects[i];
        if obj.enabled && unit.health.alive() {
            let stats = &data.entries[&obj.id].stats;
            let feet = unit.position.0 - Vec2::Y * obj.size[1] * 0.5;
            unit.brain.hear(signal, (i, obj), stats, feet, ear);
        }
    }
    for (&i, unit) in turrets {
        let obj = &room.objects[i];
        if obj.hp > 0. {
            unit.mount.hear(signal, obj, data, unit.position.0);
        }
    }
}

impl SleepingCreature {
    fn receives_environment(&self, obj: &Object) -> bool {
        obj.enabled && !obj.broken && !self.brain.intangible()
    }

    /// Match the LowProfile component of the live actor. Defeated units
    /// have a different body and use Remains instead.
    fn stance(&self, obj: &Object, stats: &crate::creature::Stats) -> (Vec2, Vec2) {
        obj.stance_bounds(self.position.0, self.brain.low_profile(stats).as_ref())
    }

    fn bounds(
        &self,
        obj: &Object,
        data: &CreatureData,
        area: strike::HitArea,
        body: Option<&Remains>,
    ) -> Option<(Vec2, Vec2)> {
        let low = self.brain.low_profile(&data.entries[&obj.id].stats);
        area.bounds(
            obj,
            (&self.position, low.as_ref()),
            Some(&self.health),
            body,
        )
    }

    fn exposed(&self) -> bool {
        self.health.alive() && !self.brain.intangible() && !self.brain.collapsing()
    }
}

impl ResidentsAtRest {
    fn advance_devices(
        &mut self,
        room: &mut Room,
        ScheduledRoom { key, earshot }: ScheduledRoom,
        frame: &mut dynamics::Step,
        mut salvage: impl FnMut(Drop),
    ) {
        let effects = &mut *frame.effects;
        let frames = frame.dt * REFERENCE_HZ;
        for (&index, clock) in &mut self.motion.devices {
            let obj = &mut room.objects[index];
            if !obj.enabled || obj.broken {
                continue;
            }
            let origin = obj.center.into();
            if !obj.is_trap_weapon() {
                if clock.press(room, index, origin, frames, |room, area, device| {
                    let data = &effects.species;
                    self.creatures
                        .iter()
                        .map(|(&i, u)| (i, u, None))
                        .chain(
                            self.motion
                                .corpses
                                .iter()
                                .map(|(p, u, b)| (p.0, u, Some(b))),
                        )
                        .any(|(i, unit, body)| {
                            if unit.brain.intangible() {
                                return false;
                            }
                            let obj = &room.objects[i];
                            let bounds = unit.bounds(obj, data, strike::HitArea::Body, body);
                            device.detects(
                                area,
                                obj,
                                bounds,
                                Some(&unit.brain),
                                body.is_some(),
                                data,
                            )
                        })
                        || self.turrets.iter().any(|(&i, gun)| {
                            let obj = &room.objects[i];
                            let bounds = obj.impact_bounds(
                                (&gun.position, None),
                                Some(&Health(obj.hp)),
                                None,
                            );
                            device.detects(area, obj, bounds, None, false, data)
                        })
                }) {
                    self.after.impacts.push(RemoteHit::Signal(index));
                }
                continue;
            }
            let mut play = |sample: &str| {
                if let Some(ear) = earshot {
                    ear.play(frame.sounds, origin, sample, 1.);
                }
            };
            match clock.discharge(
                obj,
                frames,
                true,
                &effects.data,
                &effects.catalog,
                &mut salvage,
            ) {
                Some(devices::Discharge::Grenade(item, sample)) => {
                    self.motion.projectiles.push(ParkedToss {
                        item,
                        hp: None,
                        entrance: None,
                    });
                    play(sample);
                }
                Some(devices::Discharge::Shot(attack, noise)) => {
                    let scene = if frame.active.is_some() {
                        crate::creature::ShotScene::Scheduled
                    } else {
                        crate::creature::ShotScene::Evacuated
                    };
                    attack.launch_hidden(
                        &mut effects.commands,
                        &effects.catalog,
                        &effects.data,
                        (room, key, scene),
                        effects.art.as_deref(),
                        play,
                    );
                    broadcast(
                        room,
                        &effects.species,
                        frame.ear_mult,
                        &mut self.creatures,
                        &mut self.turrets,
                        (crate::creature::Alarm::at(origin, noise), None),
                    );
                }
                None => {}
            }
        }
    }

    // Witnesses must exist before the first hit, even between AI ticks.
    fn wake_new_residents(&mut self, room: &Room, data: &CreatureData, hardcore: bool) {
        for index in self.after.scanned_objects..room.objects.len() {
            let obj = &room.objects[index];
            if !obj.spawns_entity()
                || obj.starts_dead()
                || obj.hp <= 0.
                || !obj.combat_target()
                || obj.in_wave()
                || obj.is_boss()
            {
                continue;
            }
            wake_resident(
                room,
                index,
                data,
                hardcore,
                &mut self.creatures,
                &mut self.turrets,
                None,
            );
        }
        self.after.scanned_objects = room.objects.len();
    }

    fn observe_combat(&mut self, room: &Room, frame: &mut dynamics::Step) {
        let data = &frame.effects.species;
        let window = &mut self.after;
        window.marks.clear();
        window.surfaces.clear();
        let mark = |index: usize, center| {
            let obj = &room.objects[index];
            if !obj.combat_target() || obj.hp <= 0. {
                return None;
            }
            ResidentMark::at(index, obj, center)
        };
        let mut radio = crate::creature::Radio::default();
        for (&i, unit) in &mut self.creatures {
            radio.report(&mut unit.brain.hostility, room, data, i, unit.position.0);
            if unit.health.alive()
                && unit.brain.opponent_visible()
                && !self.arrivals.contains_key(&i)
                && let Some(actor) = mark(i, unit.position.0)
            {
                let stats = &data.entries[&room.objects[i].id].stats;
                window
                    .marks
                    .push(actor.track(&unit.brain, stats, &mut window.surfaces));
            }
        }
        // Passive contact is independent of faction, facing and AI locks.
        if !window.surfaces.is_empty() {
            for actor in &window.marks {
                let i = actor.index;
                if let Some(surface) = SlimeSurface::touch(
                    &window.surfaces,
                    &self.creatures[&i].brain,
                    &data.entries[&room.objects[i].id].stats,
                    actor.group,
                    actor.center,
                    actor.half,
                ) {
                    window
                        .impacts
                        .push(RemoteHit::Body(i, surface.round(actor.center)));
                }
            }
        }
        for (&i, unit) in &mut self.turrets {
            radio.report(&mut unit.mount.hostility, room, data, i, unit.position.0);
            window.marks.extend(mark(i, unit.position.0));
        }
        // Reports name an attacker, not the player's current room or
        // position. Resolve them locally before a body can cross an exit.
        while let Some(signal) = radio.next_call() {
            broadcast(
                room,
                data,
                frame.ear_mult,
                &mut self.creatures,
                &mut self.turrets,
                signal,
            );
        }
    }

    fn combat(
        &mut self,
        key: RoomKey,
        room: &Room,
        frame: &mut dynamics::Step,
        listener: Option<&Earshot>,
        pulse: bool,
    ) {
        if pulse {
            self.observe_combat(room, frame);
        }
        let window = &mut self.after;
        let frames = frame.dt * REFERENCE_HZ;
        let mut field = crate::creature::ResidentField {
            room,
            key,
            species: &frame.effects.species,
            marks: &window.marks,
            pip: &frame.effects.data,
            catalog: &frame.effects.catalog,
            art: frame.effects.art.as_deref(),
            commands: &mut frame.effects.commands,
            toss: &mut |item| self.motion.add_projectile(item, None, None),
            sound: &mut |point, sample| {
                if let Some(ear) = listener {
                    ear.play(frame.sounds, point, sample, 1.);
                }
            },
        };
        if pulse {
            for (&i, unit) in &mut self.creatures {
                let obj = &room.objects[i];
                if unit.health.alive()
                    && !self.arrivals.contains_key(&i)
                    && !obj.is_boss()
                    && !obj.in_wave()
                    && obj.combat_target()
                    && let Some((index, round)) =
                        unit.brain.resident_action(i, unit.position.0, &mut field)
                {
                    window.impacts.push(RemoteHit::Body(index, round));
                }
            }
        }
        for (&i, unit) in &mut self.turrets {
            let obj = &room.objects[i];
            if obj.hp > 0. && obj.combat_target() && !self.arrivals.contains_key(&i) {
                unit.mount
                    .resident_action(i, unit.position.0, &mut field, frames, pulse);
            }
        }
    }

    fn environment(&mut self, room: &Room, data: &CreatureData, field: &mut health::ExposureField) {
        // A clinic evacuation stops new attacks, not a burst already in progress.
        let mut exposed = false;
        for unit in self.creatures.values_mut() {
            unit.brain.expire_offscreen_power();
            exposed |= unit.exposure.is_some();
        }
        if !exposed {
            return;
        }
        let emitters = room.objects.iter().enumerate().filter_map(|(i, obj)| {
            if obj.kind == Kind::Creature {
                let source = self.creatures.get(&i)?;
                Some((i, source.position.0, Some((&source.brain, source.health))))
            } else {
                (obj.radiation > 0. && obj.spawns_entity()).then(|| (i, obj.center.into(), None))
            }
        });
        field.refresh(room, emitters);
        for (&i, unit) in &mut self.creatures {
            let obj = &room.objects[i];
            if !unit.health.alive() || !unit.receives_environment(obj) {
                continue;
            }
            let bounds = unit.stance(obj, &data.entries[&obj.id].stats);
            if let Some(subject) = &mut unit.exposure {
                subject.expose(
                    room,
                    field,
                    bounds,
                    (unit.health.0, obj.full_health()),
                    |kind, raw| {
                        self.after
                            .impacts
                            .push(RemoteHit::Environment(i, raw, kind));
                    },
                );
            }
        }
    }

    fn commit_breaches(
        &mut self,
        first_event: usize,
        journey: &mut Journey,
        source: ScheduledRoom,
        frame: &mut dynamics::Step,
    ) {
        // Scripts wait for a visit. Security acts now, including doors
        // broken by an enemy or a moving body in the late motion pass.
        for event in &self.motion.pending[first_event..] {
            if let Trigger::Destroy(index, _) = *event {
                self.after
                    .breach(journey, source, index, frame, &mut self.arrivals);
            }
        }
    }

    fn finish_revivals(&mut self, room: &mut Room, data: &CreatureData) {
        let mut walls = Vec::new();
        let corpses = &mut self.motion.corpses;
        let mut slot = 0;
        while slot < corpses.len() {
            let (prop, unit, body) = &mut corpses[slot];
            let obj = &room.objects[prop.0];
            if body.try_rise(
                room,
                obj,
                &data.entries[&obj.id].stats,
                (&mut unit.position, &mut unit.health, &mut unit.brain),
                |hit| walls.push(hit),
            ) {
                let (prop, unit, _) = corpses.swap_remove(slot);
                room.objects[prop.0].remember_health(unit.health.0);
                self.creatures.insert(prop.0, unit);
            } else {
                slot += 1;
            }
        }
        for hit in walls {
            self.motion.hit_wall(room, &hit);
        }
    }

    // Like the active controller, pause actor-local clocks until arrival.
    // External contacts (traps, bullets, spikes) can still hit these bodies.
    pub(super) fn bodies_mut(
        &mut self,
        include_arrivals: bool,
    ) -> impl Iterator<Item = (usize, &mut SleepingCreature, Option<&mut Remains>)> {
        let arrivals = &self.arrivals;
        let living = self
            .creatures
            .iter_mut()
            .filter(move |(i, _)| include_arrivals || !arrivals.contains_key(i))
            .map(|(&i, u)| (i, u, None));
        let corpses = self
            .motion
            .corpses
            .iter_mut()
            .map(|(p, u, b)| (p.0, u, Some(b)));
        living.chain(corpses)
    }

    // Finish the previous action before new impacts set timers. Quiet
    // residents and remains share the room clock without waking the solver.
    fn prepare_step(
        &mut self,
        room: &Room,
        drops: &[Drop],
        pulse: Option<(&CreatureData, &PipData)>,
    ) -> bool {
        let motion = &self.motion;
        let mut active = self.after.has_impacts()
            || motion
                .projectiles
                .iter()
                .any(|p| p.item.outward().is_some())
            || motion.needs_step(room, drops)
            || (!self.creatures.is_empty()
                && motion.sensors.keys().any(|&i| {
                    let obj = &room.objects[i];
                    obj.kind == Kind::Snare && !obj.opened
                }));
        for (i, unit, body) in self.bodies_mut(false) {
            if let Some((species, data)) = pulse {
                let obj = &room.objects[i];
                if unit.receives_environment(obj) {
                    if !obj.is_boss() && !obj.in_wave() {
                        unit.brain.finish_resident_action();
                    }
                    let wet = unit.brain.resident_water(
                        room,
                        unit.position.0,
                        obj,
                        body.as_deref(),
                        species,
                    );
                    unit.brain.ailments.soak(wet, data);
                }
            } else if active {
                break;
            }
            active |= body.is_some_and(|b| b.reforming())
                || unit.brain.needs_offscreen_step(false)
                || unit.brain.ailments.needs_tick();
        }
        active
    }
}

pub(in crate::play) fn active(journey: Res<Journey>) -> bool {
    #[cfg(feature = "client")]
    if journey.land.evacuation.is_some() {
        return true;
    }
    journey.land.running()
}

impl LandState {
    pub(super) fn running(&self) -> bool {
        self.schedule.active() || self.traffic.pending()
    }
}

#[derive(bevy::ecs::system::SystemParam)]
pub(in crate::play) struct Effects<'w, 's> {
    pub(super) players: loot::Recipients<'w, 's>,
    pub(super) data: Res<'w, PipData>,
    pub(super) catalog: Res<'w, Catalog>,
    art: Option<Res<'w, crate::pulse::PulseData>>,
    pub(super) species: Res<'w, CreatureData>,
    pub(super) rolls: ResMut<'w, LootRolls>,
    pub(super) sounds: MessageWriter<'w, SpatialCue>,
    pub(super) commands: Commands<'w, 's>,
    pub(super) receipts: loot::Receipts<'w>,
}

impl Effects<'_, '_> {
    // A gunshot identifies the occupied room it came from. With no such
    // route, an unattended siren can alert enemies to any party on the land.
    fn pacified(&self, route: Option<&Neighbour>, brain: Option<&Brain>) -> bool {
        let players = self.players.participants().filter_map(|(at, p)| {
            route
                .is_none_or(|r| at == r.remote())
                .then_some((p.id, p.stats, p.senses))
        });
        crate::creature::Senses::party_pacifies(players, brain.map(|b| &b.hostility))
    }
}

pub(in crate::play) fn step(
    time: Res<Time<Fixed>>,
    mut journey: ResMut<Journey>,
    mut room: ResMut<Room>,
    live: Query<(&Brain, &Health)>,
    mut effects: Effects,
    mut sounds: Local<Vec<SpatialCue>>,
    seat: Option<Res<Listening>>,
    mut mines: Local<MineSamples>,
    mut field: Local<health::ExposureField>,
) {
    let journey = &mut *journey;
    // The local audio mix must not change how far the simulation hears alarms.
    let Some((here, lead)) = effects.players.participants().next() else {
        return;
    };
    let ear_mult = lead.stats.ear_mult();
    let hardcore = lead.stats.difficulty == 4;
    let (at, feet) = seat
        .and_then(|seat| {
            effects
                .players
                .participants()
                .find(|(_, p)| *p.id == seat.0)
        })
        .map_or((here, lead.actor.feet), |(at, p)| (at, p.actor.feet));
    let listener = (at.unwrap_or(journey.scene.at), feet);
    let dt = time.delta_secs();
    #[cfg(feature = "coop")]
    let mut recovered = effects.receipts.taken.get_cursor_current();
    let batch = journey.land.schedule.begin(journey.scene.at);
    let mut simulate =
        |journey: &mut Journey, active: Option<&mut Room>, batch: &scheduler::Batch| {
            let frame = dynamics::Step {
                dt,
                active,
                ear_mult,
                hardcore,
                listener,
                effects: &mut effects,
                sounds: &mut sounds,
                mines: &mut mines,
            };
            simulate_rooms(journey, batch, frame, &live, &mut field);
        };
    simulate(journey, Some(&mut room), &batch);
    #[cfg(feature = "client")]
    journey.step_evacuation(scheduler::OTHER_ROOMS - batch.keys().len(), |old, batch| {
        simulate(old, None, batch);
    });
    #[cfg(feature = "coop")]
    effects
        .players
        .forward_pickups(recovered.read(&effects.receipts.taken));
    if !sounds.is_empty() {
        if let Some(room) = effects.players.remote(at) {
            room.write_message_batch(sounds.drain(..));
        } else {
            effects.sounds.write_batch(sounds.drain(..));
        }
    }
}

impl RoomMotion {
    fn corpse_slot(&self, index: usize) -> Option<usize> {
        self.corpses
            .iter()
            .position(|(prop, _, body)| prop.0 == index && body.intact())
    }

    // All background damage, including shots and moving bodies, must
    // commit the same one-shot door transition as the active damage pass.
    pub(super) fn hit_wall(&mut self, room: &mut Room, hit: &crate::breakable::WallHit) -> bool {
        hit.resolve(room, |index| {
            self.pending.push(Trigger::Destroy(index, PlayerId::HOST))
        })
    }

    // A projectile can reach a restored room before its first visit.
    fn start_unvisited(&mut self, room: &Room) {
        self.revision = Some(room.sight.revision);
        for (i, obj) in room.objects.iter().enumerate() {
            if matches!(obj.kind, Kind::Mine | Kind::Snare)
                && obj.spawns_entity()
                && obj.enabled
                && !obj.broken
            {
                self.sensors.entry(i).or_default();
            } else if obj.timed_device() {
                self.devices.entry(i).or_default();
            } else if obj.severed()
                && obj.has_body()
                && obj.spawns_entity()
                && matches!(obj.placement, BodyPlacement::Moved { .. })
            {
                // A saved pose has no solver island yet. Its old support may
                // have gone away, even if nothing else in the room is moving.
                self.boxes.entry(i).or_insert_with(Falling::placed);
            }
        }
    }
}

fn simulate_rooms(
    journey: &mut Journey,
    batch: &scheduler::Batch,
    mut frame: dynamics::Step,
    live: &Query<(&Brain, &Health)>,
    field: &mut health::ExposureField,
) {
    // Enemy rounds commit contact in FixedPostUpdate, before this tick's
    // room selection. Settle those hits without advancing the sleeping room.
    for &key in &batch.suspended {
        let Some(entry) = journey.land.rooms.get_mut(&key) else {
            continue;
        };
        entry.stop_pursuits();
        if entry.after.impacts.is_empty() {
            continue;
        }
        let mut residents = std::mem::take(entry);
        let first_event = residents.motion.pending.len();
        let edges = Earshot::between(journey, frame.active.as_deref(), key, frame.listener);
        let earshot = edges.as_ref();
        let source = ScheduledRoom { key, earshot };
        with_targets(
            journey,
            source,
            &mut residents,
            &mut frame,
            |bodies, out| {
                bodies.commit_contacts(out);
                bodies.check_supports(out);
            },
        );
        residents.commit_breaches(first_event, journey, source, &mut frame);
        *journey.land.rooms.get_mut(&key).unwrap() = residents;
    }
    let mut pursuers = dynamics::Pursuers::default();
    let frames = frame.dt * REFERENCE_HZ;
    for &key in batch.keys() {
        let edges = Earshot::between(journey, frame.active.as_deref(), key, frame.listener);
        let earshot = edges.as_ref();
        let Some(entry) = journey.land.rooms.get_mut(&key) else {
            continue;
        };
        entry.after.bells.retain_mut(|bell| {
            if bell.pulse(frames)
                && let Some(listener) = earshot
            {
                listener.siren(&mut frame, &journey.land.region, bell.origin);
            }
            bell.active()
        });
        let Some(room) = journey.land.region.rooms.get_mut(&key) else {
            continue;
        };
        if entry.motion.revision.is_none() {
            entry.motion.start_unvisited(room);
        }
        // As in the live room, the last fade tick consumes the unit's turn.
        // A fresh reserve or breach guard starts counting on the next step.
        let existing = room.objects.len();
        let dt = frame.dt;
        let finish_arrivals = |r: &mut ResidentsAtRest| {
            r.arrivals.retain(|&i, t| i >= existing || !t.finished(dt));
        };
        if entry.after.alert.due(frames)
            && encounters::call_reserve(
                room,
                &journey.land.region.encounters,
                &mut entry.after.alert,
                &mut frame.effects.rolls.rng(),
                ReserveCall::Alarm,
            )
        {
            entry
                .arrivals
                .insert(room.objects.len() - 1, Emergence::unalerted());
        }
        let pulse = entry.motion.status_clock.sample(frames, 1.);
        let active = frame.active.is_some();
        let scan = active && entry.after.scanned_objects < room.objects.len();
        let occupied = !entry.creatures.is_empty() || !entry.turrets.is_empty();
        let motors = active && !entry.turrets.is_empty();
        if (scan || pulse && occupied || motors) && !room.protects_player() && !room.has_live_boss()
        {
            if scan {
                entry.wake_new_residents(room, &frame.effects.species, frame.hardcore);
            }
            if active && (pulse || motors) {
                entry.combat(key, room, &mut frame, earshot, pulse);
            }
            if pulse {
                entry.environment(room, &frame.effects.species, field);
            }
        }
        advance_timers(room, entry, earshot, &mut frame);
        let source = ScheduledRoom { key, earshot };
        if !entry.motion.devices.is_empty() {
            entry.advance_devices(room, source, &mut frame, |drop| {
                journey.land.drops.entry(key).or_default().push(drop);
            });
        }
        let drops = journey
            .land
            .drops
            .get(&key)
            .map(Vec::as_slice)
            .unwrap_or_default();
        if !entry.prepare_step(
            room,
            drops,
            pulse.then_some((&frame.effects.species, &frame.effects.data)),
        ) {
            finish_arrivals(entry);
            continue;
        }
        // A quiet room retains its ECS snapshot in place. Only a room that
        // actually changes needs to be detached for cross-room dispatch.
        let mut residents = std::mem::take(entry);
        let first_event = residents.motion.pending.len();
        resolve_impacts(journey, source, &mut residents, &mut frame);
        let reforming = contact_hazards(journey, source, &mut residents, &mut frame, pulse);
        frame.advance(journey, source, &mut residents, &mut pursuers, live);
        residents.after.cross_projectiles(
            &mut residents.motion,
            journey,
            frame.active.as_deref(),
            key,
        );
        finish_arrivals(&mut residents);
        if reforming {
            residents.finish_revivals(
                journey.land.region.rooms.get_mut(&key).unwrap(),
                &frame.effects.species,
            );
        }
        residents.commit_breaches(first_event, journey, source, &mut frame);
        if residents.motion.scene.is_some()
            && !residents.motion.needs_solver(
                &journey.land.region.rooms[&key],
                journey.land.drops.get(&key).map_or(&[], Vec::as_slice),
                frame.dt,
            )
        {
            residents.motion.recycle(journey);
        }
        *journey.land.rooms.get_mut(&key).unwrap() = residents;
    }
    journey.deliver(frame.active, &mut frame.effects.commands);
}

impl Window {
    fn breach(
        &mut self,
        journey: &mut Journey,
        ScheduledRoom { key, earshot }: ScheduledRoom,
        index: usize,
        frame: &mut dynamics::Step,
        arrivals: &mut BTreeMap<usize, Emergence>,
    ) {
        let room = journey.land.region.rooms.get_mut(&key).unwrap();
        let obj = &mut room.objects[index];
        if !matches!(obj.kind, Kind::Door | Kind::Container) {
            return;
        }
        let center = obj.center.into();
        let Some(event) = TrapTriggered::breach(index, obj, center) else {
            return;
        };
        let bell = match event.response(obj) {
            traps::Response::Charge(hit) => {
                self.next.push(Blast::local(hit));
                return;
            }
            traps::Response::Alarm(bell) => bell,
        };
        self.alert.signal();
        self.bells.push(bell);
        let difficulty = journey.campaign.read().run_difficulty(
            room,
            key,
            journey.land.region.difficulty_per_row,
        );
        traps::release_cells(
            room,
            &journey.land.region.encounters,
            difficulty,
            &mut frame.effects.rolls.rng(),
            |index, _, timer| {
                arrivals.insert(index, timer);
            },
        );
        if let Some(listener) = earshot {
            listener.siren(frame, &journey.land.region, bell.origin);
        }
        if let Some(active) = frame.active.as_deref() {
            let effects = &frame.effects;
            journey.rally_neighbours(
                active,
                key,
                bell.origin,
                &effects.species,
                frame.hardcore,
                |brain| effects.pacified(None, brain),
            );
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ScheduledRoom<'a> {
    pub(super) key: RoomKey,
    pub(super) earshot: Option<&'a Earshot>,
}

/// Simulate every occupied neighbour, mix only for the current listener.
pub(crate) struct Earshot {
    routes: smallvec::SmallVec<[Neighbour; 4]>,
    audio: Option<Projection>,
}

struct Neighbour {
    key: RoomKey,
    offset: Vec2,
    main: bool,
}

impl Neighbour {
    fn remote(&self) -> Option<RoomKey> {
        (!self.main).then_some(self.key)
    }

    fn send(&self, effects: &mut Effects, event: impl Message) {
        if let Some(room) = effects.players.remote(self.remote()) {
            room.write_message(event);
        } else {
            effects.commands.write_message(event);
        }
    }
}

#[derive(Clone, Copy)]
struct Projection {
    offset: Vec2,
    listener: Vec2,
    scale: f32,
}

#[test]
fn a_guest_hears_their_neighbour_without_rerouting_the_alarm() {
    let mut map = Journey::default();
    let main = crate::creature::tests::arena();
    for x in 1..=4 {
        map.land
            .region
            .rooms
            .insert([x, 0, 0], crate::creature::tests::arena());
    }
    map.set_occupied([3, 0, 0], true);
    let mix = |x| Earshot::between(&map, Some(&main), [x, 0, 0], ([3, 0, 0], Vec2::ZERO)).unwrap();
    let mut cues = Vec::new();
    let near_host = mix(1);
    near_host.play(&mut cues, Vec2::ZERO, "shot", 1.);
    assert!(near_host.route([0; 3]).is_some() && cues.is_empty());
    for x in [2, 4] {
        let near_guest = mix(x);
        assert!(near_guest.route([0; 3]).is_none());
        assert!(near_guest.route([3, 0, 0]).is_some());
        near_guest.play(&mut cues, Vec2::ZERO, "shot", 1.);
    }
    assert!(cues[0].1.x < 0. && cues[1].1.x > 0.);
}

impl Earshot {
    fn route(&self, at: RoomKey) -> Option<&Neighbour> {
        self.routes.iter().find(|r| r.key == at)
    }

    fn siren(&self, frame: &mut dynamics::Step, region: &Region, origin: Vec2) {
        let (sample, reach) = TrapVisual::Alarm.feedback();
        self.play(frame.sounds, origin, sample, 1.);
        // Project only the sound. Leave the alarm clock and reserves in the source room.
        for r in &self.routes {
            let room = if r.main {
                frame.active.as_deref().unwrap()
            } else {
                &region.rooms[&r.key]
            };
            if room.base || room.player_only_exits() || room.trial.is_some() || room.has_live_boss()
            {
                continue;
            }
            r.send(
                frame.effects,
                crate::creature::Alarm::at(origin + r.offset, reach),
            );
        }
    }

    pub(crate) fn between(
        journey: &Journey,
        active: Option<&Room>,
        key: RoomKey,
        (at, listener): (RoomKey, Vec2),
    ) -> Option<Self> {
        let current = active?;
        let source = if key == journey.scene.at {
            current
        } else {
            journey.land.region.rooms.get(&key)?
        };
        let [x, y, z] = key;
        let mut routes = smallvec::SmallVec::new();
        let mut audio = None;
        for dest in [[x - 1, y, z], [x + 1, y, z], [x, y - 1, z], [x, y + 1, z]] {
            if !journey.occupied(dest) {
                continue;
            }
            let main = dest == journey.scene.at;
            let room = if main {
                current
            } else {
                &journey.land.region.rooms[&dest]
            };
            let offset = match (x - dest[0], y - dest[1]) {
                (-1, 0) => Vec2::NEG_X * source.columns as f32,
                (1, 0) => Vec2::X * room.columns as f32,
                (0, -1) => Vec2::Y * room.rows as f32,
                _ => Vec2::NEG_Y * source.rows as f32,
            };
            routes.push(Neighbour {
                key: dest,
                offset,
                main,
            });
            if dest == at {
                audio = Some(Projection {
                    offset,
                    listener,
                    scale: room.columns.max(room.rows) as f32,
                });
            }
        }
        (!routes.is_empty()).then_some(Self { routes, audio })
    }

    pub(crate) fn play(&self, out: &mut Vec<SpatialCue>, point: Vec2, key: &str, gain: f32) {
        let Some(Projection {
            offset,
            listener,
            scale,
        }) = self.audio
        else {
            return;
        };
        if key.is_empty() || gain <= 0. {
            return;
        }
        let point = point + offset;
        let gain = gain * scale / (scale + listener.distance(point));
        // Two moving bodies can report the same impact from opposite sides.
        // Merge only co-located copies in this tick, never future strikes.
        if let Some(SpatialCue(Cue(_, level), _)) =
            out.iter_mut().find(|SpatialCue(Cue(sample, _), at)| {
                sample == key && point.distance_squared(*at) < 1.
            })
        {
            *level = level.max(gain);
        } else {
            out.push(SpatialCue(Cue(key.into(), gain), point));
        }
    }
}

#[derive(Default)]
pub(in crate::play) struct MineSamples {
    targets: Vec<MineTarget>,
    pub(super) boards: Vec<Board>,
    shells: toss::MineSupports,
}

// Sample placed charges before the solve and riders after it. Reuse
// scratch storage but never the previous room's or tick's poses.
pub(super) fn sample_boards(
    boards: &mut Vec<Board>,
    room: &Room,
    tracks: &BTreeMap<usize, (Vec2, platforms::Travel)>,
    mut charges: Option<&mut toss::MineSupports>,
) {
    boards.clear();
    for (index, obj) in room.objects.iter().enumerate() {
        if !obj.enabled || !obj.spawns_entity() {
            continue;
        }
        let (center, previous_y) = platforms::parked_pose(obj, tracks.get(&index));
        let rotation = (obj.angle != 0.).then(|| Rotation::radians(obj.angle));
        if let Some(charges) = &mut charges {
            charges.prop(obj, center, rotation);
        }
        boards.extend(Board::sample(
            obj, index, center, rotation, previous_y, None,
        ));
    }
}
pub(super) struct ParkedShelves<'a> {
    pub(super) boards: &'a [Board],
    pub(super) boxes: &'a mut BTreeMap<usize, (LinearVelocity, AngularVelocity, Falling)>,
}

impl ShelfSource for ParkedShelves<'_> {
    fn boards(&self) -> &[Board] {
        self.boards
    }

    fn load(&mut self, index: usize, _: Option<Entity>, mass: f32, speed: f32) {
        if let Some((_, _, body)) = self.boxes.get_mut(&index) {
            body.load(mass, speed);
        }
    }
}

struct MineTarget {
    feet: Vec2,
    side: i32,
    tier: u8,
    emp: f32,
}

// Sample before the displacement solver clears vertical speed on landing.
// A pending revival still has to survive the impact and remain in this room.
fn contact_hazards(
    journey: &mut Journey,
    source: ScheduledRoom,
    residents: &mut ResidentsAtRest,
    frame: &mut dynamics::Step,
    pulse: bool,
) -> bool {
    if residents.creatures.is_empty() && residents.motion.corpses.is_empty() {
        return false;
    }
    let data = &frame.effects.species;
    let mut hits = Vec::new();
    let ScheduledRoom { key, earshot } = source;
    let room = journey.land.region.rooms.get_mut(&key).unwrap();
    let motion = &mut residents.motion;
    let sensors = std::mem::take(&mut motion.sensors);
    for &index in sensors.keys() {
        let trap = &room.objects[index];
        if trap.kind != Kind::Snare || !trap.enabled || trap.broken || trap.opened {
            continue;
        }
        let center = Vec2::from(trap.center);
        let velocity = motion.boxes.get(&index).map_or(Vec2::ZERO, |b| b.0.0);
        let mut jaws = hazards::Jaws::new(trap, center, velocity);
        for (&i, unit) in &mut residents.creatures {
            let obj = &room.objects[i];
            // The live ImpactBodies query excludes intangible residents.
            if unit.brain.intangible() {
                continue;
            }
            let Some(species) =
                jaws.resident_at(obj, unit.position.0, unit.health, &unit.brain, data)
            else {
                continue;
            };
            let raw = unit.brain.snap_jaws(&mut jaws, &species.stats);
            hits.push((
                i,
                Contact::Hazard {
                    raw,
                    kind: jaws.kind,
                },
            ));
            let trap = &mut room.objects[index];
            let mut health = Health(trap.hp);
            let velocity = jaws.close(trap, &mut health);
            trap.hp = health.0;
            if trap.broken {
                motion.remove_body(index);
            } else if trap.has_body() {
                // A resting snare also changes shape and takes the recoil.
                motion.resting.remove(&index);
                motion.boxes.entry(index).or_insert_with(Falling::placed).0 =
                    LinearVelocity(velocity);
            }
            if let Some(listener) = earshot {
                listener.play(frame.sounds, center, "trap_a", 1.);
            }
            break;
        }
    }
    motion.sensors = sensors;
    let room = &journey.land.region.rooms[&key];
    let mut reforming = false;
    if pulse {
        for (index, unit, body) in residents.bodies_mut(false) {
            let obj = &room.objects[index];
            if !unit.receives_environment(obj) {
                continue;
            }
            // A lethal hit earlier in this step may have lowered the body.
            let wet = unit.brain.ailments.burning()
                && unit
                    .brain
                    .resident_water(room, unit.position.0, obj, body.as_deref(), data);
            if let Some(body) = body {
                let feet = unit.position.0 - Vec2::Y * body.size.y * 0.5;
                reforming |= body.step_revival(|cue| {
                    if let Some(listener) = earshot {
                        listener.play(frame.sounds, feet, cue, 1.);
                    }
                });
            }
            let burned =
                unit.brain
                    .ailments
                    .tick_damage(wet, &frame.effects.data, |origin, raw, kind| {
                        hits.push((index, Contact::Status { raw, kind, origin }));
                    });
            if unit.health.alive() {
                unit.brain.finish_shock(false, burned);
            }
        }
    }
    if room
        .objects
        .iter()
        .any(|o| o.kind == Kind::Spikes && o.enabled)
    {
        let level = journey.difficulty_at(room, key, &frame.effects.data);
        for (index, unit, body) in residents.bodies_mut(true) {
            let obj = &room.objects[index];
            if !obj.enabled || unit.brain.intangible() {
                continue;
            }
            let stats = &data.entries[&obj.id].stats;
            let bounds =
                body.map_or_else(|| unit.stance(obj, stats), |b| (unit.position.0, b.size));
            if let Some((raw, kind)) =
                unit.brain
                    .spike_contact(room, stats, unit.position.0, bounds, level)
            {
                hits.push((index, Contact::Hazard { raw, kind }));
            }
        }
    }
    if !hits.is_empty() {
        with_targets(journey, source, residents, frame, |bodies, out| {
            for (index, hit) in hits {
                bodies.resolve_hit(index, hit, out);
            }
        });
    }
    reforming
}

// Flying charges and rounds meet the same living bodies. Dormant rooms
// without a resident snapshot still have the authored positions.
fn living_targets<'a>(
    room: &'a Room,
    species: &'a CreatureData,
    creatures: Option<&'a BTreeMap<usize, SleepingCreature>>,
    turrets: Option<&'a BTreeMap<usize, SleepingTurret>>,
    eligible: impl Fn(usize, &Object) -> bool + 'a,
) -> impl Iterator<Item = (usize, (Vec2, Vec2), Option<&'a Brain>, Option<&'a Turret>)> + 'a {
    room.objects.iter().enumerate().filter_map(move |(i, obj)| {
        if !obj.combat_target() || obj.hp <= 0. || !obj.spawns_entity() || !eligible(i, obj) {
            return None;
        }
        if let Some(unit) = creatures.and_then(|units| units.get(&i)) {
            return unit.exposed().then(|| {
                let pose = unit.stance(obj, &species.entries[&obj.id].stats);
                (i, pose, Some(&unit.brain), None)
            });
        }
        let gun = turrets.and_then(|guns| guns.get(&i));
        let center = gun.map_or(obj.center.into(), |gun| gun.position.0);
        Some((
            i,
            (center, obj.size.into()),
            None,
            gun.map(|gun| &gun.mount),
        ))
    })
}

// Fuses, periodic effects and proximity scans run in place. Only an actual
// detonation needs the room's target list and cross-room dispatch.
fn advance_timers(
    room: &mut Room,
    residents: &mut ResidentsAtRest,
    earshot: Option<&Earshot>,
    frame: &mut dynamics::Step,
) {
    let after = &mut residents.after;
    let motion = &mut residents.motion;
    if motion.sensors.is_empty() && motion.projectiles.is_empty() && after.tails.is_empty() {
        return;
    }
    let effects = &mut *frame.effects;
    let candidates = &mut frame.mines.targets;
    candidates.clear();
    if !motion.sensors.is_empty() || motion.projectiles.iter().any(|p| p.item.placed()) {
        let creatures = residents
            .creatures
            .iter()
            .filter_map(|(&i, unit)| unit.exposed().then_some((i, unit.position.0)));
        let guns = residents
            .turrets
            .iter()
            .filter_map(|(&i, gun)| (room.objects[i].hp > 0.).then_some((i, gun.position.0)));
        for (i, center) in creatures.chain(guns) {
            let obj = &room.objects[i];
            if !obj.combat_target() {
                continue;
            }
            let Some((side, tier, emp)) = obj.fuse_profile(&effects.species) else {
                continue;
            };
            // Crouching lowers the top only. A detached gun can also tilt.
            let rotation = (obj.angle != 0.).then(|| Rotation::radians(obj.angle));
            let height = crate::physics::rotated_size(obj.size.into(), rotation.as_ref()).y;
            candidates.push(MineTarget {
                feet: center - Vec2::Y * height * 0.5,
                side,
                tier,
                emp,
            });
        }
    }
    // Sample only when a flying fuse requests it. Stationary mines test
    // feet, but a thrown grenade can also hit a head or a wall turret.
    let contact = |room: &Room, point: Vec2, side: i32| {
        living_targets(
            room,
            &effects.species,
            Some(&residents.creatures),
            Some(&residents.turrets),
            |_, _| true,
        )
        .any(|(i, bounds, ..)| {
            let obj = &room.objects[i];
            let rotation = (obj.angle != 0.).then(|| Rotation::radians(obj.angle));
            obj.intercepts_grenade(&effects.species, point, side, bounds, rotation.as_ref())
        })
    };
    after.advance(
        room,
        motion,
        frame.dt * REFERENCE_HZ,
        frame.mines,
        contact,
        &effects.data,
        &effects.catalog,
        &mut |point, name, volume| {
            if let Some(listener) = earshot {
                listener.play(frame.sounds, point, name, volume)
            }
        },
    );
}

fn resolve_impacts(
    journey: &mut Journey,
    source: ScheduledRoom,
    residents: &mut ResidentsAtRest,
    frame: &mut dynamics::Step,
) {
    let frames = frame.dt * REFERENCE_HZ;
    let boxes = residents.motion.boxes.values().any(|(velocity, _, fall)| {
        !fall.launch_overlaps.is_empty()
            || boxes::impact_speed2(velocity.0) >= crate::creature::BOX_DAMAGE_SPEED2
    });
    if residents.after.has_impacts() || boxes {
        with_targets(journey, source, residents, frame, |bodies, out| {
            // Existing blasts and new shots land now. Chain reactions wait one step.
            let mut blasts = std::mem::take(&mut out.after.next);
            for &(route, volume) in &out.after.reports {
                bodies.investigate(route.exit, volume, Some(route), out);
            }
            out.after.reports.clear();
            if boxes && !bodies.protected {
                for (index, raw, velocity, player) in bodies.box_hits(&out.effects.species) {
                    bodies.resolve_hit(
                        index,
                        Contact::Box {
                            raw,
                            velocity,
                            player,
                        },
                        out,
                    );
                }
            }
            bodies.commit_contacts(out);
            let mut shots = std::mem::take(&mut out.after.shots);
            shots.retain_mut(|shot| bodies.step_shot(shot, frames, &mut blasts, out));
            out.after.shots = shots;
            for blast in blasts {
                bodies.apply(blast, out);
            }
            bodies.check_supports(out);
        });
    }
    journey
        .land
        .region
        .rooms
        .get_mut(&source.key)
        .unwrap()
        .advance_water(frames);
}

pub(super) fn wall_hits(
    journey: &mut Journey,
    source: ScheduledRoom,
    residents: &mut ResidentsAtRest,
    frame: &mut dynamics::Step,
    hits: Vec<(usize, WallContact)>,
) {
    with_targets(journey, source, residents, frame, |bodies, out| {
        for (index, wall) in hits {
            bodies.resolve_hit(index, Contact::Wall(wall), out);
        }
    });
}

// Motion and projectiles resolve at different points of the same tick.
// Both must retire victims and commit drops before the room can sleep.
fn with_targets(
    journey: &mut Journey,
    source: ScheduledRoom,
    residents: &mut ResidentsAtRest,
    frame: &mut dynamics::Step,
    resolve: impl FnOnce(&mut Targets, &mut Outcome),
) {
    let ScheduledRoom { key, earshot } = source;
    let effects = &mut *frame.effects;
    let room = journey.land.region.rooms.get_mut(&key).unwrap();
    let mut bodies = Targets {
        earshot,
        protected: room.has_live_boss(),
        drops: journey
            .land
            .drops
            .get_mut(&key)
            .map_or(&mut [], Vec::as_mut_slice),
        room,
        motion: &mut residents.motion,
        units: &mut residents.creatures,
        guns: &mut residents.turrets,
        bosses: journey.land.bosses.get_mut(&key),
    };
    let mut campaign = journey.campaign.write();
    let mut out = Outcome {
        triggers: &mut campaign.triggers,
        material_sounds: &mut journey.scene.material_sounds,
        effects,
        sounds: frame.sounds,
        ear_mult: frame.ear_mult,
        hardcore: frame.hardcore,
        after: &mut residents.after,
        defeated: Vec::new(),
        floor: Vec::new(),
    };
    resolve(&mut bodies, &mut out);
    let Outcome {
        defeated,
        mut floor,
        ..
    } = out;
    if !defeated.is_empty() {
        let limit = journey.land.loot_limit();
        let difficulty = campaign.loot_difficulty(
            &journey.land.region,
            &journey.land.region.rooms[&key],
            key,
            &effects.data,
        );
        let room = journey.land.region.rooms.get_mut(&key).unwrap();
        for (index, center, owner) in defeated {
            let (_, player) = effects.players.participant(owner);
            if let Some(request) = loot::offscreen_loot(
                room,
                index,
                center,
                (difficulty, limit),
                &mut campaign.book_drops,
                &mut effects.rolls,
                &effects.data,
                loot::Opener {
                    stats: player.stats,
                    bag: player.bag,
                    catalog: &effects.catalog,
                },
                &mut floor,
            ) {
                encounters::release(
                    room,
                    &journey.land.region.encounters,
                    &request,
                    &effects.data,
                    &mut effects.rolls,
                );
            }
        }
    }
    if !floor.is_empty() {
        journey.land.drops.entry(key).or_default().extend(floor);
    }
}

struct Targets<'a> {
    drops: &'a mut [Drop],
    protected: bool,
    earshot: Option<&'a Earshot>,
    room: &'a mut Room,
    motion: &'a mut RoomMotion,
    units: &'a mut BTreeMap<usize, SleepingCreature>,
    guns: &'a mut BTreeMap<usize, SleepingTurret>,
    bosses: Option<&'a mut BTreeMap<usize, SleepingCreature>>,
}

struct Outcome<'a, 'w, 's> {
    triggers: &'a mut BTreeSet<String>,
    material_sounds: &'a mut strike::MaterialSounds,
    sounds: &'a mut Vec<SpatialCue>,
    effects: &'a mut Effects<'w, 's>,
    ear_mult: f32,
    hardcore: bool,
    after: &'a mut Window,
    defeated: Vec<(usize, Vec2, PlayerId)>,
    floor: Vec<Drop>,
}

impl Targets<'_> {
    fn commit_contacts(&mut self, out: &mut Outcome) {
        let mut impacts = std::mem::take(&mut out.after.impacts);
        for impact in impacts.drain(..) {
            match impact {
                RemoteHit::Signal(index) => {
                    let at = self.room.objects[index].center.into();
                    self.signal_device(index, at, None, out);
                }
                RemoteHit::Body(index, hit) => {
                    self.resolve_hit(index, Contact::Resident(hit), out);
                }
                RemoteHit::Environment(index, raw, kind) => {
                    let hit = Contact::Status {
                        raw,
                        kind,
                        origin: Periodic::Environment,
                    };
                    self.resolve_hit(index, hit, out);
                }
                RemoteHit::Wall(hit) => {
                    self.motion.hit_wall(self.room, &hit);
                }
            }
        }
        out.after.impacts = impacts;
    }
}

enum RemoteHit {
    Signal(usize),
    Body(usize, crate::creature::ResidentRound),
    Environment(usize, f32, u8),
    Wall(crate::breakable::WallHit),
}

#[derive(Clone, Copy)]
pub(crate) enum ResidentDevice {
    Switch(usize),
    Charge(usize, toss::TossId),
}

impl RoomMotion {
    fn live_charges(&self) -> impl Iterator<Item = (usize, &toss::Toss)> {
        self.projectiles
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.hp?.alive().then_some((i, &p.item)))
    }
}

impl Object {
    // An authored corpse may still carry spawn HP before first activation.
    // Once it exists, only a boss room shields the remains.
    fn shielded_offscreen(&self, boss_room: bool) -> bool {
        self.kind == Kind::Training
            || self.hp > 0. && self.starts_dead()
            || boss_room && (self.kind == Kind::Creature || self.is_turret())
    }
}

impl ParkedToss {
    // Both shot traces select a live casing. Resolve it in place before
    // the next fuse step can compact the projectile list.
    fn hit_round(&mut self, room: &Room, data: &PipData, kind: u8, damage: f32) -> bool {
        !room.unit_immunity(data, kind)
            && self
                .item
                .hit_charge(self.hp.as_mut().unwrap(), kind, || damage)
    }
}

impl ResidentDevice {
    pub(crate) fn passed(self) -> Passed {
        match self {
            Self::Switch(i) => Passed::Prop(i, 0),
            Self::Charge(_, id) => Passed::Body(toss::Body::Charge(id)),
        }
    }

    pub(crate) fn order(self) -> usize {
        match self {
            Self::Switch(i) => i,
            Self::Charge(..) => usize::MAX,
        }
    }
}

impl LandState {
    pub(crate) fn resident_devices(
        &self,
        key: RoomKey,
        faction: i32,
        kind: u8,
    ) -> impl Iterator<Item = (ResidentDevice, Rect)> + '_ {
        let props = self.region.rooms[&key]
            .objects
            .iter()
            .enumerate()
            .filter_map(move |(index, obj)| {
                if obj.absent_body() || !obj.impact?.accepts(obj, kind) {
                    return None;
                }
                Some((
                    ResidentDevice::Switch(index),
                    Rect::from_center_size(obj.center.into(), obj.size.into()),
                ))
            });
        let charges = self
            .rooms
            .get(&key)
            .filter(move |_| faction != toss::Body::CHARGE_FACTION)
            .into_iter()
            .flat_map(|cache| cache.motion.live_charges())
            .map(|(i, item)| (ResidentDevice::Charge(i, item.id), item.bounds()));
        props.chain(charges)
    }

    pub(crate) fn hit_resident_device(
        &mut self,
        key: RoomKey,
        target: ResidentDevice,
        hit: crate::creature::ResidentRound,
        data: &PipData,
        penetration: Option<Penetration>,
    ) -> f32 {
        let Some(cache) = self.rooms.get_mut(&key) else {
            return 0.;
        };
        match target {
            ResidentDevice::Switch(i) => cache.motion.pending.push(Trigger::Use(i, PlayerId::HOST)),
            ResidentDevice::Charge(i, _) => {
                let charge = &mut cache.motion.projectiles[i];
                if !charge.hit_round(&self.region.rooms[&key], data, hit.kind, hit.damage) {
                    return 0.;
                }
                return penetration
                    .map_or(0., |pen| pen.charge_remainder(&charge.item, hit.damage));
            }
        }
        0.
    }

    pub(crate) fn resident_targets<'a>(
        &'a self,
        key: RoomKey,
        species: &'a CreatureData,
        eligible: impl Fn(usize, &Object) -> bool + 'a,
    ) -> impl Iterator<Item = (usize, Rect, Option<&'a Brain>, Option<&'a Turret>)> + 'a {
        let cache = self.rooms.get(&key);
        let room = &self.region.rooms[&key];
        let protected = room.has_live_boss();
        let living = living_targets(
            room,
            species,
            cache.map(|c| &c.creatures),
            cache.map(|c| &c.turrets),
            move |i, obj| !obj.shielded_offscreen(protected) && eligible(i, obj),
        )
        .map(|(i, (center, size), brain, gun)| {
            (i, Rect::from_center_size(center, size), brain, gun)
        });
        // Unit.die removes the former allegiance. Use the body's current
        // pose, not the spawn point, and never add it to the AI's marks.
        let bodies = cache
            .into_iter()
            .flat_map(|c| &c.motion.corpses)
            .filter_map(move |(prop, unit, body)| {
                let obj = room.objects.get(prop.0)?;
                (!protected && obj.combat_target() && obj.hp <= 0. && body.intact())
                    .then(|| (prop.0, body.shot_bounds(unit.position.0), None, None))
            });
        living.chain(bodies)
    }

    pub(crate) fn resident_impact(
        &mut self,
        key: RoomKey,
        index: usize,
        mut round: crate::creature::ResidentRound,
        penetration: Option<Penetration>,
    ) -> f32 {
        let Some(cache) = self.rooms.get_mut(&key) else {
            return 0.;
        };
        let mut left = 0.;
        if let Some(pen) = penetration {
            let room = &self.region.rooms[&key];
            let obj = &room.objects[index];
            let unit = if obj.hp <= 0. {
                cache
                    .motion
                    .corpse_slot(index)
                    .map(|slot| &mut cache.motion.corpses[slot].1)
            } else {
                wake_resident(
                    room,
                    index,
                    pen.actors,
                    pen.stats.difficulty == 4,
                    &mut cache.creatures,
                    &mut cache.turrets,
                    self.bosses.get_mut(&key),
                )
            };
            let hp = unit.as_ref().map_or(obj.hp, |u| u.health.0);
            let mount = cache.turrets.get_mut(&index).map(|t| &mut t.mount);
            left = pen.through(
                room,
                (index, hp),
                unit.map(|u| &mut u.brain),
                mount,
                &mut round,
            );
            if round.wound.is_none() {
                return left;
            }
        }
        cache.after.impacts.push(RemoteHit::Body(index, round));
        left
    }

    pub(crate) fn resident_wall(&mut self, key: RoomKey, hit: crate::breakable::WallHit) {
        if let Some(cache) = self.rooms.get_mut(&key) {
            cache.after.impacts.push(RemoteHit::Wall(hit));
        }
    }

    pub(crate) fn resident_explosion(
        &mut self,
        key: RoomKey,
        at: Vec2,
        spec: &crate::creature::Secretion,
        splash: f32,
        faction: i32,
        effects: HitEffects,
    ) {
        if let Some(cache) = self.rooms.get_mut(&key) {
            let hit = burst::resident_blast(at, spec, splash, faction, effects);
            cache.after.explode(hit, spec.pulses, None);
        }
    }
}

enum Contact<'a> {
    Resident(crate::creature::ResidentRound),
    Hazard {
        raw: f32,
        kind: u8,
    },
    Status {
        raw: f32,
        kind: u8,
        origin: Periodic,
    },
    Wall(WallContact),
    Burst {
        hit: Burst,
        exposure: burst::Exposure,
        entrance: Option<Pursuit>,
    },
    Box {
        raw: f32,
        velocity: Vec2,
        player: Option<PlayerId>,
    },
    Shot(&'a mut ranged::IncomingShot),
}

impl Blast {
    fn local(hit: Burst) -> Self {
        Self {
            hit,
            entrance: None,
        }
    }
}

#[cfg(test)]
pub(super) fn arena_schedule(world: &mut World, journey: Journey) -> Schedule {
    world.insert_resource(journey);
    world.insert_resource(crate::creature::tests::arena());
    test_schedule(world)
}

#[cfg(test)]
pub(super) fn test_schedule(world: &mut World) -> Schedule {
    world.init_resource::<Messages<Cue>>();
    world.init_resource::<Messages<ItemTaken>>();
    world.init_resource::<Messages<CameraImpulse>>();
    world.init_resource::<Messages<SpatialCue>>();
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs(1) / crate::SIMULATION_HZ);
    let mut schedule = Schedule::default();
    schedule.add_systems(step.run_if(active));
    schedule
}

#[cfg(all(test, feature = "client"))]
pub(super) fn gunfire_world(journey: Journey) -> (App, Entity, f32) {
    use crate::creature::{CreaturePlugin, CreatureStep, tests::arena};
    let pack = crate::content::test_game();
    let (catalog, pip) = pack.test_inventory();
    let mut app = App::new();
    app.add_plugins(PlayPlugin)
        .add_schedule(Schedule::new(FixedPostUpdate))
        .add_plugins(CreaturePlugin)
        .init_resource::<Time<Fixed>>()
        .add_systems(FixedPostUpdate, step.after(CreatureStep));
    let world = app.world_mut();
    let vitals = Vitals::new(pip.physiology);
    let hp = vitals.health;
    let avatar = world
        .spawn((Player::new(vec2(3., 1.)), vitals, Inventory::default()))
        .id();
    world.insert_resource(arena());
    world.insert_resource(pip);
    world.insert_resource(pack.decode::<CreatureData>("creatures").unwrap());
    world.insert_resource(catalog);
    world.insert_resource(pack.decode::<crate::pulse::PulseData>("pulse").unwrap());
    world.insert_resource(journey);
    world.run_schedule(FixedPreUpdate);
    world
        .resource_mut::<Time<Fixed>>()
        .advance_by(std::time::Duration::from_secs(1) / crate::SIMULATION_HZ);
    (app, avatar, hp)
}

#[cfg(all(test, feature = "client"))]
#[path = "../../../tests/unit/play/journey/offscreen.rs"]
mod tests;
