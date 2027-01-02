//! WMagic and Spell share costs. Current energy and long term magic health
//! are independent pools, with different limits for offensive and support use.
use super::*;
use crate::catalog::Id;
use std::collections::BTreeMap;

mod repulsion;
pub(super) use repulsion::{Repulsion, repel};
mod blink;
pub(super) use blink::blink;

#[cfg(feature = "client")]
mod view;
#[cfg(feature = "client")]
pub(super) use view::install;

#[derive(Default, Clone)]
pub(crate) struct Defense {
    pub shield: f32,
    pub crystal: f32,
    pub glow: f32,
    pub(crate) port_marker: Option<(Vec2, usize)>,
    port_frames: f32,
    port_cooldown: f32,
    inhibitor_radius: f32,
    inhibitor_tick: f32,
    inhibitor_pulse: bool,
    cooldowns: BTreeMap<Id, f32>,
}

impl Defense {
    const CRYSTAL_TIME: f32 = 5. / REFERENCE_HZ;

    // Spell.cast_cryst refreshes the window once per control frame. Carry
    // the fractional frame forward even when the fixed rate isn't divisible
    // by the source rate.
    fn crystal_due(&self) -> bool {
        self.crystal <= Self::CRYSTAL_TIME - 1. / REFERENCE_HZ
    }

    fn refresh_crystal(&mut self, pressed: bool) {
        self.crystal = if pressed {
            Self::CRYSTAL_TIME
        } else {
            (self.crystal + 1. / REFERENCE_HZ).min(Self::CRYSTAL_TIME)
        };
    }

    #[cfg(feature = "client")]
    pub(crate) fn cooling_down(&self, equipped: Option<Id>) -> bool {
        self.port_cooldown > 0. || equipped.is_some_and(|id| self.remaining(id) > 0.)
    }

    pub(crate) fn remaining(&self, id: Id) -> f32 {
        self.cooldowns.get(&id).copied().unwrap_or_default()
    }

    fn step(&mut self, dt: f32) {
        self.cooldowns.retain(|_, t| {
            *t -= dt;
            *t > 0.
        });
        self.crystal = (self.crystal - dt).max(0.);
        self.port_cooldown = (self.port_cooldown - dt).max(0.);
        self.glow = (self.glow - dt).max(0.);
        self.inhibitor_tick -= dt;
        self.inhibitor_pulse = self.inhibitor_tick <= 0.;
        if self.inhibitor_pulse {
            self.inhibitor_tick += 1.;
        }
        if self.shield < 200. {
            self.shield = (self.shield - 0.2 * REFERENCE_HZ * dt).max(0.);
        }
    }
}

#[test]
fn held_crystal_rechecks_on_control_frames_and_keeps_its_release_window() {
    for rate in [30, 128, 256] {
        let mut defense = Defense::default();
        defense.refresh_crystal(true);
        let mut checks = 0;
        for _ in 0..rate {
            defense.step(1. / rate as f32);
            if defense.crystal_due() {
                checks += 1;
                defense.refresh_crystal(false);
            }
        }
        assert_eq!(checks, REFERENCE_HZ as u32);
        defense.step(4. / REFERENCE_HZ);
        assert!(defense.crystal > 0.);
        defense.step(1. / REFERENCE_HZ);
        assert_eq!(defense.crystal, 0.);
    }
}

impl Vitals {
    pub(crate) fn spell_cost_factor(&self) -> f32 {
        self.mana_cost() * self.bonuses.value("warlockDManaMult", 1.)
    }

    pub(crate) fn spell_cooldown(&self, seconds: f32) -> f32 {
        (seconds * REFERENCE_HZ * self.bonuses.value("spellDown", 1.)).round() / REFERENCE_HZ
    }

    pub(crate) fn crystal_protects(&self, kind: u8) -> bool {
        self.spells.crystal > 0. && !matches!(kind, 12 | 13 | 100)
    }

    pub(super) fn crystal_absorbs(&mut self, raw: f32, kind: u8) -> bool {
        if !self.crystal_protects(kind) {
            return false;
        }
        let energy = raw / self.bonuses.value("spellPower", 1.);
        self.mana = (self.mana - energy).max(0.);
        self.strain(energy * 0.5, 0., true);
        self.mana_recovery = 0.;
        if self.mana == 0. {
            self.spells.crystal = 0.;
        }
        true
    }

