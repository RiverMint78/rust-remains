//! Offline artwork and short-lived world-space visuals. Simulation owns
//! collision, actor state, message registration and the choice of sound.
use crate::room::{Frame, TILE};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Weapon.shoot varies muzzle velocity per projectile, except for
/// ballistic arcs and synchronized waves.
pub(crate) fn launch_speed(speed: f32, gravity: f32, wave: bool) -> f32 {
    if gravity > 0. || wave {
        speed
    } else {
        speed * (0.8 + 0.4 * fastrand::f32())
    }
}

/// Bullet.run consumes energy and acid on the first underwater sample.
pub(crate) fn dissipates_in_water(kind: u8) -> bool {
    matches!(kind, 3 | 5 | 6 | 9 | 10)
}

/// Source-frame units for short-lived rising streams. Both sides of a
/// fight sample the same path at the fixed simulation frequency.
#[derive(Clone)]
pub(crate) struct Stream {
    lift: f32,
    brake: f32,
    distance: f32,
}

impl Stream {
    pub(crate) fn from_kind(kind: u8) -> Option<Self> {
        match kind {
            1 => Some(Self::new()),
            2 => Some(Self::short()),
            _ => None,
        }
    }

    pub(crate) fn new() -> Self {
        Self::rising(0.8, 180.)
    }

    pub(crate) fn short() -> Self {
        Self::rising(0.2, 100.)
    }

    fn rising(lift: f32, brake: f32) -> Self {
        Self {
            lift: (lift + fastrand::f32() * 0.2) / TILE,
            brake: (brake + fastrand::f32() * 40.) / TILE,
            distance: 0.,
        }
    }

    pub(crate) fn advance(&mut self, dir: &mut Vec2, span: &mut f32, dt: f32) {
        let velocity = self.step(*dir * *span, dt);
        *span = velocity.length();
        *dir = velocity.normalize_or_zero();
    }

    pub(crate) fn step(&mut self, mut velocity: Vec2, dt: f32) -> Vec2 {
        velocity.y += self.lift * dt;
        if self.distance > self.brake {
            velocity *= 0.9_f32.powf(dt);
        }
        self.distance += velocity.length() * dt;
        velocity
    }

    pub(crate) fn expired(&self, age: f32) -> bool {
        self.remaining(age) <= 0.
    }

    pub(crate) fn remaining(&self, age: f32) -> f32 {
        self.brake * TILE / 7. - age
    }
}

#[cfg(feature = "client")]
#[derive(Resource, Default)]
pub(crate) struct ObservedPaths(pub Vec<crate::play::ranged::Trajectory>);

/// The same weapon symbol can be in several hands in the same room.
/// A shot keeps the original mount through its final four-frame afterglow.
#[derive(Default, Debug, Clone, Copy, Eq, PartialEq)]
pub enum Gunner {
    Player(crate::play::PlayerId),
    Companion(Entity),
    Resident(usize),
    #[default]
    Fixed,
}

#[derive(Debug, Clone)]
pub enum ImpactArt {
    Projectile(String),
    Emitter(Option<crate::pip_data::Flare>),
}

/// Visible part of a flight in one room. Velocity is in tiles per source frame.
#[derive(Debug, Clone, Copy)]
pub struct Trail {
    pub origin: Vec2,
    pub head: Vec2,
    pub velocity: Vec2,
    pub frame: usize,
}

#[derive(Message, Debug, Clone)]
pub enum PulseFx {
    Quake(Vec2),
    Particle {
        name: &'static str,
        at: Vec2,
    },
    Cast {
        gunner: Gunner,
        symbol: String,
        at: Vec2,
        angle: f32,
    },
    Afterglow {
        gunner: Gunner,
        symbol: String,
        trail: Trail,
    },
    Impact {
        art: ImpactArt,
        decal: u8,
        at: Vec2,
        direction: Vec2,
        material: u8,
        power: f32,
    },
    Spray {
        name: &'static str,
        at: Vec2,
        impulse: Vec2,
        count: u32,
    },
}

/// Bullet.popadalo handles the surface independently of the projectile sprite.
/// A bound sweep (hooves and blades) has no flying sprite to animate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContactFx {
    None,
    Sparks,
    Flare,
}

