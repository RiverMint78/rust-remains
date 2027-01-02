//! Index animation tracks once. Every pose is in source pixels relative to the feet.
//! The same cached image serves the body and the glow pass.
pub(crate) use super::scene::PoseSample;
use super::{
    Artwork, gpu,
    scene::{ActorStyle, Library},
};
use crate::room::{Appearance, Clip, TILE};
use bevy::prelude::*;
use hashlink::LinkedHashMap;
use serde::{
    Deserialize,
    de::value::{Error, StrDeserializer},
};
use std::collections::BTreeMap;
use vello::kurbo::Affine;

type Track = Vec<u32>;

#[derive(Default, Resource)]
pub(crate) struct Motion {
    body: BTreeMap<(Clip, bool, u8), Track>,
    horn: BTreeMap<Clip, Track>,
    pub(crate) portrait: u32,
    pub(crate) pip_portrait: u32,
    pub(crate) new_portrait: u32,
    pub(crate) load_portrait: u32,
    pub(crate) editor_portrait: u32,
    pub(crate) info_y: f32,
    pub(crate) rat: u32,
}

fn clip(name: &str) -> Result<Clip, String> {
    Clip::deserialize(StrDeserializer::<Error>::new(name)).map_err(|e| e.to_string())
}

// Death and recovery author the eyes on their timelines. UnitPlayer.animate
// also skips its independent blink while taking, holding or leaving cover.
fn eye_tracks(clip: Clip) -> u8 {
    use Clip::*;
    match clip {
        Die | Res | CoverRecess | CoverEdge | CoverCenter => 1,
        _ => 3,
    }
}

impl Motion {
    pub(crate) fn cast_origins(
        &self,
        library: &Library,
    ) -> Result<crate::play::CastOrigins, String> {
        let pivot = super::scene::HORN_PIVOT;
        let tip = vello::kurbo::Point::new(-54.5, -64.1);
        let mut origins = std::collections::BTreeMap::new();
        for (&clip, nodes) in &self.horn {
            let mut track = Vec::with_capacity(nodes.len());
            for &node in nodes {
                let placement = library
                    .placement(node)
                    .ok_or_else(|| format!("missing horn placement for {clip:?}"))?;
                // Retain the animation's nonuniform scale and shear when the face turns.
                let o = placement * pivot;
                let x = placement * tip - o;
                let y = placement
                    * (pivot + vello::kurbo::Vec2::new(pivot.y - tip.y, tip.x - pivot.x))
                    - o;
                track.push([
                    vec2(o.x as f32, -o.y as f32) / TILE,
                    vec2(x.x as f32, -x.y as f32) / TILE,
                    vec2(y.x as f32, -y.y as f32) / TILE,
                ]);
            }
            origins.insert(clip, track);
        }
        Ok(origins.into())
    }

