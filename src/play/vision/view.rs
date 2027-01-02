//! Grafon.visLight occupies a world layer between the water and indicators.
//! A single sample per grid vertex keeps the upload independent of resolution.
use super::Vision;
use crate::{
    client::{PlayerView, ViewOf},
    play::Vitals,
    room::Room,
};
use bevy::{
    asset::{AssetPath, RenderAssetUsages, embedded_asset, embedded_path},
    image::ImageSampler,
    mesh::MeshVertexBufferLayoutRef,
    prelude::*,
    render::render_resource::{
        AsBindGroup, BlendComponent, BlendFactor, BlendOperation, BlendState, Extent3d,
        RenderPipelineDescriptor, SpecializedMeshPipelineError, TextureDimension, TextureFormat,
    },
    shader::ShaderRef,
    sprite_render::{AlphaMode2d, Material2d, Material2dKey, Material2dPipeline, Material2dPlugin},
};

pub(crate) struct ExplorationView;

pub(crate) fn material(app: &mut App) {
    embedded_asset!(app, "visibility.wgsl");
    app.add_plugins(Material2dPlugin::<Shade>::default());
}
impl Plugin for ExplorationView {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, (setup, upload).chain());
    }
}

#[derive(Asset, TypePath, AsBindGroup, Clone)]
pub(crate) struct Shade {
    #[texture(0)]
    #[sampler(1)]
    map: Handle<Image>,
    #[uniform(2)]
    red: f32,
}

impl Material2d for Shade {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path(
            AssetPath::from_path_buf(embedded_path!("visibility.wgsl")).with_source("embedded"),
        )
    }

    fn alpha_mode(&self) -> AlphaMode2d {
        AlphaMode2d::Blend
    }

    fn specialize(
        _: &Material2dPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        _: Material2dKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // Grafon multiplies the scene by a per-channel transmission.
        // The mask and number of samples are unchanged in infrared mode.
        crate::client::set_blend(
            descriptor,
            BlendState {
                color: BlendComponent {
                    src_factor: BlendFactor::Dst,
                    dst_factor: BlendFactor::Zero,
                    operation: BlendOperation::Add,
                },
                alpha: BlendComponent {
                    src_factor: BlendFactor::Zero,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
            },
        );
        Ok(())
    }
}

#[derive(Component)]
struct Mask {
    texture: Handle<Image>,
    uploaded: Option<(Entity, u64)>,
}

fn setup(
    mut commands: Commands,
    cameras: Query<Entity, Added<Camera2d>>,
    room: Res<Room>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<Shade>>,
) {
    for camera in &cameras {
        // Grafon scales each texel to a tile and offsets the upper left by
        // (-1/2, -3/2). Its extra rows and columns stay black on every visit.
        let size = vec2(room.columns as f32, room.rows as f32);
        let width = room.columns as u32 + 1;
        let height = room.rows as u32 + 3;
        let mut image = Image::new_fill(
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[0],
            TextureFormat::R8Unorm,
            RenderAssetUsages::default(),
        );
        image.sampler = ImageSampler::linear();
        let texture = images.add(image);
        commands.spawn((
            ViewOf(camera),
            Mesh2d(meshes.add(Rectangle::new(width as f32, height as f32))),
            MeshMaterial2d(materials.add(Shade {
                map: texture.clone(),
                red: 0.,
            })),
            Transform::from_translation((size * 0.5).extend(crate::client::SIGHT_Z)),
            Mask {
                texture,
                uploaded: None,
            },
        ));
    }
}

fn upload(
    players: Query<(&Vision, &Vitals)>,
    full: Option<Res<crate::play::debug::FullVision>>,
    room: Res<Room>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<Shade>>,
    targets: Query<&PlayerView>,
    mut masks: Query<(&ViewOf, &mut Mask, &mut Visibility, &MeshMaterial2d<Shade>)>,
) {
    for (camera, mut mask, mut visibility, material) in &mut masks {
        let view = targets.get(camera.0).unwrap();
        let owner = view.owner;
        let Ok((vision, stats)) = players.get(owner) else {
            visibility.set_if_neq(Visibility::Hidden);
            continue;
        };
        let red = if stats.bonuses.value("infravis", 0.) > 0. {
            100. / 255.
        } else {
            0.
        };
        if materials
            .get(&material.0)
            .is_some_and(|shade| shade.red != red)
        {
            materials.get_mut(&material.0).unwrap().red = red;
        }
        if room.sight.clear
            || view.seat == crate::play::PlayerId::HOST && full.as_ref().is_some_and(|f| f.0)
        {
            visibility.set_if_neq(Visibility::Hidden);
            continue;
        }
        visibility.set_if_neq(Visibility::Inherited);
        let revision = (owner, vision.generation);
        if mask.uploaded == Some(revision) {
            continue;
        }
        mask.uploaded = Some(revision);
        let mut image = images.get_mut(&mask.texture).expect("live exploration map");
        let stride = image.width() as usize;
        let pixels = image.data.as_mut().expect("CPU visibility samples");
        let columns = vision.size.x as usize;
        for (j, row) in vision.visible().chunks_exact(columns).enumerate().skip(1) {
            let offset = (j + 1) * stride;
            for (i, sample) in row.iter().enumerate().skip(1) {
                pixels[offset + i] = 255 - ((1. - sample.level) * 255.).floor() as u8;
            }
        }
    }
}

#[test]
fn opposite_players_upload_independent_exploration_masks() {
    use crate::play::PlayerId;
    use bevy::ecs::system::RunSystemOnce;
    let mut world = World::new();
    // VisibilityPlugin normally supplies this requirement to Mesh2d.
    world.register_required_components::<Mesh2d, Visibility>();
    world.init_resource::<Assets<Mesh>>();
    world.init_resource::<Assets<Shade>>();
    world.init_resource::<Assets<Image>>();
    let room = Room::test_grid(48, 25);
    let [left, right] = [(PlayerId::HOST, 4.), (PlayerId(1), 44.)].map(|(id, x)| {
        let mut vision = Vision::default();
        vision.enter(&room, [0; 3], &crate::motor::Player::new(vec2(x, 4.)));
        world.spawn((id, vision, Vitals::new(default()))).id()
    });
    let guest = world
        .spawn((
            Camera2d,
            PlayerView {
                seat: PlayerId(1),
                operator: right,
                owner: right,
            },
        ))
        .id();
    world.insert_resource(room);
    world.run_system_once(setup).unwrap();
    let mut masks = world.query::<&Mask>();
    // The two actors have the same vision generation when spectating starts.
    for target in [right, left, right] {
        world.get_mut::<PlayerView>(guest).unwrap().owner = target;
        world.run_system_once(upload).unwrap();
        let mask = masks.single(&world).unwrap();
        let image = world
            .resource::<Assets<Image>>()
            .get(&mask.texture)
            .unwrap();
        let rows = image
            .data
            .as_ref()
            .unwrap()
            .chunks_exact(image.width() as usize);
        let lit = |x: usize| rows.clone().any(|row| row[x] == 255);
        let follows_host = target == left;
        assert_eq!((lit(4), lit(44)), (follows_host, !follows_host));
    }
}