impl ContactFx {
    pub(crate) fn resolve(decal: u8, material: u8) -> Self {
        match (decal, material) {
            (_, 0) => Self::None,
            (1..=6, 1 | 2 | 5 | 7) => Self::Sparks,
            (1..=6, _) => Self::None,
            _ => Self::Flare,
        }
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled emitter sheets and weapon definitions"]
fn bound_contacts_use_the_weapon_flare_and_the_actual_surface() {
    let game = crate::content::test_game();
    let pip = &crate::content::PIP;
    let particles: PulseData = game.decode("pulse").unwrap();
    let cast = &crate::content::CREATURES;
    for spec in pip.swings.values().flatten() {
        if let Some(flare) = spec.flare {
            let key = flare.name();
            assert!(
                particles.particles.contains_key(key) || cast.effects.contains_key(key),
                "{key}"
            );
        }
    }
    let strike = |weapon: &str, material| {
        let spec = &pip.swings[weapon][0];
        PulseFx::strike(
            spec.decal,
            material,
            Vec2::ZERO,
            Vec2::X,
            spec.damage,
            spec.flare,
        )
    };
    assert!(strike("hammer", 3).is_none());
    assert!(matches!(
        strike("hammer", 1),
        Some(PulseFx::Impact {
            art: ImpactArt::Emitter(Some(crate::pip_data::Flare::Bum)),
            ..
        })
    ));
    assert!(matches!(
        strike("mspear", 3),
        Some(PulseFx::Impact {
            art: ImpactArt::Emitter(Some(crate::pip_data::Flare::Plasma)),
            ..
        })
    ));
    assert_eq!(ContactFx::resolve(15, 1), ContactFx::Flare);
    assert_eq!(ContactFx::resolve(5, 1), ContactFx::Sparks);
    assert!(strike("tlance", 0).is_none());
}

impl PulseFx {
    pub(crate) fn shell(at: Vec2, facing: f32) -> Self {
        Self::Spray {
            name: "gilza",
            at,
            impulse: vec2(-10. * facing.signum(), 10.),
            count: 1,
        }
    }

    pub(crate) fn strike(
        decal: u8,
        material: u8,
        at: Vec2,
        direction: Vec2,
        power: f32,
        flare: Option<crate::pip_data::Flare>,
    ) -> Option<Self> {
        match ContactFx::resolve(decal, material) {
            ContactFx::None => return None,
            ContactFx::Flare if flare.is_none() => return None,
            _ => {}
        }
        Some(Self::Impact {
            art: ImpactArt::Emitter(flare),
            decal,
            at,
            direction,
            material,
            power,
        })
    }

    pub(crate) fn splash(at: Vec2, dir: Vec2, damage: f32, entering: bool) -> Self {
        Self::Spray {
            name: "kap",
            at,
            impulse: dir * if entering { -10. } else { 10. },
            count: scatter(damage),
        }
    }
}

pub(crate) fn scatter(power: f32) -> u32 {
    (fastrand::f32() * 5. + power / 5.).floor() as u32
}

#[derive(Component, Default)]
pub struct PulseOrigin {
    pub gunner: Gunner,
    pub symbol: String,
    pub origin: Vec2,
    /// Direction of the local +X axis in world coordinates.
    pub angle: f32,
    pub left: bool,
}

#[cfg(feature = "client")]
impl PulseOrigin {
    fn follows(&self, gunner: Gunner, symbol: &str) -> bool {
        gunner != Gunner::Fixed && self.gunner == gunner && self.symbol == symbol
    }
}

#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Clip {
    pub first: usize,
    pub count: usize,
    pub screen: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Visual {
    pub marker: [f32; 2],
    pub flash: Option<Clip>,
    pub flight: Clip,
    pub impact: Option<Clip>,
    pub split_impact: bool,
    pub shell: bool,
    pub beam: bool,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Emitter {
    pub id: String,
    pub random_frame: u8,
    pub tint: bool,
    pub cloud: bool,
    pub minliv: f32,
    pub rliv: f32,
    pub minv: f32,
    pub rv: f32,
    pub dy: f32,
    pub rx: f32,
    pub ry: f32,
    pub rdx: f32,
    pub rdy: f32,
    pub grav: f32,
    pub rsc: f32,
    pub rot: u8,
    pub alph: u8,
}

pub type PulseData = crate::content::Table<PulseTable>;

#[derive(Default, Serialize, Deserialize)]
pub struct PulseTable {
    pub frames: Vec<Frame>,
    pub visuals: BTreeMap<String, Visual>,
    pub particles: BTreeMap<String, (Clip, Emitter)>,
}

impl PulseData {
    /// A weapon variant may change the projectile but keep the same held model.
    pub(crate) fn variant<'a>(&'a self, symbol: &'a str, variant: u8) -> &'a str {
        if variant != 0
            && let Some((key, _)) = self.visuals.get_key_value(&format!("{symbol}#{variant}"))
        {
            return key;
        }
        symbol
    }

    /// Bullet chooses the player's trail at launch. Existing projectiles
    /// keep that appearance if the player changes form in flight.
    pub(crate) fn shot_profile<'a>(&self, symbol: &'a str, alicorn: bool) -> &'a str {
        if alicorn && self.visuals.get(symbol).is_some_and(|v| v.split_impact) {
            "visualRainbow"
        } else {
            symbol
        }
    }

    /// The unrotated, unmirrored "emit" marker in Y-up world units.
    pub fn emit(&self, symbol: &str) -> Option<Vec2> {
        let [x, y] = self.visuals.get(symbol)?.marker;
        Some(vec2(x, -y) / TILE)
    }
}

#[cfg(feature = "client")]
pub use view::{PulsePlugin, RenderPulse};

#[cfg(feature = "client")]
mod view {
    use super::*;
    use crate::catalog::{Catalog, Id};
    use crate::client::{
        Screen, ScreenBlend, ViewOf,
        particles::{self, Animation, Cloud, Particle},
    };
    use crate::motor::MotionEvent;
    use crate::pip_data::PipData;
    use crate::play::{TrapEffect, ranged::Aim};
    use crate::room::REFERENCE_HZ;

