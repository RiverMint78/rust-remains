//! Original creature motion, particles and S.A.T.S. presentation.
use super::*;
use crate::{
    client::{FramePlacement, ScreenBlend},
    motion::ControlHistory,
};
use bevy::ecs::system::EntityCommands;
use bevy::platform::collections::HashMap;
use bevy::render::render_resource::TextureFormat;
use std::sync::Arc;

mod captive;
pub(super) mod dissolve;
mod electric;
mod emission;
mod machines;
mod storm;
mod wounds;

#[derive(Message, Clone, Copy)]
pub(crate) enum ElectricArc {
    Contact { from: Vec2, to: Vec2 },
    Column { center: Vec2, height: f32 },
}

#[derive(Message, Clone)]
pub(crate) struct Fleck {
    pub name: &'static str,
    pub position: Vec2,
}

#[derive(Message, Clone)]
pub(crate) struct Flash(pub &'static str, pub Vec2);

#[derive(Component)]
pub(crate) struct Picture(pub Entity);

#[derive(Component, Clone)]
pub(crate) struct BodyTracks(Arc<BTreeMap<Clip, Box<[u32]>>>);

// Prediction and spawn must agree on whether this species uses a sprite
// sheet. Keep the clip lookup, never an image handle, across room changes.
#[derive(Resource, Default)]
pub(crate) struct Bodies(HashMap<String, BodyArt>);

pub(crate) enum BodyArt {
    Motion(BodyTracks),
    Bitmap { pixels: u64 },
}

impl Bodies {
    pub(crate) fn get(
        &mut self,
        art: &crate::vector::Artwork,
        id: &str,
        species: &Species,
    ) -> &BodyArt {
        self.0.entry_ref(id).or_insert_with(|| {
            if let Some(body) = BodyTracks::index(art, id, species) {
                return BodyArt::Motion(body);
            }
            let mut size = UVec2::ZERO;
            for f in species.clips.values().flat_map(|clip| &clip.frames) {
                let [x, y, w, h] = f.rect;
                size = size.max(UVec2::new(x + w, y + h));
            }
            BodyArt::Bitmap {
                pixels: u64::from(size.x) * u64::from(size.y),
            }
        })
    }
}

impl BodyTracks {
    fn index(art: &crate::vector::Artwork, id: &str, species: &Species) -> Option<Self> {
        let mut tracks = BTreeMap::new();
        for (&clip, animation) in &species.clips {
            let nodes = animation
                .frames
                .iter()
                .map(|f| {
                    let [x, y, ..] = f.rect;
                    art.find_node(&format!("motion/{id}/{x}/{y}"))
                })
                .collect::<Option<Box<[_]>>>()?;
            tracks.insert(clip, nodes);
        }
        tracks
            .values()
            .any(|nodes| art.moving_track(nodes))
            .then(|| Self(Arc::new(tracks)))
    }

    // Use the same pair of control ticks as rotation. A clip change is
    // immediate, even if the two clips happen to have matching layers.
    fn live(&self, brain: &Brain, index: usize, phase: f32) -> (u32, u32, f32) {
        let nodes = &self.0[&brain.clip];
        let key = Some((brain.clip, index as u16));
        let (a, b, t) = brain.poses.segment(key, phase);
        match (a, b) {
            (Some((from, a)), Some((to, b))) if from == brain.clip && to == from => {
                (nodes[a as usize], nodes[b as usize], t)
            }
            _ => (nodes[index], nodes[index], 0.),
        }
    }
}

#[derive(Component)]
struct RadiationLight(Entity);

// One soft mask shared by all contact radiation sources. The light lives
// on the body, independently of the crop and registration of each pose.
fn radiation_mask() -> Image {
    use bevy::{
        asset::RenderAssetUsages, image::ToExtents, render::render_resource::TextureDimension,
    };
    const SIDE: u32 = 64;
    let pixels = (0..SIDE * SIDE).flat_map(|i| {
        let p = uvec2(i % SIDE, i / SIDE).as_vec2() + 0.5;
        let r = (p / SIDE as f32 * 2. - 1.).length();
        let alpha = (1. - r).max(0.).powi(2);
        [255, 255, 255, (alpha * 255.).round() as u8]
    });
    Image::new(
        UVec2::splat(SIDE).to_extents(),
        TextureDimension::D2,
        pixels.collect(),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}

/// Filtered forms replace the base picture but share its atlas
/// cell, pivot and interpolation with targeting and status effects.
#[derive(Component, Clone, Copy, Default, PartialEq)]
pub(crate) enum PictureFilter {
    #[default]
    Material,
    Grab(Entity),
    Weapon([u8; 3]),
    Shadow(f32),
    Ghost(f32),
    Phase {
        color: [u8; 3],
        alpha: f32,
    },
    Discharge,
    Dissolve {
        seed: u32,
        intensity: f32,
        glow: [u8; 3],
        transform: Vec4,
    },
    Arc {
        alpha: f32,
        screen: bool,
    },
}

/// The sprite needs a glow only for the lifetime of its source's emergence.
#[derive(Component)]
pub(crate) struct Arriving(pub Entity);

/// The pose timer belongs to the picture. Physical presence and selection
/// come from the simulation's Remains component, even before the first draw.
#[derive(Component, Clone, Copy)]
struct Corpse {
    // A body already at rest on room entry holds its final pose.
    since: Option<f64>,
    landing: bool,
    grounded: bool,
}

impl Corpse {
    fn pose(self, species: &Species, now: f64) -> (Clip, usize, f32) {
        let clips = &species.clips;
        let clip = if self.landing { Clip::Fall } else { Clip::Die };
        let action = &clips[&clip];
        // Death is airborne even on units without a separate Fall strip.
        // A stopped Die timeline holds its last drawing until lifted again.
        if self.grounded {
            let last = action.frames.len() - 1;
            let frame = self.since.map_or(last as f32, |since| {
                ((now - since) as f32 * REFERENCE_HZ * action.rate).min(last as f32)
            });
            (clip, frame as usize, frame.fract())
        } else {
            (Clip::Death, 0, 0.)
        }
    }

    fn sample(self, species: &Species, now: f64) -> Frame {
        let (clip, index, _) = self.pose(species, now);
        species.clips[&clip].frames[index]
    }
}

#[test]
#[ignore = "requires the compiled creature clips"]
fn corpse_landing_holds_the_last_gutsy_pose_until_lifted_again() {
    let data = &crate::content::CREATURES;
    let mut corpse = Corpse {
        since: Some(0.),
        landing: false,
        grounded: true,
    };
    for id in ["gutsy", "gutsy1"] {
        let species = &data.entries[id];
        let resting = species.clips[&Clip::Die].frames.last().unwrap().rect;
        let airborne = species.clips[&Clip::Death].frames[0].rect;
        assert_ne!(resting, airborne);
        assert_eq!(corpse.sample(species, 2.).rect, resting);
        let returned = Corpse {
            since: None,
            ..corpse
        };
        assert_eq!(returned.sample(species, 0.).rect, resting);
        corpse.grounded = false;
        assert_eq!(corpse.sample(species, 3.).rect, airborne);
        corpse.grounded = true;
    }
}

impl Picture {
    /// Frame bounds in world coordinates, including the interpolated anchor
    /// and facing from draw(). The exporter trims transparent cell padding.
    pub(crate) fn bounds(transform: &Transform, sprite: &Sprite) -> Option<Rect> {
        Some(Rect::from_center_size(
            transform.translation.truncate(),
            sprite.custom_size?,
        ))
    }
}

#[derive(Message, Clone)]
pub(crate) struct StatusParticle {
    pub source: Entity,
    pub position: Vec2,
    pub name: &'static str,
}

#[derive(Message, Clone)]
pub(crate) struct Metal(pub Vec2);

#[derive(Message, Clone)]
pub(crate) enum SummonBurst {
    Field { center: Vec2, size: Vec2 },
    Moon(Vec2),
    Phoenix(Vec2),
    Owl(Vec2),
}

// Emitter.cast applies overrides to each particle after sampling the part.
struct Cast {
    spread: Vec2,
    start_variation: u32,
    impulse: Vec2,
    impulse_spread: Vec2,
    cell: Option<u32>,
    alpha: f32,
    scale: f32,
    mirror: bool,
    after_step: bool,
}

impl Default for Cast {
    fn default() -> Self {
        Self {
            spread: Vec2::ZERO,
            start_variation: 0,
            impulse: Vec2::ZERO,
            impulse_spread: Vec2::ZERO,
            cell: None,
            alpha: 1.,
            scale: 1.,
            mirror: false,
            after_step: false,
        }
    }
}

impl Cast {
    fn spread(spread: Vec2) -> Self {
        Self {
            spread,
            ..default()
        }
    }
}

// These messages use coordinates local to one visit. Keep the cached art
// and world-space projectiles, but never play their old emissions again.
pub(crate) fn clear_room_effects(world: &mut World) {
    use crate::play::clear_room_messages as clear;
    clear::<ElectricArc>(world);
    clear::<StatusParticle>(world);
    clear::<Flash>(world);
    clear::<Metal>(world);
    clear::<SummonBurst>(world);
    clear::<Fleck>(world);
    clear::<HitFx>(world);
    clear::<Ripple>(world);
    clear::<Burst>(world);
    clear::<ghoul::Wave>(world);
}

pub(super) fn messages(app: &mut App) {
    app.add_message::<ElectricArc>()
        .add_message::<StatusParticle>()
        .add_message::<Flash>()
        .add_message::<Metal>()
        .add_message::<SummonBurst>()
        .add_message::<Fleck>()
        .add_message::<HitFx>();
}

#[cfg(feature = "coop")]
pub(crate) fn phase(room: &World) -> f32 {
    room.resource::<opponents::Population>().phase
}

#[cfg(feature = "coop")]
pub(crate) fn set_phase(view: &mut World, phase: f32) {
    view.get_resource_or_init::<opponents::Population>().phase = phase;
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<Bodies>();
    app.add_systems(
        FixedPreUpdate,
        remember_aim.run_if(any_with_component::<PreviousAim>),
    );
    app.add_systems(
        Update,
        (captive::spawn, captive::draw)
            .chain()
            .run_if(resource_exists::<AssetServer>),
    );
    app.add_systems(
        Update,
        (
            spawn,
            show_droplets,
            dissolve::start,
            machines::draw,
            draw,
            storm::animate.run_if(any_with_component::<storm::Lights>),
            carry.before(crate::pulse::RenderPulse),
            dissolve::step,
            electric::spawn.run_if(on_message::<ElectricArc>),
            electric::advance.run_if(any_with_component::<electric::Bolt>),
            emission::emit
                .after(crate::pulse::RenderPulse)
                .run_if(not(resource_exists::<crate::client::title::Title>)),
            machines::finish,
            crate::client::particles::admit_clouds.after(crate::pulse::RenderPulse),
            crate::client::particles::advance,
        )
            .chain()
            .run_if(resource_exists::<AssetServer>),
    );
}

fn mounted(pivot: Vec3, offset: Vec2, angle: f32) -> Transform {
    let rotation = Quat::from_rotation_z(angle);
    Transform::from_translation(pivot + rotation * offset.extend(0.)).with_rotation(rotation)
}

// A write to Sprite also queues a bounds update, even for an unchanged tint.
fn flip_and_tint(sprite: &mut Mut<Sprite>, flip_x: bool, color: Color) {
    if sprite.flip_x != flip_x || sprite.color != color {
        sprite.flip_x = flip_x;
        sprite.color = color;
    }
}

fn show_droplets(
    mut commands: Commands,
    (room, journey, fixed): (Res<Room>, Res<crate::play::Journey>, Res<Time<Fixed>>),
    (data, art, blend): (
        Res<CreatureData>,
        Res<crate::vector::Artwork>,
        Res<ScreenBlend>,
    ),
    shooters: Query<(
        &Prop,
        &Position,
        &Health,
        Option<&Brain>,
        Option<&Turret>,
        Option<&crate::client::PreviousPose>,
    )>,
    drops: Query<(Entity, &flight::Droplet)>,
    mut transforms: Query<(&mut Transform, &mut Sprite, &mut Visibility), With<flight::Droplet>>,
) {
    let t = fixed.overstep_fraction();
    let muzzle = |drop: &flight::Droplet| {
        let (slot, obj) = drop.source?.resident_in(&room)?;
        let (_, pos, _, brain, turret, previous) = shooters
            .iter()
            .find(|(prop, _, hp, ..)| prop.0 == slot && hp.alive())?;
        let half = Vec2::Y * (obj.size[1] * 0.5);
        if drop.kind == "turret" {
            let spec = data.turrets.get(&obj.id)?;
            let center = crate::client::PreviousPose::position(previous, pos.0, t);
            return Some(turret?.visible_muzzle(spec, &room, center - half, t));
        }
        if obj.id != drop.kind {
            return None;
        }
        let brain = brain?;
        let species = &data.entries[&drop.kind];
        let feet = brain.display_center(pos.0, t) - half;
        Some(match species.stats.rig {
            Rig::Bossalicorn => brain.mount_pose(species, feet).grip,
            rig => rig.mount_origin(feet, obj.size[1]),
        })
    };
    for (entity, drop) in &drops {
        if drop.room != journey.scene.at {
            if let Ok((_, _, mut visible)) = transforms.get_mut(entity) {
                visible.set_if_neq(Visibility::Hidden);
            }
            continue;
        }
        let spec = drop.spec(&data);
        if spec.frames == 0 {
            continue;
        }
        // The tracer and its leading edge share one sample. Once a hit
        // starts playback the registration point stays on the contact.
        let position = if drop.linger.is_some() {
            drop.position
        } else {
            drop.previous.lerp(drop.position, t)
        };
        let (frame, stretch, alpha) = spec.playback(
            drop.age,
            drop.velocity.length() / SPEED,
            position.distance(drop.visible_from) * TILE,
            drop.linger,
        );
        let size = vec2(spec.width as f32, spec.height as f32);
        let angle = drop.velocity.to_angle();
        // Stretch around the authored pivot, including asymmetric atlas padding.
        let scale = vec2(stretch, 1.) * (spec.scale / TILE);
        let start = Vec2::X * (frame * spec.width) as f32;
        let frame = FramePlacement::new(
            Rect::from_corners(start, start + size),
            vec2(spec.ax, spec.ay),
            scale,
        );
        let mut pivot = position;
        // Bullet.step translates the fading ray with its launcher. The
        // original heading, length and the contact emitter remain fixed.
        if spec.stretch == ProjectileStretch::Beam
            && drop.linger.is_some_and(flight::Residue::follows_muzzle)
            && let Some(origin) = muzzle(drop)
        {
            pivot += origin - drop.visible_from;
        }
        let transform = mounted(pivot.extend(3.5), frame.offset, angle);
        // Screen compositing uses the premultiplied tint to fade a live beam.
        let color = if spec.screen {
            Color::linear_rgba(alpha, alpha, alpha, alpha)
        } else {
            Color::WHITE.with_alpha(alpha)
        };
        if let Ok((mut current, mut sprite, mut visible)) = transforms.get_mut(entity) {
            visible.set_if_neq(Visibility::Inherited);
            current.set_if_neq(transform);
            frame.update(&mut sprite);
            sprite.map_unchanged(|s| &mut s.color).set_if_neq(color);
        } else {
            let mut sprite = Sprite {
                image: art.load(format!("creatures/{}", spec.symbol)),
                color,
                ..default()
            };
            frame.apply(&mut sprite);
            let mut entity = commands.entity(entity);
            entity.insert((transform, sprite));
            if spec.screen {
                entity.insert(SpriteMaterial(blend.0.clone()));
            }
        }
    }
}

fn spawn(
    mut commands: Commands,
    server: Res<crate::vector::Artwork>,
    mut bodies: ResMut<Bodies>,
    blend: Res<ScreenBlend>,
    flash: Res<crate::client::FlashSprites>,
    mut mask: Local<Option<Handle<Image>>>,
    mut images: ResMut<Assets<Image>>,
    room: Res<Room>,
    (catalog, data, species, hud): (
        Res<Catalog>,
        Res<PipData>,
        Res<CreatureData>,
        Res<crate::room::HudArt>,
    ),
    creatures: Query<(Entity, &Prop, &Brain, Has<Emergence>), Added<Brain>>,
) {
    for (source, prop, brain, arriving) in &creatures {
        let obj = &room.objects[prop.0];
        let id = &obj.id;
        let species = &species.entries[id];
        let stats = &species.stats;
        // AS applies the owner's color transform to the whole unit, including
        // the arm and weapon even when they animate outside the body clip.
        let hero = brain.level.hero;
        let appearance = |part: &mut EntityCommands| {
            if arriving {
                part.insert(Arriving(source));
            }
            if hero != 0 {
                part.insert(SpriteMaterial(flash.elite[usize::from(hero - 1)].clone()));
            }
        };
        let mut track_aim = machines::attach(&mut commands, source, stats, &blend, appearance);
        if let Some(spec) = &obj.actor
            && stats.weapon_mount() == WeaponMount::Separate
            && let Some(gear) = &spec.equipped
            && let Some((model, sprite)) =
                crate::held::weapon_sprite(&server, &catalog, &data, gear)
        {
            let mut attach = |part: WeaponPart, sprite: Sprite, registration| {
                let mut held = commands.spawn((
                    Carried {
                        source,
                        registration,
                        part,
                    },
                    sprite,
                ));
                if part != WeaponPart::Trail {
                    appearance(&mut held);
                }
                if part == WeaponPart::Mounted {
                    held.insert(crate::pulse::PulseOrigin {
                        gunner: crate::pulse::Gunner::Resident(prop.0),
                        symbol: model.symbol.clone(),
                        ..default()
                    });
                }
                if stats.floating_weapon
                    && stats.telecolor != 0
                    && matches!(part, WeaponPart::Mounted | WeaponPart::Club)
                {
                    let [_, r, g, b] = stats.telecolor.to_be_bytes();
                    held.insert(PictureFilter::Weapon([r, g, b]));
                }
                held.id()
            };
            let mut action = None;
            let melee = data.melee_weapon(spec).filter(|_| stats.floating_weapon);
            let part = if let Some(club) = melee {
                action = crate::held::ActionArt::melee(&server, &model.symbol, &sprite);
                if action.is_none() && club.motion == crate::pip_data::SwingMotion::Arc {
                    let (size, offset) = crate::held::trail_bounds(&hud, club.length / TILE);
                    let trail = Sprite {
                        custom_size: Some(size),
                        color: Color::NONE,
                        ..default()
                    };
                    attach(
                        WeaponPart::Trail,
                        trail,
                        crate::held::Registration {
                            idle: offset,
                            action: Vec2::ZERO,
                        },
                    );
                }
                WeaponPart::Club
            } else if data.toss.contains_key(&gear.id) {
                WeaponPart::Throw
            } else {
                WeaponPart::Mounted
            };
            let weapon = attach(part, sprite, crate::held::Registration::new(model, melee));
            track_aim |= part == WeaponPart::Mounted;
            if let Some(action) = action {
                commands.entity(weapon).insert(action);
            }
        }
        // A griffon's separate gun and arm use one aim history.
        if track_aim {
            commands.entity(source).insert(PreviousAim::default());
        }
        let mut picture = commands.spawn(Picture(source));
        if let BodyArt::Motion(body) = bodies.get(&server, id, species) {
            picture.insert((body.clone(), Sprite::default()));
        } else {
            picture.insert(Sprite::from_image(server.load(format!("creatures/{id}"))));
        }
        if obj.hp == 0. {
            picture.insert(Corpse {
                since: None,
                landing: false,
                grounded: true,
            });
        }
        appearance(&mut picture);
        if matches!(stats.rig, Rig::Bossnecr | Rig::Alicorn) {
            picture.insert(PictureFilter::default());
        }
        let parent = picture.id();
        if stats.contact_radiation > 0. {
            let image = mask.get_or_insert_with(|| images.add(radiation_mask()));
            let light = commands
                .spawn((
                    ChildOf(parent),
                    Sprite {
                        image: image.clone(),
                        custom_size: Some(Vec2::splat(obj.size[1] * 2.)),
                        color: Color::NONE,
                        ..default()
                    },
                    SpriteMaterial(blend.0.clone()),
                ))
                .id();
            commands.entity(parent).insert(RadiationLight(light));
        }
        storm::attach(&mut commands, &server, &blend, parent, stats.rig);
    }
}

impl Brain {
    // Unit.putLoc selects either heroTransforms or the location transform.
    fn unit_tint(&self, room: Color, ignore_room: bool) -> Color {
        if ignore_room || self.level.hero != 0 {
            Color::WHITE
        } else {
            room
        }
    }

    pub(crate) fn display_center(&self, at: Vec2, t: f32) -> Vec2 {
        self.previous.lerp(at, t)
    }
}

// A suspended grip moves every physics step. Aim changes only on a
// control frame. The arm, gun and flash must use the same two samples.
#[derive(Component, Default)]
struct PreviousAim {
    center: Vec2,
    grip: Option<Vec2>,
    target: ControlHistory<Option<Vec2>>,
    barrel: ControlHistory<Option<Vec2>>,
    facing: f32,
    recovery: u16,
}

fn barrel(brain: &Brain, deck: Option<&thunder::Gun>) -> Option<Vec2> {
    deck.map(|gun| gun.barrel.aim)
        .or_else(|| brain.drone.as_ref()?.barrel())
}

fn remember_aim(
    time: Res<Time<Fixed>>,
    population: Res<opponents::Population>,
    mut actors: Query<(&Brain, &Position, Option<&thunder::Gun>, &mut PreviousAim)>,
) {
    let turning = population.phase + time.delta_secs() * REFERENCE_HZ >= 1.;
    for (brain, pos, gun, mut prev) in &mut actors {
        if turning {
            let target = brain.tracking.then_some(brain.target);
            let aim = barrel(brain, gun).or_else(|| brain.ultra.as_ref().map(|g| g.stream_aim));
            if prev.snap(brain) {
                prev.target = ControlHistory::new(target);
                prev.barrel = ControlHistory::new(aim);
            } else {
                prev.target.push(target);
                prev.barrel.push(aim);
            }
            prev.facing = brain.look_direction();
            prev.recovery = brain.combat.recovery;
        }
        prev.center = pos.0;
        prev.grip = brain.combat.floating_grip;
    }
}

fn control_phase(population: &opponents::Population, fixed: &Time<Fixed>) -> f32 {
    crate::motion::control_phase(population.phase, fixed.overstep_fraction())
}

impl PreviousAim {
    fn snap(&self, brain: &Brain) -> bool {
        // Changing sides is a sprite flip. On release the picture must
        // already point along the shot instead of trailing by a frame.
        self.center != brain.previous
            || self.facing != brain.look_direction()
            || self.recovery < brain.combat.recovery
    }

    fn target(&self, brain: &Brain, phase: f32) -> Vec2 {
        if !brain.tracking || self.snap(brain) {
            return brain.target;
        }
        match self.target.segment(Some(brain.target), phase) {
            (Some(from), Some(to), t) => from.lerp(to, t),
            _ => brain.target,
        }
    }

    fn grip(&self, brain: &Brain, t: f32) -> Option<Vec2> {
        let to = brain.combat.floating_grip?;
        Some(match self.grip {
            Some(from) if self.center == brain.previous => from.lerp(to, t),
            _ => to,
        })
    }

    fn mount(
        &self,
        brain: &Brain,
        species: &Species,
        feet: Vec2,
        target: Vec2,
        t: f32,
    ) -> wings::Mount {
        let joint = self
            .grip(brain, t)
            .unwrap_or_else(|| brain.mount_anchor(species, feet));
        brain.mount_from(species, joint, target)
    }
}

#[test]
fn weapon_render_tracks_grip_and_snaps_on_fire_or_flip() {
    let prev = PreviousAim {
        target: ControlHistory::new(Some(Vec2::X)),
        grip: Some(Vec2::ZERO),
        facing: 1.,
        ..default()
    };
    let mut brain = Brain {
        tracking: true,
        facing: 1.,
        target: Vec2::ONE,
        ..default()
    };
    brain.combat.floating_grip = Some(Vec2::X);
    assert_eq!(prev.grip(&brain, 0.5), Some(Vec2::X * 0.5));
    assert_eq!(prev.target(&brain, 0.25), vec2(1., 0.25));
    brain.combat.recovery = 1;
    assert_eq!(prev.target(&brain, 0.25), brain.target);
    brain.combat.recovery = 0;
    brain.facing = -1.;
    assert_eq!(prev.target(&brain, 0.), brain.target);
    brain.teleport(Vec2::splat(12.));
    assert_eq!(prev.grip(&brain, 0.), brain.combat.floating_grip);
}

#[derive(Component)]
#[require(crate::play::Terrain)]
struct Carried {
    source: Entity,
    registration: crate::held::Registration,
    part: WeaponPart,
}

#[derive(Clone, Copy, PartialEq)]
enum WeaponPart {
    Mounted,
    Club,
    Throw,
    Trail,
}

type CarriedSprites<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Carried,
        Option<&'static mut crate::pulse::PulseOrigin>,
        Option<&'static mut crate::held::ActionArt>,
        &'static mut Sprite,
        &'static mut Transform,
        &'static mut Visibility,
    ),
>;

fn carry(
    mut commands: Commands,
    population: Res<opponents::Population>,
    players: Query<&crate::play::Focus>,
    journey: Res<crate::play::Journey>,
    fixed: Res<Time<Fixed>>,
    (room, data): (Res<Room>, Res<CreatureData>),
    server: Res<crate::vector::Artwork>,
    frames: Res<crate::held::TrailFrames>,
    agents: Query<(
        &Prop,
        &Position,
        &Brain,
        &Health,
        Option<&crate::play::Depth>,
        Option<&PreviousAim>,
    )>,
    mut items: CarriedSprites,
) {
    // Interpolate the same control-frame poses for the weapon and trail.
    // Never feed presentation transforms back into the strike trace.
    let phase = control_phase(&population, &fixed);
    let t = fixed.overstep_fraction();
    let room_tint = journey.tint();
    let grips = crate::play::Focus::held_entities(players);
    for (entity, held, muzzle, action, mut sprite, mut pose, mut visibility) in &mut items {
        let Ok((prop, pos, brain, hp, depth, previous)) = agents.get(held.source) else {
            commands.entity(entity).despawn();
            continue;
        };
        if !hp.alive() {
            commands.entity(entity).despawn();
            continue;
        }
        let trail = held.part == WeaponPart::Trail;
        let mut alpha = brain.veil.alpha();
        if held.part == WeaponPart::Throw {
            if !brain.throw_visible() {
                visibility.set_if_neq(Visibility::Hidden);
                continue;
            }
            visibility.set_if_neq(Visibility::Inherited);
        }
        if trail {
            let (opacity, empowered) = brain.club_trail();
            alpha *= opacity;
            if alpha <= 0. {
                visibility.set_if_neq(Visibility::Hidden);
                continue;
            }
            frames.apply(&mut sprite, empowered);
            visibility.set_if_neq(Visibility::Inherited);
        }
        let center = brain.display_center(pos.0, t);
        let obj = &room.objects[prop.0];
        let species = &data.entries[&obj.id];
        let stats = &species.stats;
        let body_facing = brain.look_direction();
        let target = previous.map_or(brain.target, |prev| prev.target(brain, phase));
        let mount = stats.frame_mount().then(|| {
            let feet = center - Vec2::Y * obj.size[1] * 0.5;
            match previous {
                Some(prev) => prev.mount(brain, species, feet, target, t),
                None => brain.mount_pose(species, feet),
            }
        });
        let origin = mount
            .as_ref()
            .map_or(center + vec2(body_facing, 0.12), |m| m.grip);
        let (origin, facing, angle) = if held.part == WeaponPart::Throw {
            // WThrow.animate doesn't rotate or mirror the held grenade.
            (origin, 1., 0.)
        } else if held.part != WeaponPart::Mounted {
            brain.club_pose(origin, body_facing, phase)
        } else {
            let aim = target - origin;
            let facing = if stats.floating_weapon && brain.tracking && aim.x != 0. {
                aim.x.signum()
            } else {
                body_facing
            };
            let angle = if let Some(mount) = mount
                && !stats.floating_weapon
            {
                mount.angle
            } else if brain.tracking {
                aim.y.atan2(aim.x.abs()) * facing
            } else {
                -0.25 * facing
            };
            (origin, facing, angle)
        };
        if let Some(mut muzzle) = muzzle {
            muzzle.origin = origin;
            muzzle.left = facing < 0.;
            muzzle.angle = angle
                - if muzzle.left {
                    std::f32::consts::PI
                } else {
                    0.
                };
        }
        let mut offset = if let Some(mut action) = action
            && action.show(&server, &mut sprite, brain.club_action())
        {
            held.registration.action
        } else {
            held.registration.idle
        };
        offset.x *= facing;
        let carried = grips.contains(&held.source);
        let tint = brain.unit_tint(room_tint, carried).with_alpha(alpha);
        flip_and_tint(&mut sprite, facing < 0., tint);
        let layer = creature_layer(
            stats.rig,
            carried,
            prop.draw_order(&room, depth).1,
            if trail { 2 } else { 1 },
        );
        pose.set_if_neq(mounted(origin.extend(layer), offset, angle));
    }
}

type Drawable<'a> = (
    Entity,
    &'a Picture,
    Option<&'a BodyTracks>,
    &'a mut Sprite,
    &'a mut Transform,
    Option<&'a Corpse>,
    Option<&'a mut PictureFilter>,
    Option<&'a RadiationLight>,
);

