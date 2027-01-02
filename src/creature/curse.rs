//! UnitBossNecr.castCurse places each warning independently. MagSymbol
//! samples the target only once, after its visible countdown.
use super::*;

const CURSES: [&str; 9] = [
    "stupor",
    "weak",
    "pinkcloud",
    "relat",
    "fetter",
    "sacrifice",
    "sacrifice",
    "antil",
    "antil",
];

#[derive(Component)]
#[require(crate::play::Terrain)]
pub(super) struct Glyph {
    position: Vec2,
    spell: &'static str,
    age: f32,
    shown: bool,
}

pub(crate) fn cast_curse(
    commands: &mut Commands,
    room: &Room,
    player: &Player,
    phase: u8,
    pattern: u8,
) {
    let target = player.center(room) + player.velocity * (15. / REFERENCE_HZ);
    let odd = (player.feet.x * TILE).floor() as i32 & 1 != 0;
    let delays: &[u8] = match pattern {
        2 => &[0, 4, 8, 12, 16],
        1 => &[0, 10, 20],
        _ => &[0],
    };
    let extent = vec2(room.columns as f32, room.rows as f32);
    let pad = Vec2::splat(100. / TILE).min(extent * 0.5);
    let jitter = |x, y| (vec2(fastrand::f32(), fastrand::f32()) - 0.5) * vec2(x, y);
    for &delay in delays {
        let offset = match pattern {
            2 => Vec2::X * (f32::from(delay) - 8.) * if odd { -20. } else { 20. },
            1 => jitter(50., 30.) + jitter(200., 100.),
            _ => jitter(50., 30.),
        };
        commands.spawn(Glyph {
            position: (target + offset / TILE).clamp(pad, extent - pad),
            spell: CURSES[fastrand::usize(..if phase == 2 { CURSES.len() } else { 5 })],
            age: -f32::from(delay),
            shown: false,
        });
    }
}

impl Glyph {
    fn reached(&mut self, frames: f32) -> (bool, bool) {
        // On its first step liv=20 displays the symbol. On step 19 the
        // decrement changes 2 to 1 and triggers spellCast.
        let show = !self.shown && self.age >= 0.;
        self.shown |= show;
        let resolve = self.age >= 18.;
        self.age += frames;
        (show, resolve)
    }

    fn covers(&self, feet: Vec2, height: f32) -> bool {
        // Obj.getRasst2 uses 3/4 of the player's height and half of the
        // default ten-pixel object height on the symbol side.
        let target = feet + Vec2::Y * height * 0.75;
        let center = self.position + Vec2::Y * (5. / TILE);
        target.distance_squared(center) < (100. / TILE).powi(2)
    }
}

pub(super) fn advance(
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    room: Res<Room>,
    pip: Res<PipData>,
    mut players: Query<(&mut Player, &mut Vitals, &mut crate::play::Focus)>,
    mut symbols: Query<(Entity, &mut Glyph)>,
) {
    for (entity, mut symbol) in &mut symbols {
        let (_show, resolve) = symbol.reached(time.delta_secs() * REFERENCE_HZ);
        #[cfg(feature = "client")]
        if _show {
            commands.write_message(view::Fleck {
                name: "magsymbol",
                position: symbol.position,
            });
        }
        if !resolve {
            continue;
        }
        commands.entity(entity).despawn();
        if room.protects_player() {
            continue;
        }
        for (mut player, mut vitals, mut focus) in &mut players {
            if !vitals.active() || !symbol.covers(player.feet, player.height(&room)) {
                continue;
            }
            let name = symbol.spell;
            // Effect.setEff runs these immediate changes on a refresh too.
            match name {
                "fetter" => {
                    let anchor = player.feet;
                    player.bind_fetter(anchor);
                }
                "stupor" => player.stamina = 0.,
                _ => {}
            }
            if vitals.add_effect(&pip, name, pip.timed_effects[name].seconds) {
                focus.notify(format!("eff_start/{name}"));
            }
        }
    }
}

#[test]
fn glyph_is_avoidable_after_the_warning_and_before_the_final_probe() {
    let mut glyph = Glyph {
        position: Vec2::ZERO,
        spell: "stupor",
        age: -4.,
        shown: false,
    };
    for step in 0..=22 {
        let (warning, strike) = glyph.reached(1.);
        assert_eq!(warning, step == 4);
        assert_eq!(strike, step == 22);
    }
    assert!(glyph.covers(Vec2::ZERO, 2.));
    assert!(!glyph.covers(Vec2::X * (100. / TILE), 2.));
    assert!(!glyph.covers(Vec2::Y * (50. / TILE), 2.));
}