    #[derive(Resource)]
    struct Atlas {
        image: Handle<Image>,
        screen: Handle<Screen>,
    }

    #[derive(SystemSet, Debug, Clone, Copy, Hash, PartialEq, Eq)]
    pub struct RenderPulse;

    pub struct PulsePlugin;

    impl Plugin for PulsePlugin {
        fn build(&self, app: &mut App) {
            app.add_systems(Startup, prepare).add_systems(
                Update,
                (receive, weapons, flights, animate)
                    .chain()
                    .in_set(RenderPulse),
            );
        }
    }

    fn prepare(
        mut commands: Commands,
        server: Res<crate::vector::Artwork>,
        blend: Res<ScreenBlend>,
    ) {
        commands.insert_resource(Atlas {
            image: server.load("pulse"),
            screen: blend.0.clone(),
        });
    }

    enum Playback {
        Once,
        Particle,
        Loop(usize),
        Muzzle {
            left: bool,
        },
        Beam {
            gunner: Gunner,
            symbol: String,
            start: Vec2,
        },
    }

    #[derive(Component)]
    #[require(crate::client::ViewEffect)]
    struct Effect {
        clip: Clip,
        age: f32,
        lifetime: f32,
        origin: Vec2,
        scale: Vec2,
        angle: f32,
        fade: bool,
        playback: Playback,
    }

    impl Effect {
        fn flight(visual: &Visual, trail: Trail) -> Option<Self> {
            let delta = trail.head - trail.origin;
            if delta == Vec2::ZERO {
                return None;
            }
            let mut clip = visual.flight;
            // A multicolor beam indexes the strip by ray, not time.
            if visual.beam && clip.count > 1 {
                clip.first += trail.frame % clip.count;
                clip.count = 1;
            }
            let dir = if visual.beam { delta } else { trail.velocity };
            let mut fx = Self::new(clip, trail.head, dir.to_angle());
            // Stretch tracers over one source frame of travel, never behind
            // the muzzle. The authored beam and tracer are 100 pixels long.
            fx.scale.x = if visual.beam {
                delta.length() * TILE / 100.
            } else if visual.split_impact {
                trail.velocity.length().min(delta.length()) * TILE / 100.
            } else {
                (trail.velocity.length() * TILE / 100.).max(1.)
            };
            if clip.count > 1 {
                fx.playback = Playback::Loop(trail.frame);
            }
            Some(fx)
        }

        fn particle(clip: Clip, origin: Vec2, angle: f32) -> Self {
            Self {
                playback: Playback::Particle,
                ..Self::new(clip, origin, angle)
            }
        }

        fn new(clip: Clip, origin: Vec2, angle: f32) -> Self {
            Self {
                clip,
                age: 0.,
                lifetime: clip.count as f32,
                origin,
                scale: Vec2::ONE,
                angle,
                fade: false,
                playback: Playback::Once,
            }
        }
    }