    pub(crate) fn index(library: &Library) -> Result<Self, String> {
        let root = |key: &str| {
            library
                .roots
                .get(key)
                .copied()
                .ok_or_else(|| format!("missing vector root {key}"))
        };
        let pip_portrait = root("portrait/pip")?;
        let register = library
            .placement(pip_portrait)
            .ok_or("missing portrait registration")?;
        let mut result = Self {
            portrait: root("portrait")?,
            pip_portrait,
            new_portrait: root("portrait/dialNew")?,
            load_portrait: root("portrait/dialLoad")?,
            editor_portrait: root("portrait/dialVid")?,
            // PipPage.setIco places info 25 below the hooves, with a 2px text gutter.
            info_y: register.as_coeffs()[5] as f32 + 25. - 2.,
            rat: root("form/rat")?,
            ..default()
        };
        for (key, &id) in &library.roots {
            let mut parts = key.split('/');
            let bad = || format!("invalid animation key {key}");
            let mut next = || parts.next().ok_or_else(bad);
            let (track, frame) = match next()? {
                "actor" => {
                    let clip = clip(next()?)?;
                    let left = match next()? {
                        "0" => false,
                        "1" => true,
                        _ => return Err(bad()),
                    };
                    let frame = next()?;
                    let eye = next()?.parse().map_err(|_| bad())?;
                    (result.body.entry((clip, left, eye)).or_default(), frame)
                }
                "horn" => (result.horn.entry(clip(next()?)?).or_default(), next()?),
                _ => continue,
            };
            let frame = frame.parse::<u16>().map_err(|_| bad())? as usize;
            if frame == 0 || parts.next().is_some() {
                return Err(bad());
            }
            if frame > track.len() {
                track.resize(frame, u32::MAX);
            }
            if track[frame - 1] != u32::MAX {
                return Err(bad());
            }
            track[frame - 1] = id;
        }
        use Clip::*;
        for clip in [
            Idle,
            Crouch,
            Walk,
            Trot,
            Run,
            Crawl,
            Jump,
            Fall,
            Climb,
            Punch,
            CrouchPunch,
            Kick,
            Land,
            CrouchIn,
            CrouchOut,
            CrouchLand,
            TrotUp,
            TrotDown,
            Roll,
            Swim,
            Balance,
            FreeOne,
            FreeTwo,
            FreeThree,
            Die,
            Res,
            Levitate,
            CoverRecess,
            CoverEdge,
            CoverCenter,
        ] {
            let horn = result
                .horn
                .get(&clip)
                .filter(|v| !v.contains(&u32::MAX))
                .ok_or_else(|| format!("missing horn track {clip:?}"))?;
            for left in [false, true] {
                for eye in 1..=eye_tracks(clip) {
                    if result
                        .body
                        .get(&(clip, left, eye))
                        .is_none_or(|v| v.len() != horn.len() || v.contains(&u32::MAX))
                    {
                        return Err(format!("incomplete {clip:?} track, left={left} eye={eye}"));
                    }
                }
            }
        }
        Ok(result)
    }

    pub(crate) fn tracks(&self, clip: Clip, left: bool, eye: u8) -> (&[u32], &[u32]) {
        let eye = eye.min(eye_tracks(clip));
        (&self.body[&(clip, left, eye)], &self.horn[&clip])
    }
}

pub(crate) struct Frame {
    pub image: Handle<Image>,
    pub size: Vec2,
    pub offset: Vec2,
    bytes: usize,
}

#[test]
#[ignore = "uses the compiled vector library"]
fn portrait_filters_and_magic_follow_the_host_dialog() {
    let bytes = std::fs::read(
        std::path::Path::new(crate::content::TEST_ROOT)
            .with_file_name("reference")
            .join("vector.bin"),
    )
    .unwrap();
    let library = Library::decode(&bytes).unwrap();
    let motion = Motion::index(&library).unwrap();
    for (node, blur, magic) in [
        (motion.new_portrait, 4., true),
        (motion.editor_portrait, 0., true),
        (motion.load_portrait, 3., false),
        (motion.pip_portrait, 3., false),
    ] {
        let scale = library.placement(node).unwrap().as_coeffs()[0] as f32;
        let fx = library.glows.get(&node);
        assert_eq!(fx.map_or(0., |glow| glow.blur / scale), blur);
        let draw = |color| {
            let mut style = ActorStyle::default();
            style.appearance.colors[4] = color;
            let mut scene = vello::Scene::new();
            library.draw_styled(&mut scene, node, Affine::IDENTITY, &style);
            let encoding = scene.encoding();
            (
                encoding.draw_data.clone(),
                encoding.resources.color_stops.clone(),
            )
        };
        assert_eq!(draw(0xff0000) != draw(0x00ff00), magic, "node {node}");
    }
}

#[derive(Default)]
struct Cache {
    frames: LinkedHashMap<(PoseSample, u32, ActorStyle), Frame>,
    bytes: usize,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Frames<'w, 's, const MIB: usize = 64> {
    art: Res<'w, Artwork>,
    images: Res<'w, Assets<Image>>,
    commands: Commands<'w, 's>,
    cache: Local<'s, Cache>,
}

impl<const MIB: usize> Frames<'_, '_, MIB> {
    pub(crate) fn cycle(
        &mut self,
        track: &[u32],
        index: usize,
        phase: f32,
        density: u32,
    ) -> &Frame {
        self.pair(
            track[index % track.len()],
            track[(index + 1) % track.len()],
            phase,
            density,
        )
    }