    pub(crate) fn inhibitor_range(&self) -> f32 {
        if self.spells.inhibitor_pulse && self.effects.iter().any(|active| active.id == "inhibitor")
        {
            self.spells.inhibitor_radius
        } else {
            0.
        }
    }
}

pub(super) struct Cost {
    energy: f32,
    strain: f32,
}

impl Cost {
    pub(super) fn new(stats: &Vitals, magic: f32, mana: f32) -> Self {
        let factor = stats.spell_cost_factor();
        Self {
            energy: magic * factor,
            strain: mana * factor,
        }
    }

    pub(super) fn disabled(stats: &Vitals) -> bool {
        // Pers.setParameters skips traumaParameters in alicorn form.
        (!stats.alicorn && stats.magic_health <= 0.) || stats.bonuses.value("spellsPoss", 1.) == 0.
    }

    // WMagic.attack accepts 99% energy. Spell.cast uses an absolute 999.
    pub(super) const WEAPON_LIMIT: f32 = 990.;
    const SPELL_LIMIT: f32 = 999.;

    // Weapon.status only checks replenishing energy at planning time.
    pub(super) fn has_energy(&self, stats: &Vitals) -> bool {
        stats.mana >= self.energy.min(Self::WEAPON_LIMIT)
    }

    pub(super) fn blocked(&self, stats: &Vitals, limit: f32) -> Option<&'static str> {
        if stats.mana < self.energy.min(limit) {
            Some("info/overMana")
        } else if stats.magic_health < self.strain {
            Some("info/noMana")
        } else {
            None
        }
    }

    pub(super) fn pay(&self, stats: &mut Vitals, training: bool) {
        stats.mana = (stats.mana - self.energy).max(0.);
        stats.mana_recovery = 0.;
        stats.spells.glow = 5. / REFERENCE_HZ;
        if !training {
            stats.strain(self.strain, 0., true);
        }
    }
}

pub(super) fn advance(
    mut tick: AttackInput,
    mut players: Query<(
        &PlayerId,
        &mut Player,
        &Inventory,
        &mut Vitals,
        &mut Controls,
        &mut sats::Sats,
        &ranged::Aim,
        &Pointer,
        &mut Focus,
    )>,
    (catalog, room): (Res<Catalog>, Res<Room>),
    occupied: summon::Occupied,
    mut commands: Commands,
) {
    let duration = tick.time.delta_secs();
    for (&owner, mut player, bag, mut stats, mut input, mut sats, aim, pointer, mut focus) in
        &mut players
    {
        stats.spells.step(duration);
        // UnitPlayer.control checks the equipped defense and then all four
        // independent quick spells. Direct casts never replace the equipped one.
        let keys = std::iter::once((Action::Defend, 31))
            .chain(crate::input::SPELL_ACTIONS.into_iter().zip(25..=28));
        for (action, slot) in keys {
            let press = input.press_edge(action);
            if press.is_none() && !input.held(action) {
                continue;
            }
            let Some(id) = bag.slot(slot) else {
                if action == Action::Defend && !bag.rat_form() {
                    sats.clear();
                }
                input.consume(&[action]);
                continue;
            };
            sats.clear();
            if !cast(
                id,
                press,
                (&catalog, &room),
                (owner, &mut player, bag, &mut stats, pointer, &mut focus),
                &mut tick,
                &occupied,
                &mut commands,
            ) {
                input.consume(&[action]);
            }
        }
        // UnitPlayer.control checks the primary after independent spells.
        // A click consumed by the remaining S.A.T.S. order cannot also fire.
        if input.attacking() {
            if sats.queued() > 0 {
                sats.clear();
                input.consume_attack();
            } else if aim.primary_pull() {
                input.consume_after_step(Action::Defend);
            }
        }
    }
}

