//! Keep art for the previous room and the most likely next exit.
//! The simulation scheduler owns room activity independently.
use super::*;
use crate::{
    creature::{
        CreatureData,
        view::{Bodies, BodyArt, Picture},
    },
    play::{Entering, Terrain},
};
use bevy::{asset::LoadState, ecs::system::SystemParam};
use std::collections::{HashMap, HashSet};

type Root = (ArtKey, Handle<RoomImages>);
type Sheets = HashMap<AssetId<Image>, Handle<Image>>;

struct Prediction {
    root: Root,
    // Hand these off to the incoming sprites on entry.
    sheets: Vec<Handle<Image>>,
}

#[derive(Default)]
pub(super) struct Recent {
    previous: Option<Root>,
    ahead: Option<Prediction>,
    sheets: Sheets,
    attached: Vec<Handle<Image>>,
}

impl RoomArt {
    fn cached(&self, room: &Room) -> Option<&Handle<RoomImages>> {
        if self.artwork.matches(room) {
            return Some(&self.active);
        }
        self.recent
            .previous
            .iter()
            .chain(self.recent.ahead.iter().map(|p| &p.root))
            .find_map(|(key, handle)| key.matches(room).then_some(handle))
    }
}

#[derive(SystemParam)]
pub(super) struct Preload<'w> {
    art: ResMut<'w, RoomArt>,
    server: Res<'w, AssetServer>,
    media: Res<'w, crate::content::Media>,
    artwork: Res<'w, Artwork>,
    species: Res<'w, CreatureData>,
    bodies: ResMut<'w, Bodies>,
}

// Keep the set local to a single prediction. Repeated furniture, including
// its shadow, should only request the sheet that will appear on entry.
fn entry_sheets(room: &Room, graphics: &Pack) -> HashSet<String> {
    let mut names = HashSet::new();
    for obj in room.objects.iter().filter(|o| o.spawns_entity()) {
        if !matches!(prop_art(obj), PropArt::Sheets) {
            continue;
        }
        let state = obj.prop_frame(
            "closed",
            Some("open"),
            Some("active"),
            (obj.kind == Kind::Door).then_some("die"),
        );
        for shadow in prop_layers(obj) {
            let mut name = prop_path(obj, shadow, state);
            if state != "closed" && !graphics.contains(&format!("{name}.rgba")) {
                name = prop_path(obj, shadow, "closed");
            }
            names.insert(name);
        }
    }
    names
}

fn sheet_budget(room: &Room) -> u64 {
    (room.columns * room.rows * 3) as u64 * TILE as u64 * TILE as u64
}

impl Preload<'_> {
    fn room(&mut self, room: &Room, sky: Option<&crate::room::SkyLayer>) {
        if self.art.cached(room).is_some() {
            if self
                .art
                .recent
                .ahead
                .as_ref()
                .is_some_and(|p| !p.root.0.matches(room))
            {
                self.art.recent.ahead = None;
            }
            return;
        }
        let key = ArtKey::new(room);
        let handle = key.load(&self.server, self.art.alternate_mural);
        let graphics = &self.media.graphics;
        let mut sheets: Vec<_> = entry_sheets(room, graphics)
            .into_iter()
            .filter(|name| graphics.ready_or_prefetch(&format!("{name}.rgba")))
            .map(|name| self.artwork.load(name))
            .collect();

        // Give large enemy sheets the same pixel allowance as a return trip.
        // Choose in authored order, not hash order, and count each species once.
        let mut budget = sheet_budget(room);
        let mut seen = HashSet::new();
        for obj in &room.objects {
            if obj.kind != Kind::Creature || !obj.spawns_entity() || !seen.insert(&obj.id) {
                continue;
            }
            let id = &obj.id;
            if let BodyArt::Bitmap { pixels } =
                self.bodies
                    .get(&self.artwork, id, &self.species.entries[id])
                && graphics.ready_or_prefetch(&format!("creatures/{id}.rgba"))
                && *pixels <= budget
            {
                budget -= *pixels;
                sheets.push(self.artwork.load(format!("creatures/{id}")));
            }
        }
        if STREAMED && let Some(sky) = sky {
            graphics.ready_or_prefetch(&format!("skies/{}.rgba", sky.image));
        }
        self.art.recent.ahead = Some(Prediction {
            root: (key, handle),
            sheets,
        });
    }
}

