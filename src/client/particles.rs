//! Loose particle emission and playback, independent of the atlas layout.
use super::*;
use std::f32::consts::TAU;

// Emitter.cast defaults an omitted or rounded-down count to one.
pub(crate) fn cast_count(count: u32) -> u32 {
    count.clamp(1, 50)
}

pub(crate) fn variation(range: f32) -> f32 {
    if range == 0. {
        0.
    } else {
        fastrand::f32() * range
    }
}

pub(crate) fn jitter(size: Vec2) -> Vec2 {
    if size == Vec2::ZERO {
        return Vec2::ZERO;
    }
    vec2(fastrand::f32() - 0.5, fastrand::f32() - 0.5) * size
}

// Cast impulses are already Y-up. Only the authored dy and rdy use Flash axes.
pub(crate) fn velocity(impulse: Vec2, dy: f32, minv: f32, rv: f32, spread: Vec2) -> Vec2 {
    let mut v = impulse - Vec2::Y * dy;
    if minv + rv > 0. {
        v += Vec2::from_angle(fastrand::f32() * TAU) * (minv + variation(rv));
    }
    (v + jitter(vec2(spread.x, -spread.y))) * (REFERENCE_HZ / TILE)
}

pub(crate) fn rotation(random: bool) -> Transform {
    if random {
        Transform::from_rotation(Quat::from_rotation_z(fastrand::f32() * TAU))
    } else {
        Transform::IDENTITY
    }
}

// Grafon draws visObjs[3] between the foreground tiles and water. Keep
// screen highlights just above the normal pass within the same tier.
pub(crate) const WORLD_Z: f32 = 7.5;

pub(crate) fn layer(sloy: u8, screen: bool) -> f32 {
    let base = match sloy {
        2 => 2.5, // magic symbols
        3 => WORLD_Z,
        4 => 8.5, // noise rings above lighting
        _ => unreachable!("validated world emitter layer"),
    };
    ordered_layer(base, usize::from(screen))
}

#[derive(Clone, Copy)]
pub(crate) enum Animation {
    Still,
    Grid {
        columns: u32,
        frames: u32,
        loop_start: Option<u32>,
        step: f32,
    },
    Pulse {
        clip: crate::pulse::Clip,
        scale: f32,
    },
}

// Limit dense overlapping clouds locally. A remote steam plume must never
// displace visible gas. Admission happens once, before the first draw.
#[derive(Component, Clone, Copy)]
pub(crate) struct Cloud {
    origin: Vec2,
    radius: f32,
}

impl Cloud {
    pub fn new(origin: Vec2, size: Vec2) -> Self {
        Self {
            origin,
            radius: size.min_element() * 0.5,
        }
    }
    fn crowded(self, active: &[Cloud]) -> bool {
        const LIMIT: usize = 12;
        active
            .iter()
            .filter(|other| {
                self.origin.distance_squared(other.origin) < self.radius.min(other.radius).powi(2)
            })
            .take(LIMIT)
            .count()
            == LIMIT
    }
}

pub(crate) fn admit_clouds(
    mut commands: Commands,
    clouds: Query<(Entity, Ref<Cloud>)>,
    mut active: Local<Vec<Cloud>>,
) {
    if clouds.is_empty() {
        return;
    }
    active.clear();
    active.extend(
        clouds
            .iter()
            .filter(|(_, c)| !c.is_added())
            .map(|(_, c)| *c),
    );
    for (id, cloud) in &clouds {
        if !cloud.is_added() {
            continue;
        }
        if cloud.crowded(&active) {
            commands.entity(id).despawn();
        } else {
            active.push(*cloud);
        }
    }
}

#[derive(Component)]
#[require(crate::client::ViewEffect)]
pub(crate) struct Particle {
    pub position: Vec2,
    pub offset: Vec2,
    pub velocity: Vec2,
    pub gravity: f32,
    pub brake: f32,
    pub water: u8,
    pub lifetime: f32,
    pub alpha: f32,
    pub fade: bool,
    pub fade_in: bool,
    pub premultiplied_tint: Option<LinearRgba>,
    pub after_step: bool,
    pub animation: Animation,
    pub spin: f32,
    pub age: f32,
    pub layer: f32,
}

impl Particle {
    fn at(&self) -> Vec2 {
        if self.brake < 1. {
            // Location.step updates new particles immediately. Part.step first
            // moves, then applies gravity and drag. Sum that geometric series
            // at fractional ages so the rise rate is independent of FPS.
            let n = self.age + 1.;
            let terminal =
                -Vec2::Y * (self.gravity * self.brake / (REFERENCE_HZ * (1. - self.brake)));
            let travel = (1. - self.brake.powf(n)) / (1. - self.brake);
            self.position + (terminal * n + (self.velocity - terminal) * travel) / REFERENCE_HZ
        } else {
            // Part.step applies gravity after moving. Sample that trajectory
            // at the actual age. Only the defeat sparks are born after the
            // location's particle update, so other particles move immediately.
            let n = if self.after_step {
                self.age
            } else {
                self.age + 1.
            };
            let seconds = n / REFERENCE_HZ;
            self.position + self.velocity * seconds
                - Vec2::Y * (0.5 * self.gravity * seconds * (seconds - REFERENCE_HZ.recip()))
        }
    }
}