    pub(crate) fn pair(&mut self, a: u32, b: u32, phase: f32, density: u32) -> &Frame {
        let sample = self.art.cycle_sample(a, b, phase);
        self.animated(sample, density, ActorStyle::default())
    }

    /// Release a finished sequence or a dismissed editor. Any sprite
    /// still on screen retains its own handle until it is replaced.
    pub(crate) fn clear(&mut self) {
        if !self.cache.frames.is_empty() {
            *self.cache = Cache::default();
        }
    }

    pub(crate) fn frame(&mut self, node: u32, density: u32) -> &Frame {
        self.styled(node, density, ActorStyle::default())
    }

    pub(crate) fn outfit(&self, name: Option<&str>) -> u8 {
        self.art.library.outfit(name)
    }

    pub(crate) fn preview(
        &mut self,
        node: u32,
        appearance: Appearance,
        outfit: Option<&str>,
        density: f32,
    ) -> (Handle<Image>, Rect) {
        let frame = self.styled(
            node,
            density.ceil().clamp(1., 8.) as u32,
            ActorStyle {
                appearance,
                outfit: self.outfit(outfit),
                ..Default::default()
            },
        );
        let center = frame.offset * vec2(1., -1.) * TILE;
        (
            frame.image.clone(),
            Rect::from_center_size(center, frame.size * TILE),
        )
    }

    pub(crate) fn styled(&mut self, node: u32, density: u32, style: ActorStyle) -> &Frame {
        self.animated(node.into(), density, style)
    }

    pub(crate) fn animated(
        &mut self,
        sample: PoseSample,
        density: u32,
        style: ActorStyle,
    ) -> &Frame {
        let Self {
            art,
            images,
            commands,
            cache,
        } = self;
        let cache: &mut Cache = cache;
        let key = (sample, density, style);
        if cache.frames.to_back(&key).is_none() {
            let scale = density as f64;
            let pose = art.library.pose(sample);
            let bounds = pose
                .bounds(&art.library, Affine::scale(scale), &style)
                .unwrap_or_default()
                .expand();
            // Retain the whole outer glow plus a transparent texel for filtering.
            let pad = 1 + art
                .library
                .glows
                .get(&pose.root)
                .map_or(0, |fx| (f64::from(fx.blur) * scale * 0.5).ceil() as u32);
            let left = bounds.x0 - f64::from(pad);
            let top = bounds.y0 - f64::from(pad);
            let w = bounds.width() as u32 + pad * 2;
            let h = bounds.height() as u32 + pad * 2;
            let bytes = w as usize * h as usize * 4;
            while cache.bytes + bytes > MIB * 1024 * 1024 && !cache.frames.is_empty() {
                let (_, oldest) = cache.frames.pop_front().unwrap();
                cache.bytes -= oldest.bytes;
            }
            // Queue only the miss. Warm frames share read access to Assets
            // with the rest of presentation, even during animation.
            let image = images.reserve_handle();
            let id = image.id();
            commands.queue(move |world: &mut World| {
                let mut target = gpu::target([w, h]);
                target.texture_descriptor.usage |= vello::wgpu::TextureUsages::COPY_DST;
                world
                    .resource_mut::<Assets<Image>>()
                    .insert(id, target)
                    .expect("reserved pose image");
            });
            art.requests.styled(
                &image,
                pose,
                UVec2::new(w, h),
                Affine::translate((-left, -top)) * Affine::scale(scale),
                style,
            );
            let units = TILE * density as f32;
            let size = vec2(w as f32, h as f32) / units;
            let offset = (vec2(left as f32, top as f32) / units + size * 0.5) * vec2(1., -1.);
            cache.frames.insert(
                key,
                Frame {
                    image,
                    size,
                    offset,
                    bytes,
                },
            );
            cache.bytes += bytes;
        }
        // A hit and a new insertion both leave the requested pose last.
        cache.frames.back().unwrap().1
    }
}