pub(super) fn prepare_land(room: Res<Room>, journey: Res<Journey>, mut preload: Preload) {
    preload.room(&room, journey.land.region.skies.get(&journey.scene.at));
}

// Room entities, including carried weapons, can disappear in FixedUpdate,
// before the outgoing views are sampled. Take their sheets once after entry.
// They compete for the same pixel budget as the other sprites on exit.
pub(super) fn remember_attachments(
    title: Option<Res<title::Title>>,
    mut art: ResMut<RoomArt>,
    sprites: Query<&Sprite, Or<(With<Prop>, With<ChildOf>, With<Terrain>)>>,
) {
    if title.is_some() {
        art.recent = Recent::default();
        return;
    }
    // Some residents spawn on the update after the room switches. Keep the
    // predicted handles through that gap. Visit drains them on departure.
    let attached = &mut art.recent.attached;
    for sprite in &sprites {
        if sprite.image.path().is_some_and(|p| {
            ["room", "held", "creatures"]
                .iter()
                .any(|dir| p.path().starts_with(dir))
        }) {
            attached.push(sprite.image.clone());
        }
    }
}

type RoomSprite = Or<(With<View>, With<Picture>)>;

#[derive(SystemParam)]
pub(super) struct Visit<'w, 's> {
    journey: Res<'w, Journey>,
    sky: Query<'w, 's, (&'static camera::Sky, &'static Sprite)>,
    sprites: Query<'w, 's, (&'static Sprite, Option<&'static PropImages>), RoomSprite>,
    images: Res<'w, Assets<Image>>,
}

impl Visit<'_, '_> {
    pub(super) fn enter(
        &self,
        art: &mut RoomArt,
        room: &Room,
        server: &AssetServer,
        loaded: Option<crate::play::save::Loaded>,
    ) {
        let key = ArtKey::new(room);
        let new_session =
            art.artwork.template.is_empty() || loaded == Some(crate::play::save::Loaded::Campaign);
        if new_session {
            art.alternate_mural = fastrand::bool();
        }
        // A committed land can already have an in-flight root. Keep that
        // handle across the reset, never any of the outgoing attachments.
        let active = art
            .cached(room)
            .filter(|_| !new_session || key.template != Room::STOREROOM)
            .cloned()
            .unwrap_or_else(|| key.load(server, art.alternate_mural));
        let recent = &mut art.recent;
        let ahead = recent.ahead.take();
        if loaded.is_some() {
            *recent = Recent::default();
        } else if !art.artwork.template.is_empty() {
            if active != art.active {
                recent.previous = Some((
                    std::mem::take(&mut art.artwork),
                    std::mem::take(&mut art.active),
                ));
            }
            self.remember_sheets(recent, room);
        }
        if let Some(prediction) = ahead
            && prediction.root.1 == active
        {
            recent.attached = prediction.sheets;
        }
        art.artwork = key;
        art.active = active;
        art.entering = STREAMED;
    }

    // At the end of the fixed loop these are still the outgoing views. Bevy
    // tracks dropped handles in PreUpdate, after the incoming Update has had
    // a chance to request its own sheets. Anonymous vector canvases already
    // have owners. Keep at most one room's three RGBA planes of native images.
    fn remember_sheets(&self, recent: &mut Recent, room: &Room) {
        let sheets = &mut recent.sheets;
        sheets.clear();
        let mut budget = sheet_budget(room);
        let mut keep = |handle: &Handle<Image>| {
            if handle.path().is_none() || sheets.contains_key(&handle.id()) {
                return;
            }
            if let Some(image) = self.images.get(handle) {
                let pixels = u64::from(image.width()) * u64::from(image.height());
                if pixels <= budget {
                    budget -= pixels;
                    sheets.insert(handle.id(), handle.clone());
                }
            }
        };
        // The camera keeps a shared sky alive even when its tint changes.
        // Only charge the previous room for a sky the camera will release.
        let next_sky = self.journey.land.region.skies.get(&self.journey.scene.at);
        if let Some((sky, sprite)) = self.sky.iter().next()
            && next_sky.is_none_or(|next| next.image != sky.0)
        {
            keep(&sprite.image);
        }
        for (sprite, _) in &self.sprites {
            keep(&sprite.image);
        }
        for image in recent.attached.drain(..) {
            keep(&image);
        }
        for (_, sprite) in &self.sprites {
            if let Some(s) = sprite {
                keep(&s.closed);
                for image in [&s.open, &s.active, &s.broken, &s.entering]
                    .into_iter()
                    .flatten()
                {
                    keep(image);
                }
            }
        }
    }
}

