//! Penetration resumes the same sweep after the previous target has taken the hit.
use super::*;
use crate::play::strike::{AUDIBLE_DECALS, HitArea};

mod crossing;
pub(super) use crossing::Transit;

impl crate::room::Object {
    pub(in crate::play) fn intercepts_round(
        &self,
        index: usize,
        crossed: &[Passed],
        switch: bool,
        health: Option<&Health>,
    ) -> bool {
        if crossed.contains(&Passed::Prop(index, self.generation())) {
            return false;
        }
        if switch {
            return !self.absent_body();
        }
        // Corpses lose their allegiance. The silhouette check rejects a
        // dead slot with no intact body in either room.
        match health {
            Some(hp) if hp.alive() => {
                self.direct_player_target() && (!self.opened || self.mechanical_trap())
            }
            Some(_) => self.kind == Kind::Creature && self.combat_target(),
            None => false,
        }
    }
}

impl Flight {
    fn contact(
        &mut self,
        scene: &Scene,
        previous: Vec2,
        distance: f32,
        avoidance: &mut Avoidance,
    ) -> Option<(Impact, u8, Passed)> {
        let direction = self.path.dir;
        let impact = |entity, contact, material, key| {
            (Impact::creature(entity, contact, direction), material, key)
        };
        for (entity, bounds, body) in toss::living(scene.bodies) {
            let key = Passed::Body(body);
            if !bounds.contains(self.path.pos) || self.crossed.contains(&key) {
                continue;
            }
            if matches!(body, toss::Body::Phoenix(_)) && !self.hits(distance, 1.) {
                self.crossed.push(key);
                continue;
            }
            return Some(impact(entity, self.path.pos, body.material(), key));
        }
        if self.effects.weapon == Some(strike::PlayerWeapon::Projectile) {
            for player in avoidance.teammates(self.effects.owner) {
                let key = Passed::Player(player.id);
                if !player.bounds.contains(self.path.pos) || self.crossed.contains(&key) {
                    continue;
                }
                if self.hits(distance, player.dexterity) {
                    return Some(impact(player.entity, self.path.pos, 10, key));
                }
                self.crossed.push(key);
            }
        }
        loop {
            // A corpse changes ECS archetype. Break ties at a shared sample by
            // room slot, as in the sleeping room, even after a death or revisit.
            let (prop, entity, remains, switch, hit_center, at) = scene
                .props
                .iter()
                .filter_map(|candidate| {
                    let prop = candidate.prop.0;
                    let obj = &scene.room.objects[prop];
                    let switch = candidate.activates(obj, self.kind);
                    if !obj.intercepts_round(prop, &self.crossed, switch, candidate.health) {
                        return None;
                    }
                    let remains = candidate.remains.is_some();
                    let (center, at) =
                        candidate.sample(obj, HitArea::Silhouette, previous, self.path.pos)?;
                    Some((prop, candidate.entity, remains, switch, center, at))
                })
                .min_by_key(|&(prop, ..)| prop)?;
            let obj = &scene.room.objects[prop];
            let key = Passed::Prop(prop, obj.generation());
            if switch {
                return Some((Impact::Switch(prop, self.path.pos), obj.mat, key));
            }
            if remains {
                return Some(impact(entity, self.path.pos, obj.mat, key));
            }
            let attack = self.incoming(self.designated == Some(entity));
            let response = avoidance.assess(entity, obj, self.kind, direction, attack);
            let retracted = obj.is_turret()
                && scene
                    .mounts
                    .get(entity)
                    .is_ok_and(|mount| mount.retracted(obj));
            let Some(material) = self.connect(at, distance, &response, retracted) else {
                self.crossed.push(key);
                if !matches!(response, Reaction::Transparent | Reaction::Immune)
                    && !obj.mechanical_trap()
                    && !retracted
                    && !self.path.streaming()
                {
                    avoidance.miss(entity, hit_center);
                }
                continue;
            };
            return Some(impact(entity, at, material, key));
        }
    }

    pub(in crate::play) fn incoming(&self, locked: bool) -> Incoming {
        if locked {
            Incoming::Locked
        } else {
            Incoming::Flight {
                speed: self.path.span * TILE,
            }
        }
    }

