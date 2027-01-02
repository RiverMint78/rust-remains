//! Outcomes shared by an interaction, its shortcut and physical destruction.
use super::*;
use crate::creature::{Alarm, Emergence};
use crate::room::Object;

impl TrapTriggered {
    // Box.die and Interact.dieCont spend the protection when the object
    // gives way. A previously disarmed or triggered trap cannot fire again.
    pub(crate) fn breach(index: usize, obj: &mut Object, center: Vec2) -> Option<Self> {
        let trap = obj.trap.as_mut().filter(|trap| trap.active())?;
        trap.level = 0;
        Some(Self { index, center })
    }

    // A failed attempt and a breach have already disarmed the mechanism.
    // Read the sampled kind and power, not its remaining difficulty.
    pub(super) fn response(self, obj: &mut Object) -> Response {
        let trap = obj.trap.as_mut().expect("triggered security");
        trap.level = 0;
        if trap.alarm {
            Response::Alarm(Ringing::new(self.center, obj.size[1]))
        } else {
            Response::Charge(discharge(self.center, obj.size[1], trap.damage))
        }
    }
}

pub(super) enum Response {
    Alarm(Ringing),
    Charge(burst::Burst),
}

/// A wall-mounted siren owns a separate raider-only area. Passing it
/// as the player, moving a corpse over it or hitting the panel is inert.
#[derive(Component)]
pub(super) struct Siren;

pub(super) fn watch(
    room: Res<Room>,
    data: Res<crate::creature::CreatureData>,
    panels: Query<(&Prop, &Position), With<Siren>>,
    actors: Query<(&Prop, &Position, &Health, &crate::creature::Brain)>,
    mut triggered: MessageWriter<TrapTriggered>,
) {
    for (panel, center) in &panels {
        let sensor = &room.objects[panel.0];
        if !sensor.enabled || !sensor.interactive || sensor.active_trap().is_none() {
            continue;
        }
        let touched = actors.iter().any(|(prop, pos, hp, brain)| {
            let obj = &room.objects[prop.0];
            hp.alive()
                && obj.enabled
                && (pos.0 - center.0)
                    .abs()
                    .cmplt((Vec2::from(obj.size) + Vec2::from(sensor.size)) * 0.5)
                    .all()
                && brain.trips_alarm(&data.entries[&obj.id].stats)
        });
        if touched {
            triggered.write(TrapTriggered {
                index: panel.0,
                center: center.0,
            });
        }
    }
}

#[derive(Component, Clone, Copy)]
pub(super) struct Ringing {
    pub(super) origin: Vec2,
    light: Vec2,
    time: f32,
}

impl Ringing {
    fn new(center: Vec2, height: f32) -> Self {
        let origin = center - Vec2::Y * height * 0.5;
        Self {
            origin,
            light: origin + Vec2::Y * (height - 20. / TILE),
            time: 0.,
        }
    }

    pub(super) fn pulse(&mut self, frames: f32) -> bool {
        let before = (self.time / 30.).floor();
        self.time += frames;
        self.active() && (self.time / 30.).floor() > before
    }

    pub(super) fn active(&self) -> bool {
        self.time < 240.
    }
}

// Robot detection can happen in FixedPostUpdate, after the loot ambush
// queue has drained. Attach each guard immediately while its cell and room
// are still current. The source code and latch also identify a saved guard.
pub(super) fn activate_cells(
    room: &mut Room,
    journey: &Journey,
    commands: &mut Commands,
    rng: &mut fastrand::Rng,
) {
    let region = &journey.land.region;
    let difficulty =
        journey
            .campaign
            .read()
            .run_difficulty(room, journey.scene.at, region.difficulty_per_row);
    release_cells(
        room,
        &region.encounters,
        difficulty,
        rng,
        |index, guard, timer| {
            commands.spawn((
                Prop(index),
                Position(guard.center.into()),
                Health(guard.hp),
                timer,
            ));
        },
    );
}

pub(super) fn release_cells(
    room: &mut Room,
    prototypes: &std::collections::BTreeMap<String, Object>,
    difficulty: Option<f32>,
    rng: &mut fastrand::Rng,
    mut release: impl FnMut(usize, &Object, Emergence),
) {
    let Some(robot) = prototypes.get("robobrain") else {
        return;
    };
    for index in 0..room.objects.len() {
        let cell = &mut room.objects[index];
        // Interact.genRobot checks the release latch, not whether the
        // player can currently operate the pod by hand.
        if cell.all_action != "robocell" || cell.opened || cell.broken || cell.triggered {
            continue;
        }
        cell.triggered = true;
        let mut guard = robot.clone();
        guard.code = format!("{}/{}", cell.code, robot.id);
        guard.summoned = true;
        let center = Vec2::from(cell.center) + Vec2::Y * (guard.size[1] - cell.size[1]) * 0.5;
        let level = difficulty.unwrap_or(cell.lock.difficulty);
        room.prepare_arrival(&mut guard, level);
        if let Some(actor) = &mut guard.actor {
            actor.choose_gear(rng);
        }
        let center = room.resident_center(center, guard.size.into());
        guard.center = center.into();
        release(room.objects.len(), &guard, Emergence::unalerted());
        room.objects.push(guard);
    }
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Feedback<'w> {
    sounds: MessageWriter<'w, SpatialCue>,
    noises: MessageWriter<'w, Alarm>,
    effects: MessageWriter<'w, TrapEffect>,
}

