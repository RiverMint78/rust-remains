//! UnitPlayer.checkPort, actPort and alicornPort share a snapped destination.
use super::*;

const PREVIEW: f32 = 15.;
const CHARGE: f32 = 25.;
const COOLDOWN_FRAMES: f32 = 300.;

impl Defense {
    pub(in crate::play) fn take_port_charge(&mut self) -> f32 {
        self.port_marker = None;
        std::mem::take(&mut self.port_frames)
    }
}

// Flash rounds ties towards the right and down. The preview sits one tile
// above the foot position, with a pixel of clearance for the landing.
fn marker(cursor: Vec2) -> Vec2 {
    vec2((cursor.x + 0.5).floor(), (cursor.y - 0.5).ceil())
}

fn destination(room: &Room, vision: &vision::Vision, cursor: Vec2, size: Vec2) -> Option<Vec2> {
    let feet = marker(cursor) - Vec2::Y * (1. - 1. / TILE);
    // Both variants test stayX/stayY, even when crouched at the origin.
    if feet.x < size.x * 0.5
        || feet.x > room.columns as f32 - size.x * 0.5
        || feet.y < 0.
        || feet.y + size.y > room.rows as f32
        || !room.open_sky && (!vision.can_teleport(cursor) || !room.clear_for(feet, size))
    {
        return None;
    }
    Some(feet)
}

// The ordinary Q gesture precedes control. Alicorn F runs after attacking,
// so each pass must only consume gestures for the current form.
pub(in crate::play) fn blink<const ALICORN: bool>(
    (room, story): (Res<Room>, Res<StoryState>),
    (time, catalog, pip): (
        Res<Time<Fixed>>,
        Res<Catalog>,
        Res<crate::pip_data::PipData>,
    ),
    mut gestures: Query<(Entity, &PlayerId, &mut Controls, &mut Vitals)>,
    mut players: Query<(
        &mut Focus,
        &vision::Vision,
        &mut Player,
        &mut Position,
        &mut Inventory,
        PlayerPortal,
    )>,
    mut commands: Commands,
    #[cfg(feature = "client")] mut particles: MessageWriter<crate::creature::view::Fleck>,
) {
    use Action::{Attack, Interact, Punch, Telekinesis};
    for (entity, &id, mut input, mut stats) in &mut gestures {
        if stats.alicorn != ALICORN {
            continue;
        }
        let tap = if ALICORN {
            let Some(press) = input.press_edge(Punch) else {
                continue;
            };
            press.cursor
        } else {
            if !input.held(Telekinesis) && stats.spells.port_frames <= 0. {
                continue;
            }
            None
        };
        let (mut focus, vision, mut actor, mut pos, mut bag, mut portal) =
            players.get_mut(entity).unwrap();
        let pointer = tap.or(portal.pointer.0);
        let frames = stats.spells.take_port_charge();
        if !stats.active() || stats.rat_form() || story.controls(id) {
            continue;
        }
        let size = actor.standing_size(&room);
        let (feet, cost) = if ALICORN {
            input.consume(&[Punch]);
            let Some(cursor) = pointer else {
                continue;
            };
            let cost = stats.bonuses.value("alicornPortMana", 500.);
            if stats.mana < cost && stats.mana < 990. {
                focus.notify("info/overMana").at = Some(actor.feet + Vec2::Y * (20. / TILE));
                continue;
            }
            let Some(feet) = destination(&room, vision, cursor, size) else {
                continue;
            };
            (feet, cost)
        } else {
            // Camp rules still prevent lifting props and firing, but only the
            // room's explicit teleport restriction should prevent charging Q.
            // Q while holding a prop belongs to rotation and release. Never
            // start a second gesture underneath it or a simultaneous E action.
            if room.port_off
                || focus.carried.is_some()
                || focus.tele_key == telekinesis::TeleKey::Grip && !input.pressed(Telekinesis)
                || stats.spells.port_cooldown > 0.
                || input.held(Interact)
                || input.pressed(Interact)
                || input.held(Attack)
                || input.pressed(Attack)
                || input.automatic() && input.held(Telekinesis)
                || stats.bonuses.value("portPoss", 0.) == 0.
                || Cost::disabled(&stats)
            {
                continue;
            }
            let factor = stats.mana_cost();
            // AS checks portMana for readiness, then manaSpell charges portMagic
            // against the casting pool and portMana against magic health.
            let strain = 25. * factor;
            if input.held(Telekinesis) {
                let frames = frames + time.delta_secs() * REFERENCE_HZ;
                stats.spells.port_frames = frames;
                if frames > PREVIEW
                    && let Some(cursor) = pointer
                {
                    let state = if stats.mana < strain
                        || destination(&room, vision, cursor, size).is_none()
                    {
                        2
                    } else {
                        usize::from(frames >= CHARGE)
                    };
                    stats.spells.port_marker = Some((marker(cursor), state));
                }
                continue;
            }
            let Some(release) = input.release_edge(Telekinesis).filter(|_| frames >= CHARGE) else {
                continue;
            };
            if stats.mana < strain {
                focus.notify("info/overMana").at = Some(actor.feet + Vec2::Y * (20. / TILE));
                continue;
            }
            let cursor = release.cursor.or(pointer);
            let Some(feet) = cursor.and_then(|at| destination(&room, vision, at, size)) else {
                continue;
            };
            stats.spells.port_cooldown =
                (COOLDOWN_FRAMES * stats.bonuses.value("spellDown", 1.)).floor() / REFERENCE_HZ;
            if !room.practice() {
                stats.strain(strain, 0., true);
            }
            actor.velocity = Vec2::ZERO;
            commands.write_message(Cue("teleport".into(), 1.));
            (feet, 950. * factor)
        };
        let from = pos.0;
        portal.land(&room, feet, &mut actor, &mut pos, &mut bag);
        if let Some(entity) = focus.carried {
            focus.forget(entity);
        }
        stats.mana = (stats.mana - cost).max(0.);
        stats.mana_recovery = 0.;
        commands.write_message(PlayerEmission::Teleport {
            from,
            to: pos.0,
            size,
        });

        // UnitPlayer.actPort discharges at the destination before movement.
        // The ensuing burn applies even when a crystal absorbed the shock.
        let voltage = room.electro_damage();
        if !stats.alicorn && voltage > 0. && !room.protects_player() {
            let gear = health::Protection::equipped(&bag, &catalog, &pip);
            electrical::discharge(
                &mut commands,
                (&room, &time),
                (&mut actor, &mut stats, &mut bag),
                &gear,
                &mut focus,
                voltage,
                None,
            );
            if stats.apply_effect(
                &pip,
                "burning",
                pip.timed_effects["burning"].seconds,
                Some(40.),
            ) {
                focus.notify("eff_start/burning");
            }
            #[cfg(feature = "client")]
            particles.write_batch((0..40).map(|_| crate::creature::view::Fleck {
                name: "iskr",
                position: pos.0,
            }));
        }
    }
}