pub(crate) fn advance(
    pulses: Res<crate::pulse::PulseData>,
    mut commands: Commands,
    time: Res<Time>,
    mut last_sample: Local<u64>,
    room: Res<Room>,
    mut particles: Query<(Entity, &mut Particle, &mut Sprite, &mut Transform)>,
) {
    let dt = time.delta_secs();
    // Sprite color is part of Bevy's material key. Reuse it between samples
    // while motion and animation continue at the display rate.
    let sample = (time.elapsed_secs_f64() * 120.) as u64;
    let refresh_color = sample != *last_sample;
    *last_sample = sample;
    for (entity, mut particle, mut sprite, mut transform) in &mut particles {
        let color_due = refresh_color || particle.is_added();
        let p = &mut *particle;
        if p.age < 0. || p.age >= p.lifetime {
            commands.entity(entity).despawn();
            continue;
        }
        let position = p.at();
        // Part.step checks the registration point after movement. Water
        // mode 1 ends upon entry, mode 2 upon exit.
        if p.water != 0 && room.wet(position) != (p.water == 2) {
            commands.entity(entity).despawn();
            continue;
        }
        match p.animation {
            Animation::Still => {}
            Animation::Grid {
                columns,
                frames,
                step,
                loop_start,
            } => {
                let tick = (p.age * step) as u32;
                let frame = match loop_start {
                    Some(offset) => (tick + offset) % frames,
                    None => tick.min(frames - 1),
                };
                if let Some(rect) = sprite.rect {
                    let cell = crate::creature::effect_cell(rect.size(), columns, frame);
                    if rect != cell {
                        sprite.rect = Some(cell);
                    }
                }
            }
            Animation::Pulse { clip, scale } => {
                let sample = (p.age as usize).min(clip.count - 1);
                let frame = pulses.frames[clip.first + sample];
                let frame = frame.scaled(Vec2::splat(frame.scale * scale / TILE));
                frame.update(&mut sprite);
                p.offset = frame.offset;
            }
        }
        if p.spin != 0. {
            transform.rotation = Quat::from_rotation_z(p.spin * (p.age + 1.));
        }
        transform.translation = position.extend(p.layer) + transform.rotation * p.offset.extend(0.);
        if color_due {
            let remaining = p.lifetime - p.age;
            let fade = if p.fade && remaining < 9. {
                remaining / 10.
            } else if p.fade_in && p.age < 9. {
                p.age / 10.
            } else {
                1.
            };
            let alpha = p.alpha * fade;
            let color = if let Some(tint) = p.premultiplied_tint {
                // Both custom blends use premultiplied RGB channels.
                Color::LinearRgba(tint * alpha)
            } else {
                sprite.color.with_alpha(alpha)
            };
            sprite.map_unchanged(|s| &mut s.color).set_if_neq(color);
        }
        p.age += dt * REFERENCE_HZ;
    }
}

#[test]
fn particles_move_between_color_samples_and_are_tinted_on_spawn() {
    let mut app = App::new();
    app.init_resource::<Time>()
        .init_resource::<crate::pulse::PulseData>()
        .insert_resource(Room::test_grid(2, 2))
        .add_systems(Update, advance);
    let id = app
        .world_mut()
        .spawn((
            Sprite::default(),
            Particle {
                position: Vec2::ZERO,
                offset: Vec2::ZERO,
                velocity: Vec2::X,
                gravity: 0.,
                brake: 1.,
                water: 0,
                lifetime: 8.,
                alpha: 1.,
                fade: true,
                fade_in: false,
                premultiplied_tint: None,
                after_step: false,
                animation: Animation::Still,
                spin: 1.,
                age: 0.,
                layer: WORLD_Z,
            },
        ))
        .id();
    let mut step = || {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(3));
        app.update();
        let entity = app.world().entity(id);
        (
            entity.get::<Sprite>().unwrap().color.alpha(),
            *entity.get::<Transform>().unwrap(),
        )
    };
    let (initial, first) = step();
    let (held, second) = step();
    assert_eq!(initial, 0.8);
    assert_eq!(held, initial);
    assert!(second.translation.x > first.translation.x);
    assert_ne!(second.rotation, first.rotation);
    assert!(step().0 < initial);
}
