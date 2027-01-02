//! The equipped world sprite has its own registration point and levitation
//! pose. Only the inventory switch decides when that sprite is attached.
use crate::{
    catalog::{Catalog, Detail, Id, Kind},
    client::{PreviousPose, SWING_TRAIL_Z, ViewOf, WEAPON_Z, player_layer},
    inventory::Inventory,
    motor::Player,
    pip_data::{HeldPose, Model, PipData, SwingMotion, SwingSpec},
    play::{
        PlayerId, Pointer,
        ranged::{Aim, anchor},
        swing::{self, Swing},
        toss::Toss,
    },
    pulse::{PulseOrigin, RenderPulse},
    room::{HudArt, REFERENCE_HZ, Room, TILE},
    vector::{Artwork, PoseCanvas},
};
use avian2d::prelude::Rotation;
use bevy::prelude::*;
use std::f32::consts::PI;

mod gun;

pub struct HeldPlugin;

impl Plugin for HeldPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Startup,
            |mut commands: Commands, server: Res<crate::vector::Artwork>| {
                commands.insert_resource(TrailFrames {
                    ordinary: server.load("held/swing"),
                    empowered: server.load("held/swing_empowered"),
                });
            },
        )
        .add_systems(
            FixedLast,
            (attach, follow).chain().after(crate::play::RoomTransition),
        )
        .add_systems(
            Update,
            (
                draw.before(RenderPulse),
                trail,
                airborne.run_if(any_with_component::<Toss>),
            ),
        );
    }
}

pub(crate) fn spawn(commands: &mut Commands, owner: Entity) -> Entity {
    let weapon = commands
        .spawn((
            ViewOf(owner),
            Held::default(),
            LevitationMask::default(),
            PulseOrigin::default(),
            Sprite::default(),
            Visibility::Hidden,
        ))
        .id();
    commands.spawn((
        ViewOf(owner),
        Name::new("Swing trail"),
        Trail(weapon),
        Sprite::default(),
        Visibility::Hidden,
    ));
    weapon
}

#[derive(Component)]
struct Trail(Entity);

#[derive(Resource)]
pub(crate) struct TrailFrames {
    ordinary: Handle<Image>,
    empowered: Handle<Image>,
}

impl TrailFrames {
    pub(crate) fn apply(&self, sprite: &mut Sprite, empowered: bool) {
        let frame = if empowered {
            &self.empowered
        } else {
            &self.ordinary
        };
        if sprite.image != *frame {
            sprite.image.clone_from(frame);
        }
    }
}

/// The emitter may cover just one authored layer. None uses the entire silhouette.
#[derive(Component, Default)]
pub(crate) struct LevitationMask(pub Option<Handle<Image>>);

#[derive(Component, Default)]
pub(crate) struct Held {
    id: Option<Id>,
    last: Option<(Vec2, Option<Id>)>,
    art: Option<Appearance>,
}

impl Held {
    /// WThrow sets alpha to zero between throws without releasing the item.
    pub(crate) fn levitating(&self) -> bool {
        self.art.is_some()
    }
}

struct Appearance {
    symbol: String,
    action: Option<ActionArt>,
    pose: HeldPose,
    stack: Option<Id>,
    length: f32,
    registration: Registration,
    previous: Vec2,
    origin: Vec2,
    angle: f32,
    previous_angle: Option<f32>,
    side: f32,
}

impl Appearance {
    fn turn(&mut self, side: f32, angle: f32, continuous: bool) {
        self.previous_angle = (continuous && self.side == side).then_some(self.angle);
        self.angle = angle;
        self.side = side;
    }

    fn transform(&self, t: f32) -> (Vec2, f32) {
        let angle = self.previous_angle.map_or(self.angle, |from| {
            crate::motion::lerp_angle(from, self.angle, t)
        });
        (self.previous.lerp(self.origin, t), angle)
    }