#[test]
fn ordinary_blink_can_finish_in_bases_but_not_where_teleport_is_disabled() {
    use crate::{
        catalog::Role,
        input::ControlsPlugin,
        pip_data::PipData,
        progression::{Contribution, Operation, Step},
    };
    use bevy::{input::ButtonState, window::WindowEvent};

    let mut room = crate::creature::tests::arena();
    room.base = true;
    room.sight.clear = true;
    let start = vec2(2., 1.);
    let cursor = vec2(3.5, 2.5);
    let actor = Player::new(start);
    let mut vision = vision::Vision::default();
    vision.enter(&room, [0; 3], &actor);
    let landing = destination(&room, &vision, cursor, actor.standing_size(&room)).unwrap();
    let mut stats = Vitals::new(default());
    stats.bonuses.add_effect(Contribution {
        #[cfg(feature = "client")]
        source: "test",
        target: "portPoss",
        step: Step(Operation::Set, 1.),
    });
    let mut app = App::new();
    let mut time = Time::<Fixed>::default();
    time.advance_by(std::time::Duration::from_secs_f32(1. / REFERENCE_HZ));
    app.add_plugins(ControlsPlugin)
        .add_message::<Cue>()
        .add_message::<PlayerEmission>()
        .init_resource::<Time<Virtual>>()
        .insert_resource(time)
        .add_systems(
            FixedUpdate,
            (
                blink::<false>,
                |mut input: crate::LocalActor<&mut Controls>| input.suppress_camp_actions(),
            )
                .chain()
                .after(ApplyControls),
        );
    #[cfg(feature = "client")]
    app.add_message::<crate::creature::view::Fleck>();
    let world = app.world_mut();
    let player = world
        .spawn((
            actor,
            Position(Vec2::ZERO),
            stats,
            Inventory::default(),
            vision,
            Pointer(Some(cursor)),
        ))
        .id();
    world.insert_resource(room);
    world.insert_resource(Catalog::fixture(&[("fixture", Role::Equipment)]));
    world.init_resource::<PipData>();
    world.init_resource::<StoryState>();

    let button = |state| {
        WindowEvent::MouseButtonInput(bevy::input::mouse::MouseButtonInput {
            button: MouseButton::Right,
            state,
            window: Entity::PLACEHOLDER,
        })
    };
    for (blocked, end) in [(true, start), (false, landing)] {
        world.resource_mut::<Room>().port_off = blocked;
        world.write_message(button(ButtonState::Pressed));
        world.run_schedule(PreUpdate);
        for _ in 0..30 {
            world.run_schedule(FixedUpdate);
        }
        world.write_message(button(ButtonState::Released));
        world.run_schedule(PreUpdate);
        world.run_schedule(FixedUpdate);
        assert_eq!(world.get::<Player>(player).unwrap().feet, end);
    }
}

#[test]
fn blink_marker_and_standing_clearance_agree_at_half_tiles() {
    let mut room = crate::creature::tests::arena();
    room.sight.clear = true;
    let mut actor = Player::new(vec2(2., 1.));
    actor.crouched = true;
    let mut vision = vision::Vision::default();
    vision.enter(&room, [0; 3], &actor);
    let cursor = vec2(3.5, 2.5);
    assert_eq!(marker(cursor), vec2(4., 2.));
    let size = actor.standing_size(&room);
    let feet = destination(&room, &vision, cursor, size).unwrap();
    assert_eq!(feet, vec2(4., 1. + 1. / TILE));
    room.tiles[(2 * room.columns + 4) as usize].solid = true;
    assert!(room.clear_for(feet, actor.size(&room)));
    assert!(destination(&room, &vision, cursor, size).is_none());
}