    // A thin barrel can be struck between samples. Only a confirmed hit
    // moves the impact or blast to that intersection.
    pub(in crate::play) fn connect(
        &mut self,
        at: Vec2,
        distance: f32,
        response: &Reaction,
        retracted: bool,
    ) -> Option<u8> {
        let Reaction::Ordinary { dexter, material } = response else {
            return None;
        };
        if !self.hits(distance, if retracted { 10. } else { *dexter }) {
            return None;
        }
        self.path.pos = at;
        Some(*material)
    }

    pub(in crate::play) fn detonate_here(&mut self) -> Option<burst::Burst> {
        self.detonate(self.path.pos)
    }

    pub(in crate::play) fn direction(&self) -> Vec2 {
        self.path.dir
    }

    pub(in crate::play) fn impulse(&self) -> Vec2 {
        self.path.dir * self.knock * SPEED_UNIT
    }

    pub(in crate::play) fn pierce(&mut self, armor: f32, wound: f32, maximum: f32) -> bool {
        if self.blast.is_some() || self.pierce <= 0. {
            return false;
        }
        let left = remaining(self.damage, self.pierce, armor, wound, maximum);
        if left <= 0. {
            // Stopping impact effects still need the incident power.
            return false;
        }
        self.damage = left;
        true
    }

    fn detonate(&mut self, at: Vec2) -> Option<burst::Burst> {
        self.blast.take().map(|mut blast| {
            self.pierce = 0.;
            blast.center = at;
            blast
        })
    }

    pub(in crate::play) fn blow(&self, target: Impact) -> Blow {
        Blow {
            target,
            damage: self.damage,
            force: self.force,
            impulse: self.impulse(),
            kind: self.kind,
            audible: AUDIBLE_DECALS.contains(&self.effects.decal),
            effects: self.effects,
        }
    }
}

#[derive(Clone, Copy)]
enum Progress {
    Advance,
    Resample,
    Pending(Passed, u8),
    Departed,
    Stopped,
}

impl Progress {
    // Only the piercing sweep can let a pending contact continue.
    fn stopped(self) -> bool {
        matches!(self, Self::Pending(..) | Self::Stopped)
    }
}

enum Sample {
    Edge,
    Splash,
    Wall(u8),
    Targets,
}

pub(in crate::play) struct Segment {
    from: Vec2,
    to: Vec2,
    count: u32,
    index: u32,
    dt: f32,
    following: f32,
    previous: Vec2,
    state: Progress,
}

impl Segment {
    pub(in crate::play) fn new(shot: &mut Flight, dt: f32) -> Self {
        if let Some(mut tail) = shot.tail() {
            tail.following = dt;
            return tail;
        }
        let from = shot.path.pos;
        let to = shot.path.destination(dt);
        Self::between(from, to, dt)
    }

    fn between(from: Vec2, to: Vec2, dt: f32) -> Self {
        Self {
            from,
            to,
            count: samples(from, to),
            dt,
            following: 0.,
            previous: from,
            index: 0,
            state: Progress::Advance,
        }
    }

    fn place_sample(&self, path: &mut Trajectory) {
        path.pos = path.sample(
            self.from,
            self.to,
            self.dt,
            self.index as f32 / self.count as f32,
        );
    }

    fn elapsed(&self) -> f32 {
        self.dt * self.index as f32 / self.count as f32
    }

    // Bullet.run checks water, terrain, then every overlapping unit at a
    // sample. A hit can pause that search, but never consumes another tick.
    fn sample(
        &mut self,
        shot: &mut Flight,
        room: &Room,
        fx: Option<&mut MessageWriter<PulseFx>>,
    ) -> Option<Sample> {
        if matches!(self.state, Progress::Resample) {
            // A pierced outline may have moved the impact back from the
            // sample. Restore the endpoint without integrating time again.
            self.place_sample(&mut shot.path);
            self.state = Progress::Advance;
        } else {
            if !matches!(self.state, Progress::Advance) {
                return None;
            }
            if self.index == self.count {
                // Complete an imported tail before integrating the new step,
                // whether the player followed the shot into this room or not.
                if self.following <= 0. || !shot.path.alive_after(self.dt) {
                    return None;
                }
                shot.path.advance_clock(self.dt);
                *self = Self::new(shot, self.following);
            }
            self.index += 1;
            self.previous = shot.path.pos;
            self.place_sample(&mut shot.path);
            if !room.contains_point(shot.path.pos) {
                return Some(Sample::Edge);
            }
            let wet = room.wet(shot.path.pos);
            let water = match fx {
                Some(out) => shot.path.water(wet, shot.kind, shot.damage, out),
                None => shot.path.water_contact(wet, shot.kind),
            };
            match water {
                WaterContact::Steam => self.state = Progress::Stopped,
                WaterContact::Splash => {
                    self.state = Progress::Resample;
                    return Some(Sample::Splash);
                }
                WaterContact::Clear => {}
            }
        }
        if let Some(tile) = room.ray_blocker(shot.path.pos) {
            self.state = Progress::Stopped;
            return Some(Sample::Wall(tile.mat));
        }
        Some(Sample::Targets)
    }