    fn visibility(&self, inventory: &Inventory) -> Visibility {
        // WThrow hides the next item during this hand's recovery. A throw
        // from the shortcut slot leaves an unrelated primary visible.
        if self.stack.is_some_and(|id| {
            inventory.quantity(id) == 0
                || inventory
                    .firing_weapon()
                    .is_some_and(|weapon| inventory.held() == Some(weapon))
        }) {
            Visibility::Hidden
        } else {
            Visibility::Visible
        }
    }
}

/// Idle images are cropped, action frames are centred on the authored pivot.
/// Register both to the same contact point without changing weapon reach.
#[derive(Clone, Copy)]
pub(crate) struct Registration {
    pub idle: Vec2,
    pub action: Vec2,
}

pub(crate) fn weapon_sprite<'a>(
    server: &crate::vector::Artwork,
    catalog: &Catalog,
    data: &'a PipData,
    gear: &crate::room::LootSpec,
) -> Option<(&'a Model, Sprite)> {
    let key = catalog.find(gear.kind, &gear.id, gear.variant)?;
    let Detail::Image { symbol, frame, .. } = &catalog.get(key).detail else {
        return None;
    };
    let model = data.held.get(&(symbol.to_string(), *frame))?;
    let mut sprite = Sprite::from_image(server.load(format!("held/{}", model.path)));
    sprite.custom_size = Some(vec2(model.width, model.height) / TILE);
    Some((model, sprite))
}

impl Registration {
    pub(crate) fn new(model: &Model, melee: Option<&SwingSpec>) -> Self {
        let anchor = vec2(
            model.width * 0.5 - model.anchor_x,
            model.anchor_y - model.height * 0.5,
        ) / TILE;
        let action = match melee {
            Some(spec) if spec.motion == SwingMotion::Thrust => {
                Vec2::X * (spec.inset - (model.width - model.anchor_x)) / TILE
            }
            _ => Vec2::ZERO,
        };
        Self {
            idle: anchor + action,
            action,
        }
    }
}

// Animated canvases use the source pivot as their center. The idle
// drawing stays tightly cropped for the inventory and its aura.
struct Frames {
    images: Vec<Handle<Image>>,
    size: Vec2,
}

impl Frames {
    fn load(art: &crate::vector::Artwork, name: &str) -> Option<Self> {
        let size = art.canvas_size(&format!("{name}/1"))? / (3. * TILE);
        let count = art.frames(&format!("{name}/")).count();
        let images = (1..=count)
            .map(|i| art.load(format!("{name}/{i}")))
            .collect();
        Some(Self { images, size })
    }

    fn show(&self, sprite: &mut Sprite, index: usize) {
        let image = &self.images[index % self.images.len()];
        if sprite.image != *image {
            sprite.image = image.clone();
            sprite.custom_size = Some(self.size);
        }
    }
}

enum Motion {
    Swing([Frames; 2]),
    Powered([Vec<u32>; 2], PoseCanvas),
    Gun(gun::Gun),
}

#[derive(Component)]
pub(crate) struct ActionArt {
    motion: Motion,
    mask: Option<Handle<Image>>,
    idle: Handle<Image>,
    idle_mask: Option<Handle<Image>>,
    idle_size: Vec2,
}

impl ActionArt {
    pub(crate) fn melee(art: &Artwork, symbol: &str, sprite: &Sprite) -> Option<Self> {
        Self::load(art, symbol, HeldPose::Swing, sprite, None)
    }

    fn swing(art: &Artwork, key: &str, player: bool) -> Option<Motion> {
        if player {
            let size = art.canvas_size(&format!("{key}/2/1"))?;
            // These frame numbers are unpadded, unlike the gun tracks.
            let poses = [2, 3].map(|pose| {
                let prefix = format!("{key}/{pose}/");
                (1..=art.frames(&prefix).count())
                    .map(|i| art.node(&format!("{prefix}{i}")))
                    .collect::<Vec<_>>()
            });
            if poses.iter().any(Vec::is_empty) {
                return None;
            }
            if poses.iter().any(|track| art.moving_track(track)) {
                return Some(Motion::Powered(
                    poses,
                    PoseCanvas::new(art, size.as_uvec2()),
                ));
            }
        }
        // Raiders and drawing-only swaps can keep sharing the static sheets.
        Some(Motion::Swing([
            Frames::load(art, &format!("{key}/2"))?,
            Frames::load(art, &format!("{key}/3"))?,
        ]))
    }