    impl Atlas {
        fn spawn(&self, commands: &mut Commands, effect: Effect) -> Entity {
            let screen = effect.clip.screen;
            let mut entity = commands.spawn((effect, Sprite::from_image(self.image.clone())));
            if screen {
                entity.insert(SpriteMaterial(self.screen.clone()));
            }
            entity.id()
        }

        fn particles(
            &self,
            commands: &mut Commands,
            (clip, emitter): &(Clip, Emitter),
            at: Vec2,
            count: u32,
            drift: Vec2,
            room_tint: Color,
            data: &PulseData,
        ) {
            let color = if emitter.tint {
                room_tint
            } else {
                Color::WHITE
            };
            let premultiplied_tint = clip.screen.then(|| color.to_linear());
            let layer = particles::layer(3, clip.screen);
            let spread = vec2(emitter.rx, emitter.ry) / TILE;
            let spin = if emitter.id == "gilza" {
                (-15. * drift.x.signum()).to_radians()
            } else {
                0.
            };
            for _ in 0..particles::cast_count(count) {
                // Part.initBlit picks a random cell only for static strips.
                // An animated strip plays in order and holds its last frame.
                let frames = if emitter.random_frame != 0 {
                    Clip {
                        first: clip.first + fastrand::usize(..clip.count),
                        count: 1,
                        ..*clip
                    }
                } else {
                    *clip
                };
                let rotation = particles::rotation(emitter.rot != 0);
                let velocity = particles::velocity(
                    drift,
                    emitter.dy,
                    emitter.minv,
                    emitter.rv,
                    vec2(emitter.rdx, emitter.rdy),
                );
                let position = at + particles::jitter(spread);
                let scale = 1. - particles::variation(emitter.rsc);
                let mut entity = commands.spawn((
                    Sprite {
                        image: self.image.clone(),
                        color,
                        ..default()
                    },
                    rotation,
                    Particle {
                        animation: Animation::Pulse {
                            clip: frames,
                            scale,
                        },
                        position,
                        offset: Vec2::ZERO,
                        velocity,
                        gravity: emitter.grav * crate::motor::GRAVITY,
                        brake: 1.,
                        water: 0,
                        lifetime: emitter.minliv + particles::variation(emitter.rliv).floor(),
                        alpha: 1.,
                        fade: emitter.alph != 0,
                        fade_in: false,
                        premultiplied_tint,
                        after_step: false,
                        age: 0.,
                        spin,
                        layer,
                    },
                ));
                if frames.screen {
                    entity.insert(SpriteMaterial(self.screen.clone()));
                }
                if emitter.cloud {
                    let first = data.frames[frames.first];
                    let [_, _, w, h] = first.rect;
                    entity.insert(Cloud::new(
                        at,
                        vec2(w as f32, h as f32) * (first.scale * scale / TILE),
                    ));
                }
            }
        }
    }

    #[test]
    fn water_spray_limits_the_cast_and_keeps_the_entry_impulse() {
        let PulseFx::Spray { count, impulse, .. } =
            PulseFx::splash(Vec2::ZERO, Vec2::Y, 255., true)
        else {
            unreachable!()
        };
        let atlas = Atlas {
            image: default(),
            screen: default(),
        };
        // Use kap's upward bias without radial scatter.
        let drop = (
            Clip {
                first: 0,
                count: 1,
                screen: false,
            },
            Emitter {
                dy: -5.,
                ..default()
            },
        );
        for (requested, expected) in [(count, 50), (0, 1)] {
            let mut world = World::new();
            atlas.particles(
                &mut world.commands(),
                &drop,
                Vec2::ZERO,
                requested,
                impulse,
                Color::WHITE,
                &PulseData::default(),
            );
            world.flush();
            let mut particles = world.query::<&Particle>();
            assert_eq!(particles.iter(&world).count(), expected);
            let velocity = -Vec2::Y * 5. * (REFERENCE_HZ / TILE);
            assert!(particles.iter(&world).all(|p| p.velocity == velocity));
        }
    }

    /// Index live muzzle flashes separately from the much larger particle set.
    #[derive(Component)]
    struct ResidentFlash(usize);

