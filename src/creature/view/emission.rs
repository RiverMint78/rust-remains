//! Room effects in source order. Assets and layer selection are shared by
//! each spray, while motion and atlas frames are sampled per particle.
use super::*;
use crate::{
    client::{
        FlashSprites, PlayerView,
        particles::{self, Animation, Cloud, Particle},
    },
    play::{PlayerEmission, TrapEffect, TrapVisual, vision::Vision},
    vector::Artwork,
};

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Emissions<'w, 's> {
    bursts: MessageReader<'w, 's, Burst>,
    tiles: MessageReader<'w, 's, crate::breakable::TileImpact>,
    metal: MessageReader<'w, 's, Metal>,
    summons: MessageReader<'w, 's, SummonBurst>,
    statuses: MessageReader<'w, 's, StatusParticle>,
    flecks: MessageReader<'w, 's, Fleck>,
    ripples: MessageReader<'w, 's, Ripple>,
    hits: MessageReader<'w, 's, HitFx>,
    bubbles: MessageReader<'w, 's, crate::play::Bubble>,
    player_fx: MessageReader<'w, 's, PlayerEmission>,
    traps: MessageReader<'w, 's, TrapEffect>,
    levels: MessageReader<'w, 's, crate::play::LevelUp>,
    unlocks: MessageReader<'w, 's, crate::play::RemoteUnlock>,
}

// Bullet.explLiquid leaves an emitter on each exposed top surface. The
// visual particles have no independent damage clock.
fn residue(room: &Room, center: Vec2, radius: f32, mut emit: impl FnMut(Vec2)) {
    let extent = Vec2::splat(radius);
    let lo = (center - extent).floor().as_ivec2().max(IVec2::ZERO);
    let hi = (center + extent)
        .floor()
        .as_ivec2()
        .min(ivec2(room.columns - 1, room.rows - 3));
    for x in lo.x..=hi.x {
        for y in lo.y..=hi.y {
            let tile = room.tile(x, y);
            if !(tile.solid || tile.shelf || tile.slope != 0)
                || tile.slope == 0 && room.tile(x, y + 1).solid
                || center.distance_squared(vec2(x as f32 + 0.5, y as f32 + 0.5)) >= radius * radius
            {
                continue;
            }
            let top = (y + 1) as f32 - f32::from(tile.cut) * 0.25;
            emit(vec2(
                x as f32 + 0.5 + (fastrand::f32() * 4. - 2.) / TILE,
                top,
            ));
        }
    }
}

struct Emitter<'a, 'w, 's> {
    commands: Commands<'w, 's>,
    art: &'a Artwork,
    blend: &'a ScreenBlend,
    flash_art: &'a FlashSprites,
    sheets: &'a mut HashMap<String, Handle<Image>>,
    effects: &'a BTreeMap<String, Effect>,
    tint: Color,
}