    fn load(
        art: &Artwork,
        symbol: &str,
        pose: HeldPose,
        sprite: &Sprite,
        player_mask: Option<&LevitationMask>,
    ) -> Option<Self> {
        let (motion, mask_key) = match pose {
            HeldPose::Swing | HeldPose::Point | HeldPose::Center => {
                let key = format!("held/action/{symbol}");
                (
                    Self::swing(art, &key, player_mask.is_some())?,
                    format!("{key}/mask"),
                )
            }
            HeldPose::Follow => {
                let key = format!("held/gun/{symbol}");
                (
                    Motion::Gun(gun::Gun::load(art, &key)?),
                    format!("{key}/mask/0001"),
                )
            }
            HeldPose::Toss => return None,
        };
        Some(Self {
            motion,
            mask: art.canvas_size(&mask_key).map(|_| art.load(mask_key)),
            idle: sprite.image.clone(),
            idle_mask: player_mask.and_then(|mask| mask.0.clone()),
            idle_size: sprite.custom_size?,
        })
    }

    // WClub's powered weapons use poses 2 and 3 instead of visVzz. Their
    // action canvases are centered on the grip, unlike the cropped idle art.
    pub(crate) fn show(
        &mut self,
        art: &Artwork,
        sprite: &mut Sprite,
        swing: Option<(bool, usize)>,
    ) -> bool {
        self.show_at(art, sprite, swing.map(|(hit, age)| (hit, age as f32)), 1.)
    }

    fn show_at(
        &mut self,
        art: &Artwork,
        sprite: &mut Sprite,
        swing: Option<(bool, f32)>,
        t: f32,
    ) -> bool {
        let active = match &mut self.motion {
            Motion::Gun(gun) => gun.show(art, sprite, t),
            Motion::Swing(poses) => swing.is_some_and(|(contact, age)| {
                poses[usize::from(contact)].show(sprite, age as usize);
                true
            }),
            Motion::Powered(poses, canvas) => swing.is_some_and(|(contact, age)| {
                let track = &poses[usize::from(contact)];
                let i = age as usize % track.len();
                let sample = art.motion_sample(track[i], track[(i + 1) % track.len()], age.fract());
                canvas.show(art, sprite, sample, canvas.size() / (3. * TILE))
            }),
        };
        if !active && sprite.image != self.idle {
            sprite.image.clone_from(&self.idle);
            sprite.custom_size = Some(self.idle_size);
        }
        active
    }
}

#[derive(Component)]
struct Flight(Option<Frames>);