    fn receive(
        journey: Res<crate::play::Journey>,
        player: Query<&crate::inventory::Inventory, With<crate::motor::Player>>,
        mut commands: Commands,
        data: Res<PulseData>,
        atlas: Res<Atlas>,
        mut flashes: Query<(&ResidentFlash, &mut Effect)>,
        (mut events, mut motion, mut traps): (
            MessageReader<PulseFx>,
            MessageReader<MotionEvent>,
            MessageReader<TrapEffect>,
        ),
    ) {
        let tint = journey.tint();
        for event in traps.read() {
            let mut emit = |id: &str, count| {
                atlas.particles(
                    &mut commands,
                    &data.particles[id],
                    event.center,
                    count,
                    Vec2::ZERO,
                    tint,
                    &data,
                );
            };
            use crate::play::TrapVisual;
            match event.visual {
                TrapVisual::Alarm => emit("laser2", 1),
                TrapVisual::Flash => {
                    emit("expl", 1);
                    emit("flare", 1);
                    emit("iskr", 16);
                }
                // Other bursts share the existing room-tinted emitter sheets.
                _ => {}
            }
        }
        for event in motion.read() {
            match *event {
                MotionEvent::AirJump(feet) => {
                    // Keep the foot ripple smaller than a ground shockwave.
                    // Its seven frames use the emitter's existing light fade.
                    let mut ripple = Effect::particle(data.particles["quake"].0, feet, 0.);
                    ripple.scale = Vec2::splat(0.75);
                    ripple.fade = true;
                    atlas.spawn(&mut commands, ripple);
                }
                MotionEvent::Splash {
                    position,
                    width,
                    speed,
                    count,
                } => {
                    // One vertical impulse per cast. The emitter adds its own
                    // independent velocity scatter to each droplet.
                    let origin = position + Vec2::X * ((fastrand::f32() - 0.5) * width);
                    let impulse = Vec2::Y * (speed * (fastrand::f32() * 0.3 + 0.3));
                    atlas.particles(
                        &mut commands,
                        &data.particles["kap"],
                        origin,
                        count,
                        impulse,
                        tint,
                        &data,
                    );
                }
                _ => {}
            }
        }
        let alicorn = player.iter().any(crate::inventory::Inventory::alicorn);
        let mut started = Vec::new();
        for event in events.read() {
            match *event {
                PulseFx::Spray {
                    name,
                    at,
                    impulse,
                    count,
                } => {
                    atlas.particles(
                        &mut commands,
                        &data.particles[name],
                        at,
                        count,
                        impulse,
                        tint,
                        &data,
                    );
                }
                PulseFx::Particle { name, at } => {
                    if let Some(particle) = data.particles.get(name) {
                        atlas.particles(&mut commands, particle, at, 1, Vec2::ZERO, tint, &data);
                    }
                }
                PulseFx::Quake(at) => {
                    atlas.spawn(
                        &mut commands,
                        Effect::particle(data.particles["quake"].0, at, 0.),
                    );
                }
                PulseFx::Impact {
                    ref art,
                    decal,
                    at,
                    direction,
                    material,
                    power,
                } => {
                    let response = ContactFx::resolve(decal, material);
                    if response == ContactFx::None {
                        continue;
                    }
                    if response == ContactFx::Sparks {
                        let count = scatter(power);
                        let count = if alicorn { count / 5 } else { count }.min(20);
                        atlas.particles(
                            &mut commands,
                            &data.particles["iskr_bul"],
                            at,
                            count,
                            -10. * direction.normalize_or_zero(),
                            tint,
                            &data,
                        );
                    }
                    let ImpactArt::Projectile(symbol) = art else {
                        if let ImpactArt::Emitter(Some(flare)) = art {
                            let name = flare.name();
                            if let Some(particle) = data.particles.get(name) {
                                atlas.particles(
                                    &mut commands,
                                    particle,
                                    at,
                                    1,
                                    Vec2::ZERO,
                                    tint,
                                    &data,
                                );
                            } else {
                                commands.write_message(crate::creature::view::Fleck {
                                    name,
                                    position: at,
                                });
                            }
                        }
                        continue;
                    };
                    if let Some(visual) = data.visuals.get(symbol)
                        && let Some(clip) = visual.impact
                        && (!visual.split_impact || response == ContactFx::Sparks)
                    {
                        let effect = if visual.split_impact {
                            // This is the projectile's second frame, not an emitter.
                            Effect::new(clip, at, direction.to_angle())
                        } else {
                            Effect::particle(clip, at, 0.)
                        };
                        atlas.spawn(&mut commands, effect);
                    }
                }
                PulseFx::Cast {
                    ref symbol,
                    at,
                    angle,
                    gunner,
                } => {
                    let Some(visual) = data.visuals.get(symbol) else {
                        continue;
                    };
                    let Some(flash) = visual.flash else { continue };
                    let mut effect = Effect::new(flash, at, angle);
                    if let Gunner::Resident(owner) = gunner {
                        // One weapon owns one timeline. Multiple fixed shots can
                        // reach the same draw, including an automatic burst.
                        if started.contains(&owner) {
                            continue;
                        }
                        effect.playback = Playback::Muzzle {
                            left: angle.cos() < 0.,
                        };
                        if let Some((_, mut active)) =
                            flashes.iter_mut().find(|(gun, _)| gun.0 == owner)
                        {
                            if active.age >= 2. {
                                *active = effect;
                            }
                            continue;
                        }
                        started.push(owner);
                        let flash = atlas.spawn(&mut commands, effect);
                        commands.entity(flash).insert(ResidentFlash(owner));
                    } else {
                        atlas.spawn(&mut commands, effect);
                    }
                }
                PulseFx::Afterglow {
                    gunner,
                    ref symbol,
                    trail,
                } => {
                    let Some(visual) = data.visuals.get(symbol) else {
                        continue;
                    };
                    let Some(mut fx) = Effect::flight(visual, trail) else {
                        continue;
                    };
                    fx.lifetime = if visual.split_impact { 1. } else { 4. };
                    if visual.beam {
                        fx.playback = Playback::Beam {
                            gunner,
                            symbol: symbol.clone(),
                            start: trail.origin,
                        };
                    }
                    atlas.spawn(&mut commands, fx);
                }
            }
        }
    }

