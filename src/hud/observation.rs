//! GUI.setVisibility. The nested flash keeps playing while the parent
//! timeline moves between fully alerted frames, then stops blank.
use super::rect;
use crate::{
    client::{LocalMotion, PlayerView, ViewOf},
    creature::Senses,
    motor::Player,
    pip::Menu,
    room::{HudArt, REFERENCE_HZ, TILE},
    story::StoryState,
    vector::Artwork,
};
use bevy::prelude::*;

#[derive(Component, Default)]
pub struct Observation {
    flash: Option<f64>,
    frame: Option<usize>,
}

impl Observation {
    fn sample(&mut self, ratio: Option<f32>, now: f64) -> Option<usize> {
        const CROSS: usize = 40;
        let frame = ratio
            .filter(|&v| v >= 0.15)
            .map(|v| (v * 40.).floor() as usize + 1);
        if frame.is_some_and(|f| f >= CROSS) {
            let start = self.flash.get_or_insert(now);
            let tick = ((now - *start) * f64::from(REFERENCE_HZ)) as usize;
            (tick < 29).then_some(CROSS + tick)
        } else {
            self.flash = None;
            frame
        }
    }
}

pub(super) fn setup(commands: &mut Commands, camera: Entity) {
    commands.spawn((
        ViewOf(camera),
        UiTargetCamera(camera),
        Observation::default(),
        Visibility::Hidden,
        rect(0., 0., 0., 0.),
        ImageNode {
            image_mode: bevy::ui::widget::NodeImageMode::Stretch,
            ..default()
        },
    ));
}

pub(super) fn update(
    players: Query<(
        &crate::play::PlayerId,
        &Player,
        &Senses,
        Option<&LocalMotion>,
        &crate::play::Vitals,
    )>,
    journey: Res<crate::play::Journey>,
    cameras: Query<(&Camera, &GlobalTransform, &PlayerView)>,
    (menu, story): (Res<Menu>, Res<StoryState>),
    (time, fixed): (Res<Time<Virtual>>, Res<Time<Fixed>>),
    (art, server): (Res<HudArt>, Res<Artwork>),
    mut widgets: Query<(
        &ViewOf,
        &mut Observation,
        &mut Node,
        &mut Visibility,
        &mut ImageNode,
    )>,
) {
    for (view, mut meter, mut node, mut visible, mut image) in &mut widgets {
        let (camera, transform, actors) = cameras.get(view.0).unwrap();
        let Ok((&owner, actor, senses, predicted, stats)) = players.get(actors.owner) else {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        };
        let ratio = senses
            .indicator()
            .filter(|_| stats.active() && !journey.in_combat(owner));
        let frame = meter.sample(ratio, time.elapsed_secs_f64());
        let Some(frame) = frame.filter(|_| {
            !menu.open_for(actors.seat) && story.for_actor(actors.seat).is_none_or(|s| s.hud)
        }) else {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        };
        let feet = LocalMotion::feet_at(actor, predicted, fixed.overstep_fraction());
        let Ok(point) =
            camera.world_to_viewport(transform, (feet + Vec2::Y * (80. / TILE)).extend(0.))
        else {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        };
        let (track, index) = if frame < 40 {
            ("visibility", frame)
        } else {
            ("detected", frame - 39)
        };
        let [x, y, width, height] = art.0[track];
        // Keep both tracks on one baseline. The tallest frame's lower edge
        // clears the head even when the camera scales the world below 1:1.
        let [_, top, _, height_max] = art.0["detected"];
        let point = point / super::camera_scale(camera) - Vec2::Y * (top + height_max);
        let next = rect(point.x + x, point.y + y, width, height);
        node.set_if_neq(next);
        if meter.frame != Some(frame) {
            if meter.frame.is_none() {
                image.image = server.load("hud/visibility");
            }
            let [u, v, w, h] = art.0[&format!("{track}/{index}")];
            image.rect = Some(Rect::new(u, v, u + w, v + h));
            meter.frame = Some(frame);
        }
        visible.set_if_neq(Visibility::Inherited);
    }
}

#[test]
fn cross_plays_once_until_suspicion_drops() {
    let mut meter = Observation::default();
    assert_eq!(meter.sample(None, 0.), None);
    assert_eq!(meter.sample(Some(0.149), 0.), None);
    assert_eq!(meter.sample(Some(0.15), 0.), Some(7));
    assert_eq!(meter.sample(Some(0.96), 0.), Some(39));
    assert_eq!(meter.sample(Some(0.975), 0.), Some(40));
    assert_eq!(meter.sample(Some(1.), 0.5), Some(55));
    assert_eq!(meter.sample(Some(2.), 1.), None);
    assert_eq!(meter.sample(Some(1.2), 2.), None);
    assert_eq!(meter.sample(Some(0.5), 3.), Some(21));
    assert_eq!(meter.sample(Some(1.), 4.), Some(40));
}
