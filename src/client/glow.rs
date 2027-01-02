//! Local sprite effects. Self-levitation can coincide with lifting an object,
//! while defeat replaces the actor glow. A dash only filters the actor body.
use super::{
    Avatar, AvatarView, Drop, Focus, StoryState, TILE, View, ViewOf,
    screen::{FlashBlend, SpriteSource, SpriteSourceItem},
};
use crate::{
    creature::{
        Emergence, EnemyLift,
        view::{Arriving, Picture, PictureFilter},
    },
    held::LevitationMask,
    play::toss::Toss,
};
use bevy::{
    asset::{AssetEventSystems, AssetPath, embedded_asset, embedded_path},
    camera::visibility::VisibilitySystems,
    mesh::MeshVertexBufferLayoutRef,
    prelude::*,
    render::render_resource::{
        AsBindGroup, BlendState, RenderPipelineDescriptor, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
    sprite_render::{AlphaMode2d, Material2d, Material2dKey, Material2dPipeline, Material2dPlugin},
    transform::TransformSystems,
};

pub(super) struct GlowPlugin;

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct FollowSprites;

pub(super) fn materials(app: &mut App) {
    embedded_asset!(app, "glow.wesl");
    embedded_asset!(app, "dash.wesl");
    app.add_plugins((
        Material2dPlugin::<Aura>::default(),
        SpriteMaterialPlugin::<Dash>::default(),
    ));
}

impl Plugin for GlowPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup).add_systems(
            PostUpdate,
            (
                fade_arrivals.run_if(any_with_component::<Arriving>),
                add_filters,
                follow,
            )
                .chain()
                .in_set(FollowSprites)
                .before(TransformSystems::Propagate)
                .before(VisibilitySystems::VisibilityPropagate)
                .before(AssetEventSystems),
        );
    }
}

/// Keep a single body pass for movement, camouflage and freezing.
#[derive(Asset, Reflect, Clone, AsBindGroup)]
pub(super) struct Dash {
    #[uniform(20)]
    pub(super) frost: u32,
}

impl MaterialExtension2d for Dash {
    fn fragment_shader() -> Option<ShaderRef> {
        Some(ShaderRef::Path(
            AssetPath::from_path_buf(embedded_path!("dash.wesl")).with_source("embedded"),
        ))
    }
}

impl Dash {
    pub(super) fn size(sprite: &mut Sprite, size: Vec2, density: u32, width: f32, cloaked: bool) {
        // Three horizontal box filters of width w have support ±1.5w.
        // Expand the quad and UVs equally, leaving the feet and texel scale
        // untouched. Each cached pose has its own transparent outer texel.
        // Active camouflage adds a single 3×3 blur after the dash.
        let field = if cloaked { 1.5 } else { 0. };
        let radius = vec2(1.5 * width + field, field);
        sprite.custom_size = Some(size + 2. * radius / TILE);
        sprite.rect = (radius.x > 0.).then(|| {
            let texels = (size * (TILE * density as f32)).round();
            let pad = radius * density as f32;
            Rect::from_corners(-pad, texels + pad)
        });
    }
}

#[derive(Asset, TypePath, AsBindGroup, Clone, Default, PartialEq)]
#[bind_group_data(bool)]
pub(super) struct Aura {
    #[texture(0)]
    #[sampler(1)]
    image: Handle<Image>,
    #[uniform(2)]
    frame: Vec4,
    #[uniform(2)]
    elite_offset: Vec3,
    #[uniform(2)]
    padding: Vec2,
    #[uniform(2)]
    death: Vec2,
    #[uniform(2)]
    sprite_tint: Vec3,
    #[uniform(2)]
    levitation: f32,
    #[uniform(2)]
    grab_scale: Vec3,
    #[uniform(2)]
    magic_gain: f32,
    #[uniform(2)]
    emergence: f32,
    #[uniform(2)]
    blood_shield: f32,
    #[uniform(2)]
    discharge: f32,
    #[uniform(2)]
    magic_blur: u32,
    #[uniform(2)]
    arc: Vec2,
    #[uniform(2)]
    apparition: Vec4,
    #[uniform(2)]
    magic_color: Vec3,
    #[uniform(2)]
    phase: f32,
    #[uniform(2)]
    dissolve: Vec4,
    #[uniform(2)]
    dissolve_light: f32,
    #[uniform(2)]
    dissolve_seed: u32,
    #[uniform(2)]
    dissolve_size: Vec2,
}