impl Emitter<'_, '_, '_> {
    fn sheet<'a>(
        sheets: &'a mut HashMap<String, Handle<Image>>,
        art: &Artwork,
        name: &str,
    ) -> &'a Handle<Image> {
        sheets
            .entry_ref(name)
            .or_insert_with(|| art.load(format!("creatures/{name}")))
    }

    fn warm(&mut self, base: bool, curse: bool) {
        // Arms and shields are loaded by their actors. The curse alone is 26 MiB.
        if !curse {
            self.sheets.remove("magsymbol");
        }
        for name in self.effects.keys().map(String::as_str) {
            let warm = match name {
                "magsymbol" => curse,
                "moln_len" => false,
                "tele" | "teleport" | "impexpl" => true,
                _ => !base && !name.starts_with("vis"),
            };
            if warm {
                Self::sheet(self.sheets, self.art, name);
            }
        }
    }

    fn spray(&mut self, name: &str, count: u32, position: Vec2) {
        self.cast(name, count, position, default());
    }

    fn cast(&mut self, name: &str, count: u32, position: Vec2, cast: Cast) {
        // A species with no fragments skips the cast entirely.
        if count != 0 {
            self.spawn(&self.effects[name], count, position, cast);
        }
    }

    fn scatter(&mut self, name: &str, position: Vec2) {
        let effect = &self.effects[name];
        self.spawn(
            effect,
            1,
            position,
            Cast::spread(vec2(effect.rx, effect.ry) / TILE),
        );
    }

    fn spawn(&mut self, e: &Effect, count: u32, position: Vec2, cast: Cast) {
        let name = e.id.as_str();
        let image = Self::sheet(self.sheets, self.art, name);
        let color = if e.tint { self.tint } else { Color::WHITE };
        // Teleport sprites use Flash blending instead of the sheet's default.
        let (material, flash_material, alpha) = match (name, e.blend) {
            ("tele" | "telered", _) => (None, Some(&self.flash_art.screen), cast.alpha * 0.78),
            ("teleport", _) => (None, Some(&self.flash_art.arrival), cast.alpha),
            (_, ParticleBlend::Screen) => (Some(&self.blend.0), None, cast.alpha),
            (_, ParticleBlend::Multiply) => (Some(&self.blend.1), None, cast.alpha),
            (_, ParticleBlend::Normal) => (None, None, cast.alpha),
        };
        let premultiplied_tint = material.map(|_| color.to_linear());
        let scale = e.scale * cast.scale / TILE;
        let size = vec2(e.w as f32, e.h as f32);
        let layer = particles::layer(e.sloy, matches!(e.blend, ParticleBlend::Screen));
        let mut offset = vec2(size.x * 0.5 - e.ax, e.ay - size.y * 0.5);
        if cast.mirror {
            offset.x = -offset.x;
        }
        for _ in 0..particles::cast_count(count) {
            let impulse = cast.impulse + particles::jitter(cast.impulse_spread);
            let cell = if e.anim == 0 {
                cast.cell.unwrap_or_else(|| fastrand::u32(0..e.count))
            } else {
                0
            };
            let velocity = particles::velocity(impulse, e.dy, e.minv, e.rv, vec2(e.rdx, e.rdy));
            let gravity = e.grav + particles::variation(e.rgrav);
            let scale = scale * (1. - e.rsc + particles::variation(e.rsc));
            let shown = size * scale;
            let rotation = particles::rotation(e.rot != 0.);
            let jitter = particles::jitter(cast.spread);
            let mut entity = self.commands.spawn((
                Sprite {
                    image: image.clone(),
                    color,
                    rect: Some(e.cell(cell)),
                    custom_size: Some(shown),
                    flip_x: cast.mirror,
                    ..default()
                },
                rotation,
                Particle {
                    alpha,
                    fade: e.alph != 0,
                    fade_in: e.fade_in,
                    premultiplied_tint,
                    after_step: cast.after_step,
                    animation: if e.anim == 0 {
                        Animation::Still
                    } else {
                        Animation::Grid {
                            columns: e.columns,
                            frames: e.count,
                            loop_start: (e.anim == 2).then(|| fastrand::u32(0..e.count)),
                            step: e.frame_step,
                        }
                    },
                    spin: 0.,
                    age: if cast.start_variation == 0 {
                        0.
                    } else {
                        fastrand::u32(1..=cast.start_variation) as f32
                    },
                    layer,
                    position: position + jitter,
                    offset: offset * scale,
                    velocity,
                    gravity: gravity * GRAVITY,
                    brake: e.brake,
                    water: e.water,
                    lifetime: e.minliv + particles::variation(e.rliv).floor(),
                },
            ));
            if e.cloud {
                entity.insert(Cloud::new(position, shown));
            }
            if let Some(handle) = material {
                entity.insert(SpriteMaterial(handle.clone()));
            } else if let Some(handle) = flash_material {
                entity.insert(SpriteMaterial(handle.clone()));
            }
        }
    }

    fn player(&mut self, emission: &PlayerEmission) {
        match *emission {
            PlayerEmission::DefeatSpark(at) => self.cast(
                "die_spark",
                1,
                at,
                Cast {
                    spread: Vec2::X * (120. / TILE),
                    after_step: true,
                    ..default()
                },
            ),
            PlayerEmission::Poison(pos) => self.scatter("poison", pos),
            PlayerEmission::Flame(pos) => self.scatter("flame", pos),
            PlayerEmission::Fetter(pos) => self.scatter("slow", pos),
            PlayerEmission::Blind(feet) => {
                let offset = particles::jitter(vec2(600., 400.)) / TILE;
                self.scatter("blind", feet + offset);
            }
            PlayerEmission::FlightTrail { center, velocity } => self.cast(
                "magrun",
                1,
                center,
                Cast {
                    impulse: velocity * 0.5,
                    impulse_spread: Vec2::splat(4.),
                    ..default()
                },
            ),
            PlayerEmission::Alicorn(center) => self.spray("redray", 40, center),
            PlayerEmission::Teleport { from, to, size } => {
                self.cast("tele", 30, from, Cast::spread(size));
                self.spray("teleport", 1, to);
            }
            PlayerEmission::Morph(center) => self.spray("black", 30, center),
            PlayerEmission::Transform(center) => self.spray("black", 15, center),
            PlayerEmission::Blood { center, count } => self.spray("blood", count, center),
        }
    }

    fn trap(&mut self, event: &TrapEffect, room: &Room, flashes: &mut MessageWriter<Flash>) {
        let at = event.center;
        match event.visual {
            TrapVisual::Plasma => self.spray("plaexpl", 1, at),
            // ttexpl and ttplaexpl reuse the regular sheets with scale=2, rsc=0.5.
            TrapVisual::ThunderheadBlast | TrapVisual::ThunderheadPlasma => {
                let name = if event.visual == TrapVisual::ThunderheadBlast {
                    "expl"
                } else {
                    "plaexpl"
                };
                self.cast(
                    name,
                    1,
                    at,
                    Cast {
                        scale: 1.5 + fastrand::f32() * 0.5,
                        ..default()
                    },
                );
            }
            TrapVisual::Emp => self.spray("impexpl", 1, at),
            TrapVisual::Gas => self.spray("gas", 1, at),
            TrapVisual::PinkCloud => self.spray("pinkgas", 1, at),
            TrapVisual::Ice => {
                self.spray("iceexpl", 1, at);
                self.spray("snow", 16, at);
            }
            TrapVisual::Bale => {
                self.spray("balefire", 1, at + Vec2::Y * (60. / TILE));
                flashes.write(Flash("baleblast", at));
            }
            TrapVisual::Sparkle => {
                self.spray("expl", 1, at);
                flashes.write(Flash("sparkleexpl", at));
                self.spray("iskr", 16, at);
            }
            TrapVisual::Fire | TrapVisual::Acid => {
                let (liquid, lift) = if event.visual == TrapVisual::Acid {
                    self.spray("acidexpl", 1, at);
                    self.spray("acidkap", fastrand::u32(30..35), at);
                    ("acid", 0.)
                } else {
                    self.spray("fireexpl", 1, at);
                    self.spray("flare", 1, at);
                    self.spray("iskr", 16, at);
                    ("fire", 33. / TILE)
                };
                residue(room, at, event.radius, |top| {
                    self.spray(liquid, 1, top + Vec2::Y * lift);
                });
            }
            TrapVisual::Underwater => {
                self.spray("explw", 1, at);
                self.cast(
                    "bubble",
                    30,
                    at,
                    Cast {
                        spread: Vec2::splat(100. / TILE),
                        impulse_spread: Vec2::splat(10.),
                        ..default()
                    },
                );
            }
            TrapVisual::Alarm | TrapVisual::Flash => {}
        }
    }

    fn status(&mut self, particle: &StatusParticle, actor: &crate::room::Object, center: Vec2) {
        let at = particle.position;
        let size = Vec2::from(actor.size);
        let (count, cast) = match particle.name {
            "vsos" => {
                let direction = (center - thunder::HIT_OFFSET - at).normalize_or_zero();
                (
                    1,
                    Cast {
                        impulse: direction * 36.,
                        impulse_spread: Vec2::splat(4.),
                        scale: 6.,
                        ..default()
                    },
                )
            }
            "tele" | "telered" => (30, Cast::spread(size)),
            "unlock" => (1, Cast::spread(Vec2::splat(20. / TILE))),
            // Interact.signal precedes the coordinated door change.
            "red" | "green" => (6, Cast::spread(size * vec2(0.5, 0.8))),
            "black" if actor.id == "bossnecr" => (20, default()),
            "blood" if actor.is_blood_moon() => (100, Cast::spread(size * 0.5)),
            name => {
                if name == "discharge" {
                    self.spray("iskr", 5, at);
                }
                return self.scatter(name, at);
            }
        };
        self.cast(particle.name, count, at, cast);
    }
}

