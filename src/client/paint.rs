//! Reusable spray cans. Paint belongs to the current backdrop, never to a save.
use crate::{
    catalog::Catalog,
    input::{Action, Controls},
    inventory::Inventory,
    motor::Player,
    pip_data::PipData,
    play::{InteractStep, PlayerId, Pointer, Terrain, Vitals},
    room::{REFERENCE_HZ, Room, TILE},
    vector::Artwork,
};
use bevy::{
    asset::RenderAssetUsages,
    camera::visibility::NoFrustumCulling,
    ecs::system::SystemParam,
    mesh::{PrimitiveTopology, VertexAttributeValues},
    prelude::*,
    sprite_render::AlphaMode2d,
};

pub(super) struct PaintPlugin;
impl Plugin for PaintPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            FixedUpdate,
            spray.after(InteractStep).before(crate::play::AttackStep),
        );
    }
}

// The can's transform is the fixed-step brush position. Keep it out of
// ViewParts, which offsets avatar sprites by the predicted pose every frame.
#[derive(Component)]
#[relationship(relationship_target = SprayCan)]
pub(super) struct CanOf(Entity);

#[derive(Component)]
#[relationship_target(relationship = CanOf, linked_spawn)]
pub(super) struct SprayCan(Entity);

#[derive(Component)]
struct Can {
    rgb: u32,
    batch: Option<Batch>,
}

#[derive(Component)]
struct Marks;

// Bound the amount of vertex data re-uploaded per tick. Finished batches
// stay immutable, even if the same color is used again later in the room.
const CAPACITY: usize = 256;
struct Batch {
    aerosol: bool,
    mesh: Handle<Mesh>,
    half: Vec2,
    count: usize,
}

#[derive(SystemParam)]
struct Supplies<'w, 's> {
    art: Res<'w, Artwork>,
    meshes: ResMut<'w, Assets<Mesh>>,
    materials: ResMut<'w, Assets<ColorMaterial>>,
    commands: Commands<'w, 's>,
}

impl Supplies<'_, '_> {
    fn start(&mut self, rgb: u32, aerosol: bool, layer: usize) -> Batch {
        let key = if aerosol {
            "paint/paintaero"
        } else {
            "paint/paintbrush"
        };
        let [_, r, g, b] = rgb.to_be_bytes();
        let material = self.materials.add(ColorMaterial {
            texture: Some(self.art.load(key)),
            color: Color::srgb_u8(r, g, b),
            alpha_mode: AlphaMode2d::Blend,
            ..default()
        });
        let mesh = self.meshes.add(
            Mesh::new(
                PrimitiveTopology::TriangleList,
                RenderAssetUsages::default(),
            )
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, Vec::<[f32; 3]>::new())
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, Vec::<[f32; 2]>::new()),
        );
        self.commands.spawn((
            Marks,
            Terrain,
            Mesh2d(mesh.clone()),
            MeshMaterial2d(material),
            NoFrustumCulling,
            Transform::from_xyz(0., 0., super::ordered_layer(0.125, layer)),
        ));
        Batch {
            aerosol,
            mesh,
            half: self.art.canvas_size(key).expect("compiled paint mask") / (4. * TILE),
            count: 0,
        }
    }

    fn line(&mut self, can: &mut Can, aerosol: bool, from: Vec2, to: Vec2, next: &mut usize) {
        // Grafon.paint samples integer source pixels, at most three apart.
        // A stationary cursor must not continually darken a translucent spray.
        let from = (from * TILE).round();
        let to = (to * TILE).round();
        let steps = (from.distance(to) / 3.).ceil() as usize;
        if steps == 0 {
            return;
        }
        if can
            .batch
            .as_ref()
            .is_none_or(|b| b.aerosol != aerosol || b.count + steps > CAPACITY)
        {
            can.batch = Some(self.start(can.rgb, aerosol, *next));
            *next += 1;
        }
        let batch = can.batch.as_mut().unwrap();
        let mut mesh = self.meshes.get_mut(&batch.mesh).unwrap();
        let Some(VertexAttributeValues::Float32x3(points)) =
            mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
        else {
            unreachable!();
        };
        let Vec2 { x, y } = batch.half;
        for i in 1..=steps {
            let p = from.lerp(to, i as f32 / steps as f32) / TILE;
            let (l, r, b, t) = (p.x - x, p.x + x, p.y - y, p.y + y);
            points.extend([
                [l, b, 0.],
                [r, b, 0.],
                [r, t, 0.],
                [l, b, 0.],
                [r, t, 0.],
                [l, t, 0.],
            ]);
        }
        let Some(VertexAttributeValues::Float32x2(uvs)) = mesh.attribute_mut(Mesh::ATTRIBUTE_UV_0)
        else {
            unreachable!();
        };
        for _ in 0..steps {
            uvs.extend([[0., 1.], [1., 1.], [1., 0.], [0., 1.], [1., 0.], [0., 0.]]);
        }
        batch.count += steps;
    }
}

fn spray(
    mut supplies: Supplies,
    players: Query<(
        Entity,
        &PlayerId,
        &Player,
        &Inventory,
        &Vitals,
        &Controls,
        &Pointer,
        Option<&SprayCan>,
    )>,
    mut cans: Query<(&mut Can, &mut Sprite, &mut Transform)>,
    marks: Query<(), With<Marks>>,
    (catalog, pip, room): (Res<Catalog>, Res<PipData>, Res<Room>),
    story: Res<crate::story::StoryState>,
    time: Res<Time>,
) {
    // Commands are deferred. Two new batches in one tick need distinct layers.
    let mut next = marks.iter().len();
    let frames = time.delta_secs() * REFERENCE_HZ;
    for (owner, &id, actor, bag, stats, input, pointer, held) in &players {
        let active = bag
            .active_paint()
            .filter(|_| stats.active() && stats.can_attack())
            .and_then(|item| pip.entry(catalog.get(item)).paint);
        let Some(rgb) = active else {
            if let Some(can) = held {
                supplies.commands.entity(can.0).despawn();
            }
            continue;
        };
        let origin = actor.feet
            + vec2(
                40. * f32::from(actor.facing) / TILE,
                actor.height(&room) * 0.7,
            );
        let Some(held) = held else {
            let image = supplies.art.load("paint/can/1");
            let layer = super::player_layer(super::WEAPON_Z, id);
            supplies.commands.spawn((
                Terrain,
                CanOf(owner),
                Can { rgb, batch: None },
                Sprite::from_image(image),
                Transform::from_translation(origin.extend(layer))
                    .with_scale(Vec3::splat(0.5 / TILE)),
            ));
            continue;
        };
        let (mut can, mut sprite, mut transform) = cans.get_mut(held.0).unwrap();
        if can.rgb != rgb {
            can.rgb = rgb;
            can.batch = None;
        }
        sprite.flip_x = actor.facing < 0;
        let from = transform.translation.truncate();
        let target = origin + (pointer.0.unwrap_or(origin) - origin).clamp_length_max(600. / TILE);
        let to = from
            + ((target - from) * (1. - 0.5_f32.powf(frames))).clamp_length_max(20. * frames / TILE);
        transform.translation = to.extend(transform.translation.z);
        if pointer.0.is_some()
            && input.active(Action::Attack)
            && !story
                .for_actor(id)
                .is_some_and(crate::story::StoryState::input_blocked)
        {
            supplies.line(&mut can, input.held(Action::Run), from, to, &mut next);
        }
    }
}