pub(super) fn predict(
    room: Res<Room>,
    actors: Query<(&Player, &Focus)>,
    views: Query<&PlayerView>,
    clock: Res<Time<Virtual>>,
    entering: Query<&Prop, With<Entering>>,
    journey: Res<Journey>,
    mut preload: Preload,
) {
    if room.open_sky
        || room.trial.is_some()
        || journey.land.travel.is_some()
        || journey.room_locked()
        || clock.is_paused()
    {
        return;
    }
    let viewers = || {
        views
            .iter()
            .filter_map(|view| actors.get(view.owner).ok())
            .filter(|(actor, _)| actor.fetter.is_none())
    };
    let next = if viewers().any(|(_, focus)| {
        focus
            .working
            .as_ref()
            .and_then(|work| entering.get(work.entity).ok())
            .is_some_and(|p| room.objects[p.0].kind == Kind::Passage)
    }) {
        journey
            .land
            .region
            .rooms
            .get_key_value(&journey.other_floor())
    } else {
        // Explicit doors and committed destinations can replace a running prediction.
        if preload.art.pending
            || preload.art.recent.ahead.as_ref().is_some_and(|ahead| {
                matches!(
                    preload.server.load_state(ahead.root.1.id()),
                    LoadState::Loading
                )
            })
        {
            return;
        }
        viewers().find_map(|(actor, _)| approaching_edge(&room, &journey, actor))
    };
    if let Some((at, room)) = next {
        preload.room(room, journey.land.region.skies.get(at));
    } else if preload.art.recent.ahead.is_some() {
        preload.art.recent.ahead = None;
    }
}

fn approaching_edge<'a>(
    room: &Room,
    journey: &'a Journey,
    actor: &Player,
) -> Option<(&'a crate::room::RoomKey, &'a Room)> {
    // Leave time for composition and GPU upload. The browser may spread
    // composition over several turns. Only the simulation commits the exit.
    let lead = if STREAMED { 6. } else { 3. };
    let step = actor.velocity * (lead / REFERENCE_HZ);
    let size = actor.size(room);
    let half = size.x * 0.5;
    let low = vec2(half, 0.);
    let high = vec2(room.columns as f32 - half, room.rows as f32 - size.y);
    for axis in 0..2 {
        if step[axis] == 0. {
            continue;
        }
        let edge = if step[axis] > 0. { high } else { low };
        let distance = edge[axis] - actor.feet[axis];
        if distance.abs() > step[axis].abs() {
            continue;
        }
        let mut outward = Vec2::ZERO;
        outward[axis] = step[axis].signum();
        // Use the actual entrance inset and clearance rules. A diagonal jump
        // can reach a different opening than the one beside the player now.
        let mut from = actor.feet + step * (distance / step[axis]).max(0.);
        from[axis] = edge[axis];
        if room.clear_for(from, size - Vec2::X * (4. / TILE))
            && let Some(crate::play::Boundary::Passage(target, _)) =
                journey.boundary(room, from, size, outward)
        {
            return journey.land.region.rooms.get_key_value(&target);
        }
    }
    None
}

#[test]
fn preloaded_images_match_the_lit_template_orientation_and_carved_cells() {
    let mut room = crate::creature::tests::arena();
    room.template = Some("@power-on/plant/door".into());
    room.apertures = vec![[0, 1], [1, 1]];
    let mut art = RoomArt::default();
    art.recent.ahead = Some(Prediction {
        root: (ArtKey::new(&room), Handle::default()),
        sheets: vec![],
    });
    room.name = "another instance".into();
    room.tiles[0].broken = true;
    assert!(art.cached(&room).is_some());
    room.mirrored = !room.mirrored;
    assert!(art.cached(&room).is_none());
    room.mirrored = !room.mirrored;
    room.apertures[1] = [0, 2];
    assert!(art.cached(&room).is_none());
    room.apertures[1] = [1, 1];
    room.template = Some("@power-off/plant/door".into());
    assert!(art.cached(&room).is_none());
}