impl From<&Aura> for bool {
    fn from(material: &Aura) -> Self {
        material.apparition.w > 0. || material.discharge > 0. || material.arc.y > 0.
    }
}

#[derive(Resource)]
struct GlowQuad(Handle<Mesh>);

#[derive(Component)]
enum Layer {
    Actor,
    Carried,
    EnemyLift(Entity),
    Equipped,
    Arrival(Entity),
    Form(Entity),
}

enum Effect {
    Grab,
    EnemyLift([f32; 3]),
    SelfLift(f32),
    Equipped,
    Defeat(Vec2),
    Arrival(f32),
    Form(f32),
    Phase { color: [u8; 3], alpha: f32 },
    Discharge,
    Dissolve([u8; 3], Vec4, f32, u32),
    Arc { alpha: f32, screen: bool },
}

impl Material2d for Aura {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path(
            AssetPath::from_path_buf(embedded_path!("glow.wesl")).with_source("embedded"),
        )
    }

    fn alpha_mode(&self) -> AlphaMode2d {
        AlphaMode2d::Blend
    }

    fn specialize(
        _: &Material2dPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        key: Material2dKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        super::screen::set_blend(
            descriptor,
            if key.bind_group_data {
                super::screen::SCREEN_BLEND
            } else {
                BlendState::PREMULTIPLIED_ALPHA_BLENDING
            },
        );
        Ok(())
    }
}

fn setup(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>) {
    commands.insert_resource(GlowQuad(meshes.add(Rectangle::new(1., 1.))));
}

// The original GlowFilter follows each rendered frame, including the
// separate turret layers. Reuse the shared quad and the sprite's atlas.
fn fade_arrivals(
    mut commands: Commands,
    quad: Res<GlowQuad>,
    mut materials: ResMut<Assets<Aura>>,
    timers: Query<&Emergence>,
    mut parts: Query<(Entity, Ref<Arriving>, &mut Sprite)>,
) {
    for (entity, source, mut sprite) in &mut parts {
        let Ok(timer) = timers.get(source.0) else {
            commands.entity(entity).remove::<Arriving>();
            continue;
        };
        sprite.color = sprite.color.with_alpha(1. - timer.strength());
        if source.is_added() {
            commands.spawn((
                Layer::Arrival(entity),
                Mesh2d(quad.0.clone()),
                MeshMaterial2d(materials.add(Aura::default())),
                Visibility::Hidden,
            ));
        }
    }
}

fn add_filters(
    mut commands: Commands,
    quad: Res<GlowQuad>,
    mut materials: ResMut<Assets<Aura>>,
    players: Query<Entity, Added<AvatarView>>,
    parts: Query<Entity, Added<PictureFilter>>,
    lifted: Query<(), (Added<EnemyLift>, Without<crate::motor::Player>)>,
    props: Query<(Entity, &View)>,
    layers: Query<&Layer>,
) {
    let mut spawn = |layer: Layer, owner: Option<Entity>| {
        let mut overlay = commands.spawn((
            layer,
            Mesh2d(quad.0.clone()),
            MeshMaterial2d(materials.add(Aura::default())),
            Visibility::Hidden,
        ));
        if let Some(owner) = owner {
            overlay.insert(ViewOf(owner));
        }
    };
    for owner in &players {
        for layer in [Layer::Actor, Layer::Carried, Layer::Equipped] {
            spawn(layer, Some(owner));
        }
    }
    for entity in &parts {
        spawn(Layer::Form(entity), None);
    }
    // Resolve all newly lifted props in one pass. The overlay follows the
    // visible sprite directly, even when another caster takes over the lift.
    if !lifted.is_empty() {
        for (entity, view) in &props {
            if !view.shadow
                && lifted.contains(view.source)
                && !layers
                    .iter()
                    .any(|layer| matches!(layer, Layer::EnemyLift(id) if *id == entity))
            {
                spawn(Layer::EnemyLift(entity), None);
            }
        }
    }
}

type LooseItem = Or<(With<Drop>, With<Toss>)>;