fn creature_layer(rig: Rig, carried: bool, rank: usize, part: usize) -> f32 {
    if rig == Rig::Thunderhead {
        crate::client::actor_layer(2.9, rank, part)
    } else {
        crate::client::unit_layer(rank, carried, None, part)
    }
}

fn draw(
    mut commands: Commands,
    mut frames: crate::vector::actor::Frames<128>,
    (room, journey, players): (
        Res<Room>,
        Res<crate::play::Journey>,
        Query<&crate::play::Focus>,
    ),
    fixed: Res<Time<Fixed>>,
    population: Res<opponents::Population>,
    data: Res<CreatureData>,
    creatures: Query<(
        &Prop,
        &Position,
        &Brain,
        &Health,
        Option<&Remains>,
        Option<&crate::play::Depth>,
    )>,
    mut views: Query<Drawable>,
    mut lights: Query<(&mut Sprite, &mut Transform), Without<Picture>>,
) {
    let phase = control_phase(&population, &fixed);
    let t = fixed.overstep_fraction();
    let room_tint = journey.tint();
    let grips = crate::play::Focus::held_entities(players);
    for (entity, picture, tracks, mut sprite, mut transform, corpse, form, light) in &mut views {
        let Ok((prop, position, brain, hp, remains, depth)) = creatures.get(picture.0) else {
            commands.entity(entity).despawn();
            continue;
        };
        let obj = &room.objects[prop.0];
        let species = &data.entries[&obj.id];
        let clips = &species.clips;
        let rig = species.stats.rig;
        let alive = hp.alive();
        let (sample, motion) = if alive || matches!(rig, Rig::Thunderhead | Rig::Destr1) {
            if corpse.is_some() {
                commands.entity(entity).remove::<Corpse>();
            }
            let i = brain.pose_frame(species);
            (
                clips[&brain.clip].frames[i],
                tracks.map(|body| body.live(brain, i, phase)),
            )
        } else if let Some(body) = remains.filter(|r| r.reforming() && r.revival < 20) {
            // UnitZombie.animate runs the original death poses in reverse.
            let i = usize::from(body.revival);
            let motion = tracks.map(|body| {
                let node = body.0[&Clip::Die][i];
                (node, node, 0.)
            });
            (clips[&Clip::Die].frames[i], motion)
        } else if clips.contains_key(&Clip::Die) && remains.is_some() {
            let now = fixed.elapsed_secs_f64() + fixed.overstep().as_secs_f64();
            // A species with no separate landing clip plays its die strip
            // exactly once, including while it is falling or being carried.
            let has_fall = clips.contains_key(&Clip::Fall);
            let grounded = brain.standing() || !has_fall;
            let landing = has_fall && (!grounded || corpse.is_some_and(|c| c.landing));
            let pose = if let Some(state) = corpse.filter(|state| state.grounded == grounded) {
                *state
            } else {
                let state = Corpse {
                    since: Some(now),
                    landing,
                    grounded,
                };
                commands.entity(entity).insert(state);
                state
            };
            let (clip, i, t) = pose.pose(species, now);
            let motion = tracks.map(|body| {
                let nodes = &body.0[&clip];
                (nodes[i], nodes[(i + 1).min(nodes.len() - 1)], t)
            });
            (clips[&clip].frames[i], motion)
        } else {
            commands.entity(entity).despawn();
            continue;
        };
        // Rotation through 180 degrees mirrors the registration point as
        // well as the image, independently of the patrol direction.
        let upended = brain.anchor == Some(Anchor::Slime);
        let climbing = rig == Rig::Ant && brain.combat.climbing();
        let facing = if climbing {
            if (brain.facing > 0.) == brain.combat.climbing_up() {
                1.
            } else {
                -1.
            }
        } else if matches!(
            rig,
            Rig::Necros | Rig::Thunderhead | Rig::Ttur | Rig::Destr1
        ) {
            1.
        } else if upended {
            -1.
        } else {
            brain.look_direction()
        };
        let mut frame = if let Some((a, b, t)) = motion {
            let density = sample.scale.recip().round().max(2.) as u32;
            let pose = frames.pair(a, b, t, density);
            if sprite.image != pose.image {
                sprite.image.clone_from(&pose.image);
            }
            FramePlacement::body(pose, facing, density)
        } else {
            sample.placement(facing)
        };
        let mut offset = frame.offset;
        if upended {
            offset.y = 40. / TILE - offset.y;
        }
        let center = brain.display_center(position.0, t);
        let rolling = matches!(rig, Rig::Roller | Rig::Dront);
        if sprite.flip_y != upended {
            sprite.flip_y = upended;
        }
        // UnitPlayer.actTele brings the held object to the front of its
        // world layer. Keep the atlas untouched for S.A.T.S. and particles.
        let carried = rig != Rig::Thunderhead && grips.contains(&picture.0);
        let color = brain.unit_tint(room_tint, carried);
        let layer = creature_layer(rig, carried, prop.draw_order(&room, depth).1, 0);
        let mut pose = *transform;
        pose.scale.z = crate::client::part_step(layer);
        let alpha = if alive { brain.opacity() } else { 1. };
        let mut tint = color.with_alpha(alpha);
        if let Some(mut form) = form {
            let shape = if !alive {
                PictureFilter::Material
            } else if brain.phasing()
                && let Some(aspect) = species.stats.aspect
            {
                // UnitAlicorn.nmColor is distinct from its levitation tint.
                let color = match aspect {
                    Aspect::Veil => [0x25, 0x3b, 0x8e],
                    Aspect::Blink => [0x55, 0x00, 0x88],
                    Aspect::Psy => [0x00, 0x99, 0x00],
                };
                PictureFilter::Phase { color, alpha }
            } else if brain.in_shadow() {
                PictureFilter::Shadow(alpha)
            } else if brain.ghost_form() {
                PictureFilter::Ghost(alpha)
            } else {
                PictureFilter::Material
            };
            form.set_if_neq(shape);
            if shape != PictureFilter::Material {
                tint = color.with_alpha(0.);
            }
        }
        if species.stats.roost && brain.level.hero == 1 {
            // UnitBat.setHero scales the artwork about its feet, keeping
            // the original collision bounds and hanging anchor.
            frame.size *= 1.2;
            offset *= 1.2;
        }
        if brain.veil.slime() {
            frame.size.y *= 0.5;
            offset.y *= 0.5;
        }
        let rotation = || brain.turns.angle(brain.rotation, phase);
        let mut rotate = |pivot: Vec2, local: Vec2, angle: f32| {
            pose = mounted(pivot.extend(layer), local, angle).with_scale(pose.scale);
        };
        if climbing {
            let angle = brain.facing * std::f32::consts::FRAC_PI_2;
            let feet = center + Vec2::X * (brain.facing * obj.size[0] * 0.5);
            rotate(feet, offset, angle);
        } else if rig == Rig::Fish && alive {
            let mut pivot = Vec2::from(clips[&brain.clip].mounts[brain.frame]) / TILE;
            pivot.x *= facing;
            let scale = if brain.level.hero == 1 { 1.2 } else { 1. };
            frame.size *= scale;
            let feet = center - Vec2::Y * (obj.size[1] * 0.5);
            rotate(feet + pivot, (offset - pivot) * scale, rotation());
        } else if rig == Rig::Msp {
            let size = Vec2::from(obj.size);
            let (angle, pivot) = match brain.anchor {
                Some(Anchor::Surface(field::Mount::Ceiling, _)) => {
                    (std::f32::consts::PI, Vec2::Y * size.y * 0.5)
                }
                Some(Anchor::Surface(field::Mount::Wall(side), _)) => (
                    side * std::f32::consts::FRAC_PI_2,
                    Vec2::X * side * size.x * 0.5,
                ),
                _ => (0., Vec2::NEG_Y * size.y * 0.5),
            };
            rotate(center + pivot, offset, angle);
        } else if rig == Rig::Thunderhead {
            pose.translation = (center - thunder::HIT_OFFSET).extend(layer);
        } else if rolling {
            rotate(center, offset, rotation());
        } else if matches!(
            rig,
            Rig::Vortex | Rig::Scythe | Rig::Spectre | Rig::Transmitter | Rig::Dron
        ) {
            // Rotate at the authored osn registration, not at the center
            // of its cropped picture. Both adjoined blade layers share it.
            let pivot = match rig {
                Rig::Dron => Vec2::from(clips[&Clip::Stay].mounts[brain.frame]) / TILE,
                Rig::Spectre => vec2(-4.15 * facing, 52.45) / TILE,
                Rig::Transmitter => vec2(0., 15.) / TILE,
                Rig::Scythe => vec2(4.9, 30.35) / TILE,
                _ => Vec2::Y * (20. / TILE),
            };
            let feet = center - Vec2::Y * obj.size[1] * 0.5;
            rotate(feet + pivot, offset - pivot, rotation());
        } else {
            // Release a climbing pose and reset the last live fish tilt on death.
            pose.rotation = Quat::IDENTITY;
            let height = remains.map_or(obj.size[1], |body| body.size.y);
            if let Some(jitter) = brain.collapse_shake() {
                offset += jitter;
            }
            pose.translation = (center - Vec2::Y * height * 0.5 + offset).extend(layer);
        }
        frame.update(&mut sprite);
        flip_and_tint(&mut sprite, facing < 0. && !rolling, tint);
        transform.set_if_neq(pose);
        if let Some(light) = light
            && let Ok((halo, local)) = lights.get_mut(light.0)
        {
            let amount = if !alive {
                0.
            } else if matches!(brain.veil, veil::Veil::Digging) {
                ((brain.frame as f32 + phase) * 0.05).clamp(0., 1.)
            } else {
                alpha
            };
            let at = (Vec2::Y * (obj.size[1] * 0.5 * amount) - offset).extend(1.);
            local.map_unchanged(|t| &mut t.translation).set_if_neq(at);
            let tint = Color::linear_rgba(0.12 * amount, 0.5 * amount, 0.04 * amount, amount);
            halo.map_unchanged(|s| &mut s.color).set_if_neq(tint);
        }
    }
}
