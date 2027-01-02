//! A room seam splits a sampled segment. The far side receives its unused
//! arc, not a fresh projectile or a second acceleration step.
use super::*;
use crate::{creature::Pursuit, room::RoomKey};

pub(in crate::play::ranged) struct Transit {
    exit: Option<(Vec2, IVec2)>,
    destination: Option<RoomKey>,
    entrance: Option<Pursuit>,
    tail: Option<Segment>,
}

impl Flights {
    /// A room switch retires the muzzle and local entity ids, not the projectile.
    pub(in crate::play) fn park(self, shots: &mut Vec<IncomingShot>) {
        for mut shot in self.ordinary.into_iter().chain(self.through) {
            shot.designated = None;
            shots.push(shot);
        }
    }

    pub(in crate::play) fn drain_exits(&mut self) -> impl Iterator<Item = (RoomKey, IncomingShot)> {
        let pending = |s: &mut Flight| s.transit.as_ref().is_some_and(|t| t.destination.is_some());
        self.ordinary
            .extract_if(.., pending)
            .chain(self.through.extract_if(.., pending))
            .map(|mut shot| {
                let key = shot.transit.as_mut().unwrap().destination.take().unwrap();
                (key, shot)
            })
    }

    pub(in crate::play) fn resume(&mut self, mut shot: IncomingShot) {
        shot.set_entrance(None);
        shot.path.resume_trail();
        self.launch(shot);
    }
}

impl Segment {
    /// First intersection in the direction of travel. Muzzles can protrude
    /// past the edge, in which case the entire first step lies in the next room.
    fn edge(&self, sample: Vec2, room: &Room) -> Option<(Vec2, IVec2, f32)> {
        let limit = vec2(room.columns as f32, room.rows as f32);
        let delta = sample - self.previous;
        let mut first = 1.;
        let mut dir = IVec2::ZERO;
        for axis in 0..2 {
            let end = if sample[axis] < 0. && delta[axis] < 0. {
                0.
            } else if sample[axis] >= limit[axis] && delta[axis] > 0. {
                limit[axis]
            } else {
                continue;
            };
            let t = ((end - self.previous[axis]) / delta[axis]).clamp(0., 1.);
            if dir == IVec2::ZERO || t < first {
                first = t;
                dir = IVec2::ZERO;
                dir[axis] = delta[axis].signum() as i32;
            }
        }
        let edge = (self.previous + delta * first)
            .clamp(Vec2::ZERO, vec2(limit.x.next_down(), limit.y.next_down()));
        let elapsed = self.dt * (self.index as f32 - 1. + first) / self.count as f32;
        (dir != IVec2::ZERO).then_some((edge, dir, elapsed))
    }

    pub(super) fn depart(
        &self,
        shot: &mut Flight,
        scene: &Scene,
        fx: &mut MessageWriter<PulseFx>,
    ) -> bool {
        let Some(journey) = scene.journey else {
            return false;
        };
        let Some((edge, dir, elapsed)) = self.edge(shot.path.pos, scene.room) else {
            return false;
        };
        let Some((to, entry)) =
            journey.projectile_passage(Some(scene.room), journey.scene.at, edge, dir)
        else {
            return false;
        };
        if !shot.path.alive_after(elapsed) {
            return false;
        }
        shot.path.cross(edge, entry, elapsed, fx);
        // Only the original crossing can identify the player's firing room.
        let entrance = (matches!(shot.path.gunner, crate::pulse::Gunner::Player(_))
            && shot.effects.credits_player())
        .then(|| Pursuit::through(journey.scene.at, entry));
        self.transfer(shot, edge, entry, elapsed, Some(to));
        shot.set_entrance(entrance);
        true
    }

    fn transfer(
        &self,
        shot: &mut Flight,
        edge: Vec2,
        entry: Vec2,
        elapsed: f32,
        destination: Option<RoomKey>,
    ) {
        shot.designated = None;
        shot.crossed.retain(Passed::survives_crossing);
        shot.transit = Some(Box::new(Transit {
            destination,
            entrance: None,
            exit: None,
            tail: (elapsed < self.dt)
                .then(|| Self::between(entry, entry + (self.to - edge), self.dt - elapsed)),
        }));
    }
}

impl Flight {
    pub(in crate::play) fn entrance(&self) -> Option<Pursuit> {
        self.transit.as_ref()?.entrance
    }

    pub(in crate::play) fn set_entrance(&mut self, entrance: Option<Pursuit>) {
        if let Some(transit) = &mut self.transit {
            transit.entrance = entrance;
        }
    }

    pub(in crate::play) fn pending_edge(&self) -> Option<(Vec2, IVec2)> {
        self.transit.as_ref()?.exit
    }

    pub(in crate::play) fn arrive(&mut self, entry: Vec2) {
        let transit = self.transit.as_mut().unwrap();
        transit.exit = None;
        let offset = entry - self.path.pos;
        if let Some(tail) = &mut transit.tail {
            tail.from += offset;
            tail.to += offset;
            tail.previous += offset;
        }
        self.path.pos = entry;
        self.path.resume_trail();
    }

    pub(super) fn tail(&mut self) -> Option<Segment> {
        self.transit.as_mut()?.tail.take()
    }

    // The same sample cursor survives damage resolution. In particular,
    // an overlapping second target must see the residual damage immediately.
    pub(in crate::play) fn step(
        &mut self,
        room: &Room,
        arc: &mut Segment,
        mut target: impl FnMut(Vec2, Vec2, &[Passed]) -> Option<ShotTarget>,
    ) -> ShotStep {
        while let Some(sample) = arc.sample(self, room, None) {
            let at = self.path.pos;
            match sample {
                Sample::Edge => {
                    if let Some((edge, dir, elapsed)) = arc.edge(at, room)
                        && self.path.alive_after(elapsed)
                    {
                        self.path.advance_hidden(edge, elapsed);
                        arc.transfer(self, edge, edge, elapsed, None);
                        self.transit.as_mut().unwrap().exit = Some((edge, dir));
                        return ShotStep::Flying;
                    }
                    return ShotStep::Stopped(self.detonate(arc.previous));
                }
                Sample::Wall(_) if self.blast.is_none() => {
                    return ShotStep::Wall(at.floor().as_ivec2(), at);
                }
                Sample::Wall(_) => return ShotStep::Stopped(self.detonate(arc.previous)),
                Sample::Splash => continue,
                Sample::Targets => {}
            }
            if let Some(hit) = target(arc.previous, at, &self.crossed) {
                self.crossed.push(match hit {
                    ShotTarget::Object(i, _) | ShotTarget::Switch(i) => {
                        Passed::Prop(i, room.objects[i].generation())
                    }
                    ShotTarget::Charge(_, id) => Passed::Body(toss::Body::Charge(id)),
                });
                if arc.state.stopped() {
                    self.pierce = 0.;
                } else {
                    arc.state = Progress::Resample;
                }
                return ShotStep::Candidate(hit, self.path.distance_at(arc.elapsed()));
            }
        }
        if !arc.state.stopped() && self.path.advance_clock(arc.dt) {
            ShotStep::Flying
        } else {
            ShotStep::Stopped(self.detonate(self.path.pos))
        }
    }
}
