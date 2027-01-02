//! UnitPet keeps its chosen point between decisions. Turning the player
//! or finishing a U command does not immediately move that point.
use super::*;

#[derive(Clone)]
pub(super) struct Station {
    center: Vec2,
    perch: Option<Entity>,
    recheck: f32,
}

impl Station {
    pub(super) fn hover(center: Vec2, recheck: f32) -> Self {
        Self {
            center,
            perch: None,
            recheck,
        }
    }

    fn choose(room: &Room, actor: &Player, body: &Shield, shelves: &[Shelf]) -> Self {
        let facing = f32::from(actor.facing);
        let half = Vec2::Y * body.half.y;
        let mut feet = actor.feet + vec2(-120. * facing, 80.) / TILE;
        feet = feet.clamp(
            vec2(60., 40.) / TILE,
            vec2(room.columns as f32, room.rows as f32) - vec2(60., 80.) / TILE,
        );
        if let Some(shelf) = shelves.iter().find(|s| {
            let dy = (s.top.y - feet.y) * TILE;
            (s.top.x - feet.x).abs() < s.width * 0.5
                && dy > -40.
                && dy < 80.
                && room.clear_for(s.top, body.half * 2.)
        }) {
            return Self {
                center: shelf.top + half,
                perch: Some(shelf.id),
                recheck: 0.,
            };
        }
        if room.clear_for(feet, body.half * 2.) {
            return Self::hover(feet + half, 0.);
        }
        let grid = feet.floor() + vec2(0.5, 1. / TILE);
        let point = [
            Vec2::ZERO,
            vec2(facing, -1.),
            vec2(facing, -2.),
            vec2(facing * 2., -2.),
        ]
        .into_iter()
        .map(|d| grid + d)
        .find(|&p| room.clear_for(p, body.half * 2.))
        .unwrap_or(actor.feet);
        Self::hover(point + half, 0.)
    }
}

pub(super) fn owner_distance_squared(room: &Room, actor: &Player, body: &Shield) -> f32 {
    // Obj.getRasst2 measures to the upper quarter of the player's body.
    let eye = actor.feet + Vec2::Y * (actor.height(room) * 0.75);
    body.center.distance_squared(eye)
}

impl Pet {
    pub(super) fn follow_goal(
        &mut self,
        room: &Room,
        actor: &Player,
        body: &Shield,
        shelves: &[Shelf],
        step: f32,
    ) -> (Vec2, bool) {
        let shelves = if self.fighting || self.kind == Kind::Moon {
            &[]
        } else {
            shelves
        };
        if let Some(point) = &mut self.station {
            point.recheck -= step;
            let moved = point.perch.is_some_and(|id| {
                !shelves.iter().any(|s| {
                    s.id == id
                        && (s.top + Vec2::Y * body.half.y).distance_squared(point.center)
                            <= (1. / TILE).powi(2)
                })
            });
            let follow = if self.fighting { 600. } else { 200. };
            if moved
                || point.recheck <= 0.
                    && (owner_distance_squared(room, actor, body) > (follow / TILE).powi(2)
                        || room.wet(body.center + Vec2::Y * body.half.y * 0.5))
            {
                self.station = None;
            }
        }
        let point = self
            .station
            .get_or_insert_with(|| Station::choose(room, actor, body, shelves));
        if point.recheck <= 0. {
            point.recheck = if actor.velocity.x.abs() > 2. * SPEED_UNIT {
                fastrand::u8(10..30)
            } else {
                fastrand::u8(30..130)
            } as f32;
        }
        (point.center, point.perch.is_some())
    }
}

#[test]
fn a_nearby_companion_keeps_its_order_and_perch_when_the_owner_turns() {
    let room = Room::test_grid(24, 10);
    let mut actor = Player::new(vec2(7., 3.));
    let mut body = Shield {
        owner: PlayerId::HOST,
        center: vec2(10., 4.5),
        half: Vec2::splat(19. / TILE),
        power: None,
    };
    let mut pet = Pet::new(Kind::Owl, None, body.center);
    pet.station = Some(Station::hover(body.center, 0.));
    let turn = 130.; // Longer than either authored decision interval.
    assert_eq!(
        pet.follow_goal(&room, &actor, &body, &[], turn),
        (body.center, false)
    );

    actor.feet.x = 17.;
    let shelf = Shelf {
        id: Entity::PLACEHOLDER,
        top: vec2(14., 5.),
        previous_top: None,
        width: 1.,
        mat: 0,
    };
    let on_box = (shelf.top + Vec2::Y * body.half.y, true);
    let shelves = [shelf];
    assert_eq!(
        pet.follow_goal(&room, &actor, &body, &shelves, turn),
        on_box
    );
    actor.facing = -1;
    body.center = on_box.0;
    assert_eq!(
        pet.follow_goal(&room, &actor, &body, &shelves, turn),
        on_box
    );
    // Lifting the supporting box makes the bird leave immediately.
    let (new_point, perched) = pet.follow_goal(&room, &actor, &body, &[], 1.);
    assert!(!perched && new_point.x > actor.feet.x);
}