#[derive(bevy::ecs::system::SystemParam)]
struct Sources<'w, 's> {
    arrivals: Query<'w, 's, (SpriteSource, Option<&'static Visibility>), With<Arriving>>,
    forms: Query<'w, 's, (&'static PictureFilter, SpriteSource)>,
    props: Query<'w, 's, (&'static View, SpriteSource, &'static Visibility)>,
    units: Query<'w, 's, (&'static Picture, SpriteSource)>,
    loose: Query<'w, 's, SpriteSource, LooseItem>,
    lifted: Query<'w, 's, &'static EnemyLift>,
    actor: Query<'w, 's, SpriteSource, With<Avatar>>,
    held: Query<'w, 's, (&'static LevitationMask, SpriteSource, &'static Visibility)>,
    images: Res<'w, Assets<Image>>,
    flash: Res<'w, Assets<FlashBlend>>,
}

impl Sources<'_, '_> {
    fn grab(&self, entity: Entity) -> Option<(Aura, Transform)> {
        let source = self
            .loose
            .get(entity)
            .ok()
            .or_else(|| {
                self.props
                    .iter()
                    .find(|(view, ..)| !view.shadow && view.source == entity)
                    .map(|(_, source, _)| source)
            })
            .or_else(|| {
                self.units
                    .iter()
                    .find(|(unit, _)| unit.0 == entity)
                    .map(|(_, source)| source)
            })?;
        self.glow(source, Effect::Grab)
    }

    fn equipped(&self, weapon: Entity) -> Option<(Aura, Transform)> {
        let (mask, source, visibility) = self.held.get(weapon).ok()?;
        if *visibility == Visibility::Hidden {
            return None;
        }
        let (mut aura, pose) = self.glow(source, Effect::Equipped)?;
        if let Some(image) = &mask.0 {
            self.images.get(image)?;
            aura.image = image.clone();
        }
        Some((aura, pose))
    }

    fn actor_glow(
        &self,
        body: Entity,
        story: Option<&StoryState>,
        downed: Option<crate::play::Downed>,
        strength: f32,
        lift: Option<&EnemyLift>,
    ) -> Option<(Aura, Transform)> {
        let death = downed
            .or_else(|| story.and_then(StoryState::defeat_clock))
            .map_or(Vec2::ZERO, crate::play::Downed::light);
        // UnitPlayer.setFilters replaces the self-levitation glow on capture.
        let effect = if death.x > 0. {
            Effect::Defeat(death)
        } else if let Some(lift) = lift {
            Effect::EnemyLift(lift.color())
        } else if strength > 0. && story.and_then(StoryState::pose).is_none() {
            Effect::SelfLift(strength)
        } else {
            return None;
        };
        self.glow(self.actor.get(body).ok()?, effect)
    }

    fn glow(&self, source: SpriteSourceItem<'_, '_>, effect: Effect) -> Option<(Aura, Transform)> {
        let (sprite, transform) = (source.sprite, source.transform);
        let image = self.images.get(&sprite.image)?;
        let mut frame = sprite
            .rect
            .unwrap_or_else(|| Rect::from_corners(Vec2::ZERO, image.size_f32()));
        let size = sprite.custom_size.unwrap_or(frame.size()) * transform.scale.truncate().abs();
        if sprite.flip_x {
            std::mem::swap(&mut frame.min.x, &mut frame.max.x);
        }
        if sprite.flip_y {
            std::mem::swap(&mut frame.min.y, &mut frame.max.y);
        }
        let (radius, levitation, death) = match effect {
            Effect::Grab => (6., 0., Vec2::ZERO),
            // UnitPlayer's levitFilter1 uses twice the strength of teleFilter.
            Effect::SelfLift(alpha) => (2. + 5. * alpha, 2. * alpha, Vec2::ZERO),
            Effect::Equipped => (6., 1., Vec2::ZERO),
            Effect::EnemyLift(_) => (6., sprite.color.alpha(), Vec2::ZERO),
            Effect::Defeat(color) => (6., 0., color),
            Effect::Arrival(t) => (20. * t, 0., Vec2::ZERO),
            Effect::Form(alpha) => (if alpha < 0. { 3. } else { 6. }, 0., Vec2::ZERO),
            Effect::Phase { .. } => (15., 0., Vec2::ZERO),
            Effect::Dissolve(..) => (3., 0., Vec2::ZERO),
            Effect::Discharge => (4., 0., Vec2::ZERO),
            Effect::Arc { .. } => (5., 0., Vec2::ZERO),
        };
        let magic_blur = matches!(
            effect,
            Effect::Grab | Effect::SelfLift(_) | Effect::Equipped | Effect::EnemyLift(_)
        );
        let border = if magic_blur {
            // Flash quality 3 applies three boxes. Keep their full support in world units.
            Vec2::splat(1.5 * radius / TILE)
        } else if matches!(effect, Effect::Phase { .. }) {
            vec2(radius, 5.) / TILE
        } else {
            Vec2::splat(radius / TILE)
        };
        let aura = Aura {
            image: sprite.image.clone(),
            elite_offset: source.elite_offset(&self.flash),
            frame: vec4(frame.min.x, frame.min.y, frame.max.x, frame.max.y),
            padding: border / size,
            death,
            levitation,
            sprite_tint: sprite.color.to_linear().to_vec3(),
            grab_scale: Vec3::ONE,
            magic_gain: 1.,
            blood_shield: 0.,
            dissolve_seed: if let Effect::Dissolve(_, _, _, seed) = effect {
                seed
            } else {
                0
            },
            dissolve_size: (size * TILE).floor().max(Vec2::ONE),
            dissolve_light: if let Effect::Dissolve(_, _, intensity, _) = effect {
                intensity
            } else {
                0.
            },
            dissolve: if let Effect::Dissolve(_, params, ..) = effect {
                params
            } else {
                Vec4::ZERO
            },
            magic_color: match effect {
                Effect::Dissolve([r, g, b], ..) => Color::srgb_u8(r, g, b),
                Effect::EnemyLift([r, g, b]) => Color::srgb(r, g, b),
                Effect::Phase {
                    color: [r, g, b], ..
                } => Color::srgb_u8(r, g, b),
                _ => Color::srgb(0., 1., 0.),
            }
            .to_linear()
            .to_vec3(),
            phase: if let Effect::Phase { alpha, .. } = effect {
                alpha
            } else {
                0.
            },
            discharge: f32::from(matches!(effect, Effect::Discharge)),
            magic_blur: u32::from(magic_blur),
            arc: if let Effect::Arc { alpha, screen } = effect {
                vec2(alpha, f32::from(screen))
            } else {
                Vec2::ZERO
            },
            apparition: if let Effect::Form(alpha) = effect {
                let tint = sprite.color.to_linear();
                vec4(tint.red, tint.green, tint.blue, alpha)
            } else {
                Vec4::ZERO
            },
            emergence: if let Effect::Arrival(t) = effect {
                t
            } else {
                0.
            },
        };
        let mut pose = *transform;
        // Hover and equipped-item glows go behind the sprite. Keep the
        // color-changing grab and defeat overlays above their target.
        let behind = levitation > 0. || aura.emergence > 0.;
        let z = pose.translation.z;
        pose.translation.z = if behind { z.next_down() } else { z.next_up() };
        pose.scale = (size + border * 2.).extend(1.);
        Some((aura, pose))
    }
}

type GlowOverlay = (
    Entity,
    Option<&'static ViewOf>,
    &'static Layer,
    &'static MeshMaterial2d<Aura>,
    &'static mut Transform,
    &'static mut Visibility,
);

#[test]
fn grab_keeps_the_elite_color_when_two_creatures_share_an_atlas() {
    use super::screen::FlashSprites;
    use bevy::ecs::system::RunSystemOnce;

    let mut world = World::new();
    let mut images = Assets::<Image>::default();
    let atlas = images.add(Image::default());
    let mut materials = Assets::<FlashBlend>::default();
    let flash = FlashSprites::new(&mut materials);
    world.insert_resource(images);
    world.insert_resource(materials);
    let normal = world.spawn_empty().id();
    let elite = world.spawn_empty().id();
    let sprite = Sprite::from_image(atlas);
    world.spawn((Picture(normal), sprite.clone()));
    world.spawn((
        Picture(elite),
        sprite,
        SpriteMaterial(flash.elite[1].clone()),
    ));

    world
        .run_system_once(move |sources: Sources| {
            let grab = |unit| sources.grab(unit).unwrap().0;
            assert_eq!(grab(normal).elite_offset, Vec3::ZERO);
            assert_eq!(grab(elite).elite_offset, vec3(0., 32., 64.) / 255.);
        })
        .unwrap();
}

fn follow(
    mut commands: Commands,
    story: Res<StoryState>,
    players: Query<(
        &AvatarView,
        &Focus,
        &crate::motor::Player,
        Option<&crate::creature::Senses>,
        &crate::play::Vitals,
        Option<&EnemyLift>,
        &super::PlayerId,
    )>,
    sources: Sources,
    mut materials: ResMut<Assets<Aura>>,
    mut overlays: Query<GlowOverlay, Without<Sprite>>,
) {
    for (entity, view, layer, handle, mut transform, mut visibility) in &mut overlays {
        let mut caster = view.map(|owner| players.get(owner.0).unwrap());
        let effect = match layer {
            Layer::Actor => {
                let (avatar, _, player, _, stats, lifted, &id) = caster.unwrap();
                let shielded = stats.effects.iter().any(|active| active.id == "bloodinv");
                let strength = if shielded { 1. } else { player.magic_glow };
                sources
                    .actor_glow(
                        avatar.body,
                        story.for_actor(id),
                        stats.downed,
                        strength,
                        lifted,
                    )
                    .map(|(mut aura, pose)| {
                        aura.blood_shield = f32::from(shielded);
                        (aura, pose)
                    })
            }
            Layer::Carried => caster
                .unwrap()
                .1
                .carried
                .and_then(|entity| sources.grab(entity)),
            Layer::EnemyLift(part) => {
                if let Ok((view, source, visible)) = sources.props.get(*part)
                    && let Ok(lift) = sources.lifted.get(view.source)
                {
                    if *visible == Visibility::Hidden {
                        None
                    } else {
                        sources.glow(source, Effect::EnemyLift(lift.color()))
                    }
                } else {
                    commands.entity(entity).despawn();
                    continue;
                }
            }
            Layer::Equipped => sources.equipped(caster.unwrap().0.weapon),
            Layer::Form(part) => {
                let Ok((shape, source)) = sources.forms.get(*part) else {
                    commands.entity(entity).despawn();
                    continue;
                };
                let filter = match *shape {
                    PictureFilter::Material
                    | PictureFilter::Shadow(0.)
                    | PictureFilter::Phase { alpha: 0., .. }
                    | PictureFilter::Ghost(0.) => None,
                    PictureFilter::Grab(owner) => {
                        caster = players.get(owner).ok();
                        Some(Effect::Grab)
                    }
                    PictureFilter::Weapon(color) => {
                        Some(Effect::EnemyLift(color.map(|v| f32::from(v) / 255.)))
                    }
                    PictureFilter::Phase { color, alpha } => Some(Effect::Phase { color, alpha }),
                    PictureFilter::Shadow(alpha) => Some(Effect::Form(-alpha)),
                    PictureFilter::Ghost(alpha) => Some(Effect::Form(alpha)),
                    PictureFilter::Dissolve {
                        glow,
                        transform,
                        intensity,
                        seed,
                    } => Some(Effect::Dissolve(glow, transform, intensity, seed)),
                    PictureFilter::Discharge => source.sprite.rect.map(|_| Effect::Discharge),
                    PictureFilter::Arc { alpha, screen } => Some(Effect::Arc { alpha, screen }),
                };
                filter.and_then(|effect| sources.glow(source, effect))
            }
            Layer::Arrival(part) => {
                let Ok((source, visible)) = sources.arrivals.get(*part) else {
                    commands.entity(entity).despawn();
                    continue;
                };
                if visible == Some(&Visibility::Hidden) {
                    None
                } else {
                    let fade = 1. - source.sprite.color.alpha();
                    sources.glow(source, Effect::Arrival(fade))
                }
            }
        };
        let Some((mut aura, pose)) = effect else {
            if *visibility != Visibility::Hidden {
                *visibility = Visibility::Hidden;
                *materials.get_mut(&handle.0).unwrap() = Aura::default();
            }
            continue;
        };
        if let Some((_, _, _, senses, stats, lifted, _)) = caster
            && aura.death.x <= 0.
        {
            // An alicorn's hold has the caster's colour even on the player.
            if !matches!(layer, Layer::Actor) || lifted.is_none() {
                let magic = stats.appearance.colors[4];
                let [_, r, g, b] = magic.to_be_bytes();
                aura.magic_color = Color::srgb_u8(r, g, b).to_linear().to_vec3();
                aura.grab_scale =
                    Vec3::ONE + Vec3::from(crate::room::Appearance::multipliers(magic)) * 0.5;
            }
            if senses.is_some_and(crate::creature::Senses::cloaked) {
                aura.magic_gain = super::CLOAK_OPACITY;
            }
        }
        if materials.get(&handle.0) != Some(&aura) {
            *materials.get_mut(&handle.0).unwrap() = aura;
        }
        transform.set_if_neq(pose);
        visibility.set_if_neq(Visibility::Inherited);
    }
}