    #[derive(Component)]
    struct InFlight;

    // Read the live paths once per display frame. Slots have no shot identity:
    // every pose comes from simulation, even if a pellet disappeared mid-volley.
    fn flights(
        mut commands: Commands,
        fixed: Res<Time<Fixed>>,
        journey: Res<crate::play::Journey>,
        shots: Option<Res<crate::play::ranged::Flights>>,
        observed: Option<Res<ObservedPaths>>,
        hostile: Query<&crate::creature::Projectile>,
        data: Res<PulseData>,
        atlas: Res<Atlas>,
        mut sprites: Query<(Entity, &mut Effect), With<InFlight>>,
    ) {
        let t = fixed.overstep_fraction();
        let incoming = hostile
            .iter()
            .filter_map(|p| p.visible_path(journey.scene.at));
        let mut slots = sprites.iter_mut();
        let outgoing = shots.iter().flat_map(|shots| shots.paths());
        let observed = observed.iter().flat_map(|paths| paths.0.iter());
        for path in outgoing.chain(incoming).chain(observed) {
            let Some(visual) = data.visuals.get(&path.symbol) else {
                continue;
            };
            let Some(fx) = Effect::flight(visual, path.trail(t)) else {
                continue;
            };
            if let Some((entity, mut current)) = slots.next() {
                if current.clip.screen != fx.clip.screen {
                    if fx.clip.screen {
                        commands
                            .entity(entity)
                            .insert(SpriteMaterial(atlas.screen.clone()));
                    } else {
                        commands.entity(entity).remove::<SpriteMaterial<Screen>>();
                    }
                }
                *current = fx;
            } else {
                let entity = atlas.spawn(&mut commands, fx);
                commands.entity(entity).insert(InFlight);
            }
        }
        for (entity, _) in slots {
            commands.entity(entity).despawn();
        }
    }

    #[derive(Component, PartialEq)]
    struct WeaponClip(Entity, Id);