    fn next(
        &mut self,
        shot: &mut Flight,
        scene: &Scene,
        avoidance: &mut Avoidance,
        fx: &mut MessageWriter<PulseFx>,
    ) -> Option<(Impact, u8)> {
        while let Some(sample) = self.sample(shot, scene.room, Some(fx)) {
            match sample {
                Sample::Edge => {
                    if self.depart(shot, scene, fx) {
                        self.state = Progress::Departed;
                        break;
                    }
                    // Keep the terminal sample (and any blast) inside
                    // this room even if the muzzle was already over an edge.
                    let limit = vec2(
                        (scene.room.columns as f32).next_down(),
                        (scene.room.rows as f32).next_down(),
                    );
                    shot.path.pos = shot.path.pos.clamp(Vec2::ZERO, limit);
                    self.state = Progress::Stopped;
                    break;
                }
                Sample::Splash => return Some((Impact::Surface(shot.path.pos, 11), 11)),
                Sample::Wall(material) => {
                    let cell = shot.path.pos.floor().as_ivec2();
                    return Some((Impact::Wall(cell, shot.path.pos), material));
                }
                Sample::Targets => {}
            }
            let distance = shot.path.distance_at(self.elapsed());
            if let Some((target, material, key)) =
                shot.contact(scene, self.previous, distance, avoidance)
            {
                self.state = match target {
                    Impact::Creature { .. } if !self.state.stopped() => {
                        Progress::Pending(key, material)
                    }
                    _ => Progress::Stopped,
                };
                return Some((target, material));
            }
        }
        None
    }

    fn finish(self, shot: &mut Flight, fx: &mut MessageWriter<PulseFx>) -> bool {
        if matches!(self.state, Progress::Departed) {
            return true;
        }
        shot.path
            .finish(self.from, self.dt, self.state.stopped(), fx)
    }
}

struct Scene<'a, 'w, 's> {
    room: &'a Room,
    journey: Option<&'a Journey>,
    props: &'a Contacts<'w, 's>,
    bodies: &'a toss::Bodies<'w, 's>,
    mounts: &'a Query<'w, 's, &'static crate::creature::Turret>,
}

impl Flight {
    fn impact(&self, material: u8, fx: &mut MessageWriter<PulseFx>) {
        fx.write(PulseFx::Impact {
            art: crate::pulse::ImpactArt::Projectile(self.path.symbol.clone()),
            decal: self.effects.decal,
            at: self.path.pos,
            direction: self.path.dir,
            material,
            power: self.damage,
        });
    }

    pub(super) fn travel(
        &mut self,
        dt: f32,
        room: &Room,
        props: &Contacts<'_, '_>,
        out: &mut Effects,
    ) -> bool {
        let mut step = Segment::new(self, dt);
        let scene = Scene {
            room,
            journey: out.journey.as_deref(),
            props,
            mounts: &out.mounts,
            bodies: &out.bodies,
        };
        let fx = &mut out.fx;
        let mut impact = None;
        while let Some((target, material)) = step.next(self, &scene, &mut out.avoidance, fx) {
            if step.state.stopped() {
                if self.blast.is_some() {
                    // Keep explosions on the visible side of solid terrain.
                    impact = Some(if matches!(target, Impact::Wall(..)) {
                        step.previous
                    } else {
                        self.path.pos
                    });
                    if self.damage <= 0. || !matches!(target, Impact::Creature { .. }) {
                        break;
                    }
                } else {
                    self.impact(material, fx);
                }
            }
            out.hits.write(self.blow(target));
        }
        let live = step.finish(self, fx);
        // Bullet.popadalo and expiry converge on one explosion. Steam,
        // the room boundary and expiry don't necessarily produce a Blow.
        if !live && let Some(blast) = self.detonate(impact.unwrap_or(self.path.pos)) {
            if blast.visual == burst::BlastFx::Impact {
                // Bullet.explVis owns this clip independently of the hit
                // material. Use the airburst result even on untyped terrain.
                self.impact(100, fx);
            }
            out.bursts.write(blast);
        }
        live
    }
}