#[test]
#[ignore = "requires compiled room and graphics packs"]
fn prediction_uses_only_the_visible_container_frame_and_shadow() {
    let graphics = Pack::graphics(crate::content::TEST_ROOT).unwrap();
    let mut room = crate::creature::tests::arena();
    let mut safe = crate::content::LIBRARIES
        .values()
        .flat_map(|lib| lib.templates.iter())
        .flat_map(|t| &t.room.objects)
        .find(|obj| obj.id == "safe")
        .unwrap()
        .clone();
    safe.opened = true;
    safe.shadow_offset = 1.;
    room.objects = vec![safe.clone(), safe.clone()];
    safe.opened = false;
    safe.fall_in_pit();
    room.objects.push(safe);
    assert_eq!(
        entry_sheets(&room, &graphics),
        HashSet::from(["room/safe-open".into(), "room/safe-open-shadow".into()])
    );
}

#[test]
fn committed_land_keeps_the_inflight_root_until_its_layers_arrive() {
    use crate::play::save::Loaded;
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Image>()
        .init_asset::<RoomImages>()
        .init_resource::<Journey>()
        .add_message::<Loaded>()
        .add_systems(Update, backdrop)
        .add_systems(Last, remember_attachments);
    let world = app.world_mut();
    let mut room = crate::creature::tests::arena();
    room.name = "same room".into();
    let rooms = world.resource::<Assets<RoomImages>>();
    let incoming = rooms.reserve_handle();
    let sheet = world.resource::<Assets<Image>>().reserve_handle();
    let mut art = RoomArt {
        name: room.name.clone(),
        artwork: ArtKey::new(&room),
        active: rooms.reserve_handle(),
        ..default()
    };
    art.recent.attached.push(Handle::default());
    room.apertures.push([0, 1]);
    art.recent.ahead = Some(Prediction {
        root: (ArtKey::new(&room), incoming.clone()),
        sheets: vec![sheet.clone()],
    });
    world.insert_resource(art);
    world.insert_resource(room);
    world.write_message(Loaded::Campaign);
    world.run_schedule(Update);
    world.run_schedule(Last);
    let art = world.resource::<RoomArt>();
    assert_eq!(art.active, incoming);
    assert!(art.pending && art.recent.ahead.is_none());
    assert_eq!(art.recent.attached, [sheet]);
    world
        .resource_mut::<Assets<RoomImages>>()
        .insert(
            incoming.id(),
            RoomImages {
                background: default(),
                foreground: default(),
                water: default(),
                light: Vec::new(),
            },
        )
        .unwrap();
    world.run_schedule(Update);
    assert!(!world.resource::<RoomArt>().pending);
}

#[test]
fn edge_warmup_requires_outward_motion_and_an_open_path_at_arrival() {
    let mut room = crate::creature::tests::arena();
    let mut journey = Journey::default();
    let next = [1, 0, 0];
    journey.land.region.rooms.insert(next, room.clone());
    let mut actor = Player::new(vec2(7., 1.));
    assert!(approaching_edge(&room, &journey, &actor).is_none());
    actor.velocity.x = -6.;
    assert!(approaching_edge(&room, &journey, &actor).is_none());
    actor.velocity.x = 6.;
    assert!(approaching_edge(&room, &journey, &actor).is_some());
    let remaining = room.columns as f32 - room.player.width * 0.5 - actor.feet.x;
    actor.velocity = vec2(remaining, 1.1) * REFERENCE_HZ / 2.;
    room.tiles[15].solid = true;
    assert!(approaching_edge(&room, &journey, &actor).is_some());
    actor.velocity.y = 0.;
    assert!(approaching_edge(&room, &journey, &actor).is_none());
    room.tiles[15].solid = false;

    let wall = room.columns as usize;
    journey.land.region.rooms.get_mut(&next).unwrap().tiles[wall].solid = true;
    assert!(approaching_edge(&room, &journey, &actor).is_none());
    room.tiles.fill(default());
    journey.land.region.rooms.insert([0, 1, 0], room.clone());
    actor.feet = vec2(4., 0.5);
    actor.velocity = vec2(0., -8.);
    assert!(approaching_edge(&room, &journey, &actor).is_some());
    room.tiles[4].solid = true;
    assert!(approaching_edge(&room, &journey, &actor).is_none());
}