fn cast(
    id: Id,
    press: Option<crate::input::Edge>,
    (catalog, room): (&Catalog, &Room),
    (owner, player, bag, stats, pointer, focus): (
        PlayerId,
        &mut Player,
        &Inventory,
        &mut Vitals,
        &Pointer,
        &mut Focus,
    ),
    tick: &mut AttackInput,
    occupied: &summon::Occupied,
    commands: &mut Commands,
) -> bool {
    let key = catalog.get(id).name.as_ref();
    // Spell.cast also checks direct spell favorites, which bypass the
    // equipment selector. The form's defense key may still use its shield.
    if bag.rat_form() || bag.alicorn() && key != "sp_mshit" {
        return false;
    }
    let Some(spec) = tick.data.spells.get(key) else {
        return false;
    };
    if press.is_none() {
        if !spec.sustain || stats.spells.crystal <= 0. {
            return false;
        }
        if !stats.spells.crystal_due() {
            return true;
        }
    }
    let caster = tick.origins.position(player, room);
    let cursor = press.and_then(|e| e.cursor).or(pointer.0).unwrap_or(caster);
    let cost = Cost::new(stats, spec.magic, spec.mana);
    let remaining = stats.spells.remaining(id);
    let reason = if bag.hidden(id) {
        Some("info/disSpell")
    } else if !stats.active() || Cost::disabled(stats) || (spec.attack && !stats.can_attack()) {
        Some("info/noSpells")
    } else if remaining > 0. {
        Some("info/spellCuld")
    } else {
        cost.blocked(stats, Cost::SPELL_LIMIT)
    };
    if let Some(reason) = reason {
        if reason != "info/spellCuld" || spec.cooldown * REFERENCE_HZ >= 100. {
            let notice = focus.notify(reason);
            // Spell.cast uses GUI.bulb for temporary exhaustion, long
            // cooldowns and a blocked cast. Permanent strain is HUD-only.
            if matches!(reason, "info/spellCuld" | "info/overMana") {
                notice.at = Some(player.feet + Vec2::Y * (20. / TILE));
            } else if reason == "info/noSpells" {
                notice.at = Some(player.feet);
            }
            if reason == "info/spellCuld" {
                notice.value = Some(remaining.ceil() as u32);
            }
        }
        sound_at(&mut tick.spatial, caster, "nomagic", 1.);
        return false;
    }
    if spec.line && !room.line_open(caster, cursor) {
        focus.notify("info/noVisible");
        return false;
    }
    if spec.sustain && stats.spells.crystal > 0. {
        // cast_cryst reports est=2 after checking both resources. Refresh
        // without spending or replaying the activation cue on a held key.
        stats.spells.refresh_crystal(press.is_some());
        return true;
    }
    let power = stats
        .bonuses
        .value(if spec.tele { "telePower" } else { "spellPower" }, 1.);
    let target = if spec.distance > 0. {
        caster + (cursor - caster).clamp_length_max(spec.distance / TILE)
    } else {
        cursor
    };
    match key {
        "sp_slow" => {
            stats.spells.inhibitor_tick = 1.;
            stats.spells.inhibitor_pulse = true;
            let fresh = stats.add_effect(
                &tick.data,
                "inhibitor",
                tick.data.timed_effects["inhibitor"].seconds,
            );
            // Unit.addEffect retains the stronger dose when refreshing.
            let radius = spec.radius * power / TILE;
            stats.spells.inhibitor_radius = if fresh {
                radius
            } else {
                radius.max(stats.spells.inhibitor_radius)
            };
        }
        "sp_invulner" if stats.blood > spec.dam * 3. => {
            stats.add_effect(
                &tick.data,
                "bloodinv",
                tick.data.timed_effects["bloodinv"].seconds,
            );
            // Effect.setEff emits at the body center, independently of HP damage.
            commands.write_message(PlayerEmission::Blood {
                center: player.center(room),
                count: 30,
            });
            stats.apply_injury(spec.dam, 13);
        }
        "sp_blast" => commands.trigger(Repulsion::new(
            player.feet,
            Lifter::Player(owner),
            spec,
            power,
        )),
        "sp_kdash" if !room.levit_off => {
            let start = player.feet + Vec2::Y * player.height(room);
            player.kinetic_dash(target - start, spec.dam * (1. + (power - 1.) * 0.5));
        }
        "sp_mshit" if bag.alicorn() => {
            stats.spells.shield = stats.bonuses.value("alicornShitHP", 2000.);
        }
        "sp_mshit" => stats.spells.shield = spec.hp * power,
        "sp_cryst" => stats.spells.refresh_crystal(true),
        "sp_moon" => summon::pet::call(stats, room, focus),
        "sp_mwall" | "sp_gwall"
            if summon::cast(commands, owner, room, spec, power, target, occupied) => {}
        _ => {
            sound_at(&mut tick.spatial, caster, "nomagic", 1.);
            return false;
        }
    }
    cost.pay(stats, room.practice());
    if spec.cooldown > 0. {
        let seconds = stats.spell_cooldown(spec.cooldown);
        stats.spells.cooldowns.insert(id, seconds);
    }
    if let Some(entity) = focus.carried {
        focus.forget(entity);
    }
    sound_at(&mut tick.spatial, caster, &spec.sound, 1.);
    spec.sustain
}