/// A single stack cursor covers all penetrating rounds. An early return from
/// damage (snare, switch, stale entity) leaves the default solid contact in place.
pub(in crate::play) struct Sweep<'a> {
    shots: &'a mut Vec<Flight>,
    dt: f32,
    index: usize,
    step: Option<Segment>,
}

impl<'a> Sweep<'a> {
    pub(in crate::play) fn new(flights: &'a mut Flights, dt: f32) -> Self {
        Self {
            shots: &mut flights.through,
            dt,
            index: 0,
            step: None,
        }
    }

    pub(in crate::play) fn is_empty(&self) -> bool {
        self.shots.is_empty()
    }

    pub(in crate::play) fn next(
        &mut self,
        room: &Room,
        journey: Option<&Journey>,
        props: &Contacts<'_, '_>,
        bodies: &toss::Bodies<'_, '_>,
        mounts: &Query<'_, '_, &'static crate::creature::Turret>,
        avoidance: &mut Avoidance,
        fx: &mut MessageWriter<PulseFx>,
    ) -> Option<Blow> {
        let scene = Scene {
            room,
            journey,
            props,
            mounts,
            bodies,
        };
        while let Some(shot) = self.shots.get_mut(self.index) {
            let mut step = self
                .step
                .take()
                .unwrap_or_else(|| Segment::new(shot, self.dt));
            if let Progress::Pending(_, material) = step.state {
                step.state = Progress::Stopped;
                shot.impact(material, fx);
            }
            if let Some((target, material)) = step.next(shot, &scene, avoidance, fx) {
                if matches!(step.state, Progress::Stopped) {
                    shot.impact(material, fx);
                }
                self.step = Some(step);
                return Some(shot.blow(target));
            }
            if !step.finish(shot, fx) {
                shot.damage = 0.;
            }
            self.index += 1;
        }
        self.shots.retain(|shot| shot.damage > 0.);
        None
    }

    pub(in crate::play) fn resolve(&mut self, armor: f32, wound: f32, maximum: f32) {
        let Some(step) = self.step.as_mut() else {
            return;
        };
        let Progress::Pending(key, material) = &mut step.state else {
            return;
        };
        let shot = &mut self.shots[self.index];
        if shot.pierce(armor, wound, maximum) {
            shot.crossed.push(*key);
            step.state = Progress::Resample;
        } else if armor > 0. && wound <= 0. {
            *material = 1;
        }
    }
}

// Unit.damage charges armor against the projectile before crits. The
// target's maximum HP is compared with the actual wound, not capped HP loss.
pub(crate) fn remaining(power: f32, pierce: f32, armor: f32, wound: f32, maximum: f32) -> f32 {
    if pierce <= 0. {
        return 0.;
    }
    let power = (power - armor / pierce).max(0.);
    if wound <= 0. {
        power
    } else if maximum > wound * 20. {
        0.
    } else {
        power * (1. - (1. - pierce) * (maximum / wound).min(1.))
    }
}

#[test]
fn penetration_charges_protection_before_scaling_by_the_final_wound() {
    // A 50% piercing round pays 20 for 10 armor. A critical wound can
    // exhaust the target's full HP pool with less resistance.
    assert_eq!(remaining(100., 0.5, 10., 80., 100.), 40.);
    assert_eq!(remaining(100., 0.5, 10., 200., 100.), 60.);
    assert_eq!(remaining(100., 0.5, 10., 5., 100.), 40.);
    assert_eq!(remaining(100., 0.5, 10., 4., 100.), 0.);
    assert_eq!(remaining(100., 0.5, 55., 20., 100.), 0.);
}
