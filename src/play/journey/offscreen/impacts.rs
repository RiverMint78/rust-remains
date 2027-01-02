//! Box.attDrop for rooms outside the live physics world.
use super::*;
use std::cell::LazyCell;

impl Targets<'_> {
    pub(super) fn box_hits(
        &mut self,
        data: &CreatureData,
    ) -> Vec<(usize, f32, Vec2, Option<PlayerId>)> {
        let mut hits = Vec::new();
        let mut boxes = std::mem::take(&mut self.motion.boxes);
        for (&source, (velocity, _, fall)) in &mut boxes {
            // The damage sample is shared by this box's contacts. Momentum
            // changes after each hit, just as it does in the live room.
            let speed2 = boxes::impact_speed2(velocity.0);
            let body = &self.room.objects[source];
            let slow = speed2 < crate::creature::BOX_DAMAGE_SPEED2;
            if (slow && fall.launch_overlaps.is_empty())
                || !body.spawns_entity()
                || !body.has_body()
            {
                continue;
            }
            let center = Vec2::from(body.center);
            let rotation = Rotation::radians(body.angle);
            // The first step after departure may precede solver creation.
            // Only a contact with a protrusion needs a fallback collider.
            let fallback = LazyCell::new(|| body.furniture_collider());
            let collider = self
                .motion
                .scene
                .as_ref()
                .and_then(|s| s.collider(source, body));
            let shape = || collider.unwrap_or_else(|| &fallback);
            let overlaps = |at, size| {
                body.body_contact(shape, center, rotation, at, size)
                    .is_some()
            };
            fall.update_overlaps(
                |index| self.bounds(index, data, strike::HitArea::Body),
                overlaps,
            );
            if slow {
                continue;
            }
            for (index, obj) in self.room.objects.iter().enumerate() {
                if obj.kind != Kind::Creature
                    || self.room.encounter_boss(index)
                    || fall.launch_overlaps.contains(&index)
                    || hits.iter().any(|&(i, _, _, _)| i == index)
                {
                    continue;
                }
                let Some((at, size)) = self.bounds(index, data, strike::HitArea::Body) else {
                    continue;
                };
                if !overlaps(at, size) {
                    continue;
                }
                let brain = self.brain(index);
                if brain.is_some_and(|b| !b.accepts_box_from(source)) {
                    continue;
                }
                let Some(spec) = data.entries.get(&obj.id) else {
                    continue;
                };
                let alive = obj.hp > 0.;
                if boxes::friendly_throw(fall.lifter, obj, &spec.stats, alive) {
                    continue;
                }
                let (raw, after) =
                    spec.stats
                        .collide_box(brain, alive, body.mass, speed2, &mut velocity.0);
                hits.push((index, raw, after, fall.finish_impact()));
            }
        }
        self.motion.boxes = boxes;
        hits
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled workshop and tutorial"]
fn an_inverted_couch_hits_with_its_back_before_the_background_solver_starts() {
    let pack = crate::content::test_game();
    let data = &crate::content::CREATURES;
    let workshop = crate::content::test_land("workshop");
    let mut couch = workshop
        .rooms
        .values()
        .flat_map(|r| &r.objects)
        .find(|o| o.id == "couch" && o.has_body())
        .unwrap()
        .clone();
    couch.center = [8., 8.];
    couch.angle = std::f32::consts::PI;
    let mut region: Region = pack.decode("region").unwrap();
    let mut room = region.rooms.remove(&[3, 0, 0]).unwrap();
    let mut target = room
        .objects
        .iter()
        .find(|o| o.id == "tarakan")
        .unwrap()
        .clone();
    target.size = [4. / TILE; 2];
    target.center = [8., 8. - 28. / TILE];
    room.objects = vec![couch, target];
    let mut targets = Targets {
        drops: &mut [],
        protected: false,
        earshot: None,
        room: &mut room,
        motion: &mut default(),
        units: &mut default(),
        guns: &mut default(),
        bosses: None,
    };
    targets.motion.boxes.insert(
        0,
        (
            LinearVelocity(Vec2::NEG_Y * 20. * SPEED_UNIT),
            default(),
            default(),
        ),
    );
    assert!(matches!(targets.box_hits(data).as_slice(), [(1, damage, _, None)] if *damage > 0.));
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled tutorial"]
fn launch_overlaps_end_on_separation_even_during_a_slow_step() {
    let pack = crate::content::test_game();
    let mut region: Region = pack.decode("region").unwrap();
    let data = &crate::content::CREATURES;
    let mut room = region.rooms.remove(&[3, 0, 0]).unwrap();
    let template = |id| {
        room.objects
            .iter()
            .find(|obj| obj.id == id)
            .unwrap()
            .clone()
    };
    room.objects = vec![template("woodbox"), template("tarakan")];
    room.objects[0].center = [8., 8.];
    room.objects[0].size = [2., 1.];
    room.objects[1].center = [9.1, 8.];
    room.objects[1].size = [1., 1.];
    let mut targets = Targets {
        drops: &mut [],
        protected: false,
        earshot: None,
        room: &mut room,
        motion: &mut default(),
        units: &mut default(),
        guns: &mut default(),
        bosses: None,
    };
    let speed = LinearVelocity(Vec2::X * 20. * SPEED_UNIT);
    let fall = Falling {
        launched: true,
        lifter: Some(Lifter::Player(PlayerId(1))),
        launch_overlaps: vec![1],
        ..default()
    };
    targets.motion.boxes.insert(0, (speed, default(), fall));
    assert!(targets.box_hits(data).is_empty());
    assert!(targets.motion.boxes[&0].2.launched);
    targets.room.objects[1].center = [12., 8.];
    targets.motion.boxes.get_mut(&0).unwrap().0 = default();
    assert!(targets.box_hits(data).is_empty());
    targets.room.objects[1].center = [9.1, 8.];
    targets.motion.boxes.get_mut(&0).unwrap().0 = speed;
    assert!(
        matches!(targets.box_hits(data).as_slice(), [(1, damage, _, Some(PlayerId(1)))] if *damage > 0.)
    );
    assert!(!targets.motion.boxes[&0].2.launched);
}