type FlightView = (&'static Flight, &'static mut Sprite, &'static mut Transform);

fn airborne(
    mut commands: Commands,
    art: Res<crate::vector::Artwork>,
    data: Res<PipData>,
    catalog: Res<Catalog>,
    fixed: Res<Time<Fixed>>,
    mut items: Query<(Entity, &Toss, &PreviousPose, Option<FlightView>)>,
) {
    let t = fixed.overstep_fraction();
    for (entity, item, previous, view) in &mut items {
        let (pos, angle) = item.pose();
        let (at, turn) = PreviousPose::sample(Some(previous), pos, Rotation::radians(angle), t);
        let pose = Transform::from_translation(at.extend(4.5)).with_rotation(turn.into());
        let def = catalog.get(item.gear);
        let frame_at = || item.frame(&data.toss[def.name.as_ref()]);
        if let Some((clip, mut sprite, mut current)) = view {
            if let Some(frames) = &clip.0 {
                frames.show(&mut sprite, frame_at());
            }
            *current = pose;
        } else if let Detail::Image { symbol, frame, .. } = &def.detail
            && let Some(model) = data.held.get(&(symbol.to_string(), *frame))
        {
            let clip = Frames::load(&art, &format!("held/flight/{symbol}"));
            let mut sprite = Sprite::default();
            if let Some(frames) = &clip {
                frames.show(&mut sprite, frame_at());
            } else {
                sprite.image = art.load(format!("held/{}", model.path));
                sprite.custom_size = Some(vec2(model.width, model.height) / TILE);
            }
            commands.entity(entity).insert((Flight(clip), sprite, pose));
        }
    }
}

fn attach(
    story: Res<crate::story::StoryState>,
    players: Query<(&Player, &PlayerId, &Inventory, &crate::play::Vitals)>,
    catalog: Res<Catalog>,
    data: Res<PipData>,
    server: Res<crate::vector::Artwork>,
    room: Res<Room>,
    mut views: Query<(
        &ViewOf,
        &mut Held,
        &mut Sprite,
        &mut Visibility,
        &mut LevitationMask,
    )>,
) {
    for (owner, mut held, mut sprite, mut visibility, mut mask) in &mut views {
        let (player, &id, inventory, stats) = players.get(owner.0).unwrap();
        if stats.downed.is_some()
            || story
                .for_actor(id)
                .is_some_and(|s| !s.control || s.pose().is_some())
        {
            visibility.set_if_neq(Visibility::Hidden);
            continue;
        }
        if held.id == inventory.held() {
            if let Some(art) = &held.art {
                visibility.set_if_neq(art.visibility(inventory));
            }
            continue;
        }
        held.id = inventory.held();
        held.art = None;
        mask.0 = None;
        *visibility = Visibility::Hidden;
        sprite.image = Handle::default();
        let Some(id) = held.id else { continue };
        let definition = catalog.get(id);
        if data
            .ranged
            .get(definition.name.as_ref())
            .is_some_and(|rows| rows.first().is_some_and(|s| !s.cast.is_empty()))
        {
            continue;
        }
        let Detail::Image { symbol, frame, .. } = &definition.detail else {
            continue;
        };
        let Some(model) = data.held.get(&(symbol.to_string(), *frame)) else {
            warn!("Missing equipped image for {symbol} frame {frame}");
            continue;
        };
        let size = vec2(model.width, model.height) / TILE;
        let melee = swing::weapon(&data, definition);
        let origin = player.center(&room);
        let mut art = Appearance {
            symbol: symbol.to_string(),
            action: None,
            pose: model.pose,
            stack: if model.pose == HeldPose::Toss {
                catalog.find(Kind::Item, &definition.name, 0)
            } else {
                None
            },
            length: melee.map_or(0., |spec| spec.length / TILE),
            registration: Registration::new(model, melee),
            previous: origin,
            origin,
            angle: 0.,
            previous_angle: None,
            side: f32::from(player.facing),
        };
        sprite.image = server.load(format!("held/{}", model.path));
        mask.0 = model
            .has_glow_mask
            .then(|| server.load(format!("held/mask/{}", model.path)));
        sprite.custom_size = Some(size);
        art.action = ActionArt::load(&server, &art.symbol, art.pose, &sprite, Some(&mask));
        *visibility = art.visibility(inventory);
        held.art = Some(art);
    }
}

fn follow(
    players: Query<(
        &Player,
        &Inventory,
        &Swing,
        &Aim,
        &crate::play::sats::Sats,
        &Pointer,
    )>,
    time: Res<Time<Fixed>>,
    room: Res<Room>,
    mut views: Query<(&ViewOf, &mut Held)>,
) {
    use HeldPose::*;
    let dt = time.delta_secs() * REFERENCE_HZ;
    if dt == 0. {
        return;
    }
    for (owner, mut held) in &mut views {
        let (player, inventory, swing, aim, sats, pointer) = players.get(owner.0).unwrap();
        let aim = aim.primary();
        let id = held.id;
        let last = held.last.replace((player.feet, id));
        let continuous = last == Some((player.previous, held.id));
        if let Some(id) = aim.id
            && Some(id) == held.id
        {
            if let Some(view) = &mut held.art {
                if let Some(ActionArt {
                    motion: Motion::Gun(gun),
                    ..
                }) = &mut view.action
                {
                    gun.advance(sats.weapon_frames(id, dt), aim, inventory);
                }
                view.previous = aim.previous;
                view.origin = aim.origin;
                // WThrow.animate keeps the held model upright. Only the
                // projectile uses the throw angle and its own spin.
                let angle = if view.pose == Toss {
                    0.
                } else {
                    aim.angle + if aim.side < 0. { PI } else { 0. }
                };
                view.turn(aim.side, angle, continuous);
            }
            continue;
        }
        let retract = inventory.selected() != inventory.held();
        // The final contact pose can outlive the attack clock by one fixed step.
        if swing.id.is_some() && swing.id == held.id && (!retract || swing.action.is_some()) {
            if let Some(view) = &mut held.art {
                view.previous = if continuous {
                    view.origin
                } else {
                    swing.display
                };
                view.origin = swing.display;
                view.turn(swing.side, swing.angle, continuous);
            }
            continue;
        }
        let Some(view) = &mut held.art else { continue };
        view.previous_angle = None;
        let feet = player.feet;
        let facing = f32::from(player.facing);
        let size = player.size(&room);
        let middle = feet + Vec2::Y * size.y * 0.5;
        let cursor = pointer.0.unwrap_or(middle + Vec2::X * facing * size.x);
        let near = matches!(view.pose, Swing | Point | Center);
        let base = anchor(player, &room, cursor, retract, near);
        if last.is_some_and(|(feet, _)| feet != player.previous) {
            view.origin = base;
        }
        view.previous = view.origin;
        view.origin = view.origin.lerp(base, 1. - 0.8_f32.powf(dt));
        if view.pose == Follow {
            let delta = cursor - view.origin;
            let side = if delta.x < 0. { -1. } else { 1. };
            let angle = delta.to_angle() + if side < 0. { PI } else { 0. };
            view.turn(side, angle, continuous);
        }
    }
}

fn draw(
    players: Query<(
        &PlayerId,
        Option<&crate::creature::Senses>,
        &Swing,
        &crate::play::sats::Sats,
    )>,
    time: Res<Time<Fixed>>,
    server: Res<crate::vector::Artwork>,
    mut views: Query<(
        &ViewOf,
        &mut Held,
        &mut Sprite,
        &mut Transform,
        &mut PulseOrigin,
        &mut LevitationMask,
        &Visibility,
    )>,
) {
    for (owner, mut held, mut sprite, mut transform, mut pulse, mut mask, visibility) in &mut views
    {
        let (&player, senses, swing, sats) = players.get(owner.0).unwrap();
        pulse.gunner = crate::pulse::Gunner::Player(player);
        pulse.symbol.clear();
        let id = held.id;
        let Some(art) = &mut held.art else { continue };
        let alpha = if senses.is_some_and(crate::creature::Senses::cloaked) {
            crate::client::CLOAK_OPACITY
        } else {
            1.
        };
        sprite.color.set_alpha(alpha);
        let t = time.overstep_fraction();
        let mut offset = art.registration.idle;
        if let Some(action) = &mut art.action {
            let phase = swing.action.filter(|_| swing.id == id).map(|contact| {
                let age = match (&action.motion, id) {
                    (Motion::Powered(..), Some(weapon)) => {
                        let step = sats.weapon_frames(weapon, time.delta_secs() * REFERENCE_HZ);
                        (swing.age - (1. - t) * step).max(0.)
                    }
                    _ => swing.age,
                };
                (contact, age)
            });
            let animated = action.show_at(&server, &mut sprite, phase, t);
            if animated {
                if mask.0 != action.mask {
                    mask.0.clone_from(&action.mask);
                }
                offset = art.registration.action;
            } else if mask.0 != action.idle_mask {
                mask.0.clone_from(&action.idle_mask);
            }
        }
        sprite.flip_x = art.side < 0. && art.pose == HeldPose::Follow;
        sprite.flip_y = art.side < 0.
            && matches!(
                art.pose,
                HeldPose::Swing | HeldPose::Point | HeldPose::Center
            );
        if sprite.flip_x {
            offset.x = -offset.x;
        }
        if sprite.flip_y {
            offset.y = -offset.y;
        }
        let (origin, angle) = art.transform(t);
        if *visibility != Visibility::Hidden && art.pose == HeldPose::Follow {
            pulse.symbol.clone_from(&art.symbol);
            pulse.origin = origin;
            pulse.left = sprite.flip_x;
            pulse.angle = angle - if sprite.flip_x { PI } else { 0. };
        }
        transform.rotation = Quat::from_rotation_z(angle);
        transform.translation =
            origin.extend(player_layer(WEAPON_Z, player)) + transform.rotation * offset.extend(0.);
    }
}

/// The player's and the raider's WClub use the same right-facing trail.
pub(crate) fn trail_bounds(art: &HudArt, length_tiles: f32) -> (Vec2, Vec2) {
    let [x, y, w, h] = art.0["swing"];
    let scale = length_tiles / 100.;
    (
        vec2(w, h) * scale,
        vec2(x + w * 0.5, -(y + h * 0.5)) * scale,
    )
}

fn trail(
    time: Res<Time<Fixed>>,
    players: Query<(&PlayerId, &Swing)>,
    art: Res<HudArt>,
    frames: Res<TrailFrames>,
    weapons: Query<(&ViewOf, &Held, &Visibility), Without<Trail>>,
    mut trails: Query<(&Trail, &mut Sprite, &mut Transform, &mut Visibility)>,
) {
    for (trail, mut sprite, mut transform, mut visible) in &mut trails {
        let (owner, held, visibility) = weapons.get(trail.0).unwrap();
        let (&player, swing) = players.get(owner.0).unwrap();
        let Some(view) = held.art.as_ref().filter(|view| {
            view.action.is_none()
                && *visibility != Visibility::Hidden
                && swing.id == held.id
                && swing.trail > 0.
        }) else {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        };
        visible.set_if_neq(Visibility::Visible);
        frames.apply(&mut sprite, swing.empowered);
        let (size, offset) = trail_bounds(&art, view.length);
        sprite.custom_size = Some(size);
        sprite.flip_y = swing.side < 0.;
        sprite.color = Color::WHITE.with_alpha(swing.trail);
        let (origin, angle) = view.transform(time.overstep_fraction());
        let offset = vec2(offset.x, offset.y * swing.side);
        transform.rotation = Quat::from_rotation_z(angle);
        transform.translation = origin.extend(player_layer(SWING_TRAIL_Z, player))
            + transform.rotation * offset.extend(0.);
    }
}

#[cfg(test)]
fn drawing_app() -> App {
    use bevy::render::RenderApp;
    let graphics = crate::content::Pack::graphics(crate::content::TEST_ROOT).unwrap();
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Image>();
    app.insert_sub_app(RenderApp, bevy::app::SubApp::new());
    crate::vector::install(&mut app, &graphics).unwrap();
    app.remove_sub_app(RenderApp);
    app
}

#[test]
#[ignore = "requires compiled melee drawings"]
fn player_blade_rotates_between_keys_while_raiders_and_bitmap_swaps_keep_their_frames() {
    let app = drawing_app();
    let art = app.world().resource::<Artwork>();
    let axe = "held/action/visautoaxe";
    let Motion::Powered(poses, _) = ActionArt::swing(art, axe, true).unwrap() else {
        panic!("expected a rotating blade");
    };
    for track in poses {
        let last = *track.last().unwrap();
        let samples = [0., 0.25, 0.5, 0.75, 1.].map(|t| art.motion_sample(last, track[0], t));
        assert!(samples.windows(2).all(|pair| pair[0] != pair[1]));
    }
    for (key, player) in [(axe, false), ("held/action/visripper", true)] {
        assert!(matches!(
            ActionArt::swing(art, key, player),
            Some(Motion::Swing(_))
        ));
    }
}