pub(super) fn emit(
    commands: Commands,
    (server, blend, flash_art): (Res<Artwork>, Res<ScreenBlend>, Res<FlashSprites>),
    mut sheets: Local<HashMap<String, Handle<Image>>>,
    (room, journey, visit): (
        Res<Room>,
        Res<crate::play::Journey>,
        Res<crate::play::RoomVisit>,
    ),
    data: Res<CreatureData>,
    camera: Query<&PlayerView>,
    players: Query<(&PlayerId, &Vision, &Player)>,
    props: Query<(&Prop, &Position)>,
    creatures: Query<(&Prop, &Brain)>,
    mut messages: Emissions,
    mut flashes: MessageWriter<Flash>,
) {
    let mut fx = Emitter {
        commands,
        art: &server,
        blend: &blend,
        flash_art: &flash_art,
        sheets: &mut sheets,
        effects: &data.effects,
        tint: journey.tint(),
    };
    if fx.sheets.is_empty() || visit.is_changed() {
        fx.warm(
            room.base,
            creatures.iter().any(|(_, brain)| brain.necr.is_some()),
        );
    }

    for &crate::play::RemoteUnlock(target) in messages.unlocks.read() {
        if let Ok((prop, center)) = props.get(target) {
            // Interact.shine staggers the animation of ten stationary glints.
            fx.cast(
                "unlock",
                10,
                center.0,
                Cast {
                    spread: room.objects[prop.0].size.into(),
                    start_variation: 6,
                    ..default()
                },
            );
        }
    }
    for level in messages.levels.read() {
        if let Some((_, _, actor)) = players.iter().find(|(id, ..)| **id == level.owner) {
            let center = actor.center(&room);
            fx.spray("gold_spark", 25, center);
        }
    }
    for bubble in messages.bubbles.read() {
        fx.spray("bubble", 1, bubble.0);
    }
    for event in messages.player_fx.read() {
        fx.player(event);
    }
    for event in messages.traps.read() {
        fx.trap(event, &room, &mut flashes);
    }
    for (center, flash) in messages
        .tiles
        .read()
        .filter_map(|hit| hit.flash(&room.name))
    {
        use crate::breakable::TileFlash;
        match flash {
            TileFlash::BarrierHit => fx.spray("pole", 5, center),
            TileFlash::Burn => fx.spray("bur", 1, center),
            TileFlash::Melt => fx.spray("plav", 1, center),
            TileFlash::Secret => fx.spray("fake", 1, center),
            TileFlash::Barrier => {
                fx.spray("fake", 1, center);
                fx.cast("pole", 10, center, Cast::spread(Vec2::ONE));
            }
        }
    }
    for Metal(center) in messages.metal.read() {
        fx.spray("metal", 3, *center);
    }
    for event in messages.summons.read() {
        match *event {
            SummonBurst::Field { center, size } => fx.cast("pole", 12, center, Cast::spread(size)),
            SummonBurst::Moon(center) => fx.spray("blue_spark", 25, center),
            SummonBurst::Phoenix(center) => fx.spray("green_spark", 25, center),
            SummonBurst::Owl(center) => fx.spray("orange_spark", 25, center),
        }
    }
    for particle in messages.statuses.read() {
        if let Ok((prop, center)) = props.get(particle.source) {
            fx.status(particle, &room.objects[prop.0], center.0);
        }
    }
    for fleck in messages.flecks.read() {
        fx.spray(fleck.name, 1, fleck.position);
    }
    for ripple in messages.ripples.read() {
        if ripple
            .source
            .is_some_and(|source| !creatures.contains(source))
        {
            continue;
        }
        // Footsteps draw above the mask only while their source is unseen.
        if let Some(at) = ripple.unseen
            && !camera
                .single()
                .ok()
                .and_then(|view| players.get(view.owner).ok())
                .is_some_and(|(_, vision, _)| !vision.sees_unit(at))
        {
            continue;
        }
        fx.cast(
            ripple.name,
            1,
            ripple.feet,
            Cast {
                spread: Vec2::splat(40. / TILE),
                alpha: ripple.alpha,
                ..default()
            },
        );
    }
    let mut spray = |name: &str, count, at, cast| fx.cast(name, count, at, cast);
    for hit in messages.hits.read() {
        wounds::player(hit, &mut spray);
    }
    for burst in messages.bursts.read() {
        if let Ok((prop, brain)) = creatures.get(burst.source) {
            let actor = &room.objects[prop.0];
            wounds::creature(
                burst,
                brain,
                actor,
                &data.entries[&actor.id].stats,
                &mut spray,
            );
        }
    }
}