/// Pivot and cosine/sine components of the horn tip for each pose.
pub(crate) type CastOrigins = crate::content::Table<BTreeMap<crate::room::Clip, Vec<[Vec2; 3]>>>;

impl CastOrigins {
    pub(super) fn position(&self, actor: &Player, room: &Room) -> Vec2 {
        let Some(track) = self.get(&actor.pose.clip) else {
            return actor.center(room);
        };
        let index = actor.pose.frame(actor.velocity, actor.facing, track.len());
        let [pivot, x, y] = track[index];
        let (sin, cos) = f32::from(actor.pose.pitch()).to_radians().sin_cos();
        let mut offset = (pivot + x * cos + y * sin) * vec2(f32::from(actor.facing), 1.);
        if actor.pose.clip == crate::room::Clip::Swim {
            offset = Vec2::from_angle((actor.velocity.y * TILE / REFERENCE_HZ * 1.5).to_radians())
                .rotate(offset);
        }
        let mut point = actor.feet + offset;
        let cell = point.floor().as_ivec2();
        // UnitPlayer.setWeaponPos lowers only the vertical coordinate.
        if room.blocks_ray(room.tile(cell.x, cell.y)) {
            point.y = actor.feet.y + if actor.crouched { 35. } else { 75. } / TILE;
        }
        point
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled actor tracks"]
fn magic_cast_follows_the_horn_through_pose_and_facing_changes() {
    use crate::{
        room::Clip,
        vector::{actor::Motion, scene::Library},
    };
    let pack = crate::content::Pack::graphics(crate::content::TEST_ROOT).unwrap();
    let library = Library::decode(&pack.read("vector").unwrap()).unwrap();
    let origins = Motion::index(&library)
        .unwrap()
        .cast_origins(&library)
        .unwrap();
    let mut room = crate::creature::tests::arena();
    let mut actor = Player::new(vec2(4., 1.));
    // Independent samples of visualPlayer.osn.body.head.morda.konec, in pixels.
    for (clip, x, y) in [
        (Clip::Idle, 26., 73.),
        (Clip::Crouch, 39., 43.),
        (Clip::Climb, -5., 72.),
    ] {
        actor.pose.clip = clip;
        for side in [-1, 1] {
            actor.facing = side;
            let offset = (origins.position(&actor, &room) - actor.feet) * TILE;
            assert_eq!(offset.round(), vec2(f32::from(side) * x, y));
        }
    }
    // Exercise the actual mirrored animation matrices, not just the angle sign.
    for facing in [-1, 1] {
        let mut idle = Player::new(vec2(4., 3.));
        idle.pose.clip = Clip::Idle;
        idle.facing = facing;
        let level = origins.position(&idle, &room).y;
        for dy in [-5., 5.] {
            let mut looking = Player::new(idle.feet);
            looking.pose.clip = Clip::Idle;
            looking.facing = facing;
            looking.look_at(Some(looking.feet + vec2(f32::from(facing) * 6., dy)), 0.5);
            let change = origins.position(&looking, &room).y - level;
            assert!(dy * change > 0., "{facing} {dy} {change}");
        }
    }
    actor.pose.clip = Clip::Crouch;
    actor.crouched = true;
    let tip = origins.position(&actor, &room);
    let cell = tip.floor().as_ivec2();
    room.tiles[(cell.y * room.columns + cell.x) as usize].solid = true;
    assert_eq!(
        origins.position(&actor, &room),
        vec2(tip.x, actor.feet.y + 35. / TILE)
    );
}