impl TrapVisual {
    pub(super) fn burst(kind: u8, wet: bool) -> Self {
        match kind {
            3 => Self::Fire,
            6 => Self::Plasma,
            7 => Self::Gas,
            8 => Self::Emp,
            10 => Self::Acid,
            11 => Self::Ice,
            15 => Self::Bale,
            19 => Self::PinkCloud,
            _ if wet => Self::Underwater,
            _ => Self::Flash,
        }
    }

    pub(super) fn feedback(self) -> (&'static str, f32) {
        match self {
            Self::Alarm => ("alarm", 1500.),
            Self::Flash => ("expl_e", 1500.),
            Self::Underwater => ("expl_uw", 700.),
            Self::Plasma => ("exppla_e", 500.),
            // A custom visexpl wakes listeners without a second sound.
            Self::ThunderheadBlast | Self::ThunderheadPlasma => ("", 500.),
            Self::Ice => ("cryo_e", 500.),
            Self::Emp => ("emp_e", 500.),
            Self::Gas | Self::PinkCloud => ("gas_e", 0.),
            Self::Acid => ("acid_e", 0.),
            Self::Fire => ("fire_e", 500.),
            Self::Bale => ("bale_e", 3000.),
            Self::Sparkle => ("bale_e", 1500.),
        }
    }
}

impl Feedback<'_> {
    fn alarm(&mut self, origin: Vec2, center: Vec2) {
        let visual = TrapVisual::Alarm;
        let (sample, _) = visual.feedback();
        self.noises.write(Alarm::Siren(origin));
        sound_at(&mut self.sounds, origin, sample, 1.);
        self.effects.write(TrapEffect {
            center,
            visual,
            radius: 0.,
            shake: 0.,
        });
    }
}

// Interact.step plays immediately and then on every 30th reference frame,
// with 240 frames in total.
pub(super) fn ring(
    time: Res<Time<Fixed>>,
    mut commands: Commands,
    mut bells: Query<(Entity, &mut Ringing)>,
    mut out: Feedback,
) {
    for (entity, mut bell) in &mut bells {
        if bell.pulse(time.delta_secs() * REFERENCE_HZ) {
            out.alarm(bell.origin, bell.light);
        } else if !bell.active() {
            commands.entity(entity).despawn();
        }
    }
}

pub(super) fn pacified(
    senses: &Query<(&PlayerId, &Vitals, &crate::creature::Senses)>,
    brain: Option<&crate::creature::Brain>,
) -> bool {
    crate::creature::Senses::party_pacifies(senses.iter(), brain.map(|b| &b.hostility))
}

pub(super) fn resolve(
    mut triggers: ResMut<Messages<TrapTriggered>>,
    (mut room, mut journey): (ResMut<Room>, ResMut<Journey>),
    mut commands: Commands,
    mut out: Feedback,
    mut bursts: MessageWriter<burst::Burst>,
    mut walls: MessageWriter<crate::breakable::WallHit>,
    species: Res<crate::creature::CreatureData>,
    mut rolls: ResMut<LootRolls>,
    senses: Query<(&PlayerId, &Vitals, &crate::creature::Senses)>,
) {
    let mut fired = std::collections::BTreeSet::new();
    for event in triggers.drain() {
        if !fired.insert(event.index) {
            continue;
        }
        let index = event.index;
        let obj = &mut room.objects[index];
        let panel = obj.alarm_panel();
        if panel && !obj.interactive {
            continue;
        }
        let bell = match event.response(obj) {
            Response::Charge(hit) => {
                bursts.write(hit);
                continue;
            }
            Response::Alarm(bell) => bell,
        };
        out.alarm(bell.origin, bell.light);
        commands.spawn((Terrain, bell));
        journey.signal(&room, &mut walls);
        let at = journey.scene.at;
        journey.rally_neighbours(
            &room,
            at,
            bell.origin,
            &species,
            senses.iter().any(|(_, stats, _)| stats.difficulty == 4),
            |brain| pacified(&senses, brain),
        );
        if panel {
            room.objects[index].interactive = false;
        } else {
            // Interact.alarm also opens robot pods. A raider's wall
            // panel uses alarm2 and only calls ordinary reinforcements.
            activate_cells(&mut room, &journey, &mut commands, &mut rolls.rng());
        }
    }
}

pub(super) fn discharge(center: Vec2, height: f32, damage: f32) -> burst::Burst {
    let origin = center - Vec2::Y * height * 0.5;
    explosion(origin, 260. / TILE, damage, 0., Periodic::Discharge)
}

/// Interact.explosion and UnitDamager.iExpl share Bullet.iExpl's impulse
/// and damage type. Released grenades use their normal WThrow properties.
pub(super) fn explosion(
    center: Vec2,
    radius: f32,
    damage: f32,
    force: f32,
    source: Periodic,
) -> burst::Burst {
    let mut effects = strike::HitEffects::plain();
    effects.periodic = Some(source);
    burst::Burst {
        area: crate::pip_data::TossArea::Blast,
        repeat: false,
        visual: burst::BlastFx::Standard,
        attached: None,
        center,
        radius,
        damage,
        knock: 10.,
        force,
        kind: 4,
        effects,
    }
}