    // A weapon owns one timeline, even when several fixed steps fired
    // before this draw. A spell stays at the horn while its clip plays.
    fn weapons(
        mut commands: Commands,
        time: Res<Time<Fixed>>,
        aims: Query<(Entity, &crate::play::PlayerId, &Aim)>,
        (catalog, pip, data): (Res<Catalog>, Res<PipData>, Res<PulseData>),
        atlas: Res<Atlas>,
        held: Query<&PulseOrigin>,
        mut live: Query<(Entity, &WeaponClip, &mut Effect)>,
        mut poses: Local<Vec<(WeaponClip, Effect)>>,
    ) {
        for (actor, &owner, aim) in &aims {
            poses.extend(aim.poses().iter().filter_map(|hand| {
                let id = hand.id?;
                let (spec, symbol) = pip.ranged_emitter(catalog.get(id))?;
                let frame = hand.flash_frame(spec)?;
                let clip = data.visuals.get(symbol)?.flash?;
                let mut effect = if spec.cast.is_empty() {
                    let base = held
                        .iter()
                        .find(|base| base.follows(Gunner::Player(owner), symbol))?;
                    let mut fx = Effect::new(clip, base.origin, base.angle);
                    fx.playback = Playback::Muzzle { left: base.left };
                    fx
                } else {
                    let at = hand.previous.lerp(hand.origin, time.overstep_fraction());
                    Effect::new(clip, at, 0.)
                };
                effect.age = frame.min(clip.count - 1) as f32;
                Some((WeaponClip(actor, id), effect))
            }));
        }
        for (entity, weapon, mut current) in &mut live {
            if let Some(index) = poses.iter().position(|(key, _)| key == weapon) {
                *current = poses.swap_remove(index).1;
            } else {
                commands.entity(entity).despawn();
            }
        }
        for (key, effect) in poses.drain(..) {
            let entity = atlas.spawn(&mut commands, effect);
            commands.entity(entity).insert((ViewOf(key.0), key));
        }
    }

    fn animate(
        mut commands: Commands,
        time: Res<Time>,
        data: Res<PulseData>,
        held: Query<&PulseOrigin>,
        mut live: Query<(
            Entity,
            &mut Effect,
            &mut Sprite,
            &mut Transform,
            Option<&ResidentFlash>,
        )>,
    ) {
        let dt = time.delta_secs() * REFERENCE_HZ;
        for (entity, mut effect, mut sprite, mut transform, gun) in &mut live {
            let fx = &mut *effect;
            if fx.age >= fx.lifetime {
                commands.entity(entity).despawn();
                continue;
            }
            let sample = match fx.playback {
                Playback::Loop(phase) => (phase + fx.age as usize) % fx.clip.count,
                _ => (fx.age as usize).min(fx.clip.count - 1),
            };
            let frame = data.frames[fx.clip.first + sample];
            let frame = frame.scaled(fx.scale * (frame.scale / TILE));
            let mut offset = frame.offset;
            let mut origin = fx.origin;
            let mut alpha = None;
            let left = match &fx.playback {
                Playback::Muzzle { left } => {
                    if let Some(gun) = gun
                        && let Some(base) =
                            held.iter().find(|p| p.gunner == Gunner::Resident(gun.0))
                    {
                        origin = base.origin;
                        fx.angle = base.angle;
                        base.left
                    } else {
                        *left
                    }
                }
                Playback::Beam {
                    gunner,
                    symbol,
                    start,
                } => {
                    // Bullet.step moves the afterglow with its own muzzle
                    // without rotating the original ray or repeating damage.
                    alpha = Some(1. - fx.age / fx.lifetime);
                    if fx.age >= 1.
                        && let Some(base) = held.iter().find(|v| v.follows(*gunner, symbol))
                        && let Some(marker) = data.emit(symbol)
                    {
                        let side = if base.left { -1. } else { 1. };
                        let offset = Vec2::from_angle(base.angle).rotate(marker * vec2(1., side));
                        origin += base.origin + offset - *start;
                    }
                    false
                }
                _ => false,
            };
            if sprite.flip_y != left {
                sprite.flip_y = left;
            }
            if left {
                offset.y = -offset.y;
            }
            frame.update(&mut sprite);
            let remaining = fx.lifetime - fx.age;
            if fx.fade && remaining < 9. {
                alpha = Some(remaining / 10.);
            }
            if let Some(alpha) = alpha {
                let color = if fx.clip.screen {
                    Color::linear_rgba(alpha, alpha, alpha, alpha)
                } else {
                    Color::WHITE.with_alpha(alpha)
                };
                sprite.map_unchanged(|s| &mut s.color).set_if_neq(color);
            }
            transform.rotation = Quat::from_rotation_z(fx.angle);
            // Keep screen-blended flashes above the opaque part of the burst.
            let z = if matches!(fx.playback, Playback::Particle) {
                particles::layer(3, fx.clip.screen)
            } else {
                crate::client::ordered_layer(4.7, usize::from(fx.clip.screen))
            };
            transform.translation = origin.extend(z) + transform.rotation * offset.extend(0.);
            fx.age += dt;
        }
    }
}
