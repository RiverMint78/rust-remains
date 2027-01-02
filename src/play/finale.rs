//! Story armor is a character state. Changing rooms and restoring a save
//! must not replay the grant, the full heal or the transformation burst.
use super::*;
use crate::pip_data::PipData;

const WEAPONS: [&str; 5] = ["a_melee", "a_fire", "a_energ", "a_expl", "a_magic"];

/// A guest joining an ongoing finale adopts its abilities, not the one-time
/// healing or the transformation effect. Crossing a room keeps that state.
pub(super) fn sync_form(
    active: bool,
    stats: &mut Vitals,
    bag: &mut Inventory,
    catalog: &Catalog,
    data: &PipData,
) {
    if stats.alicorn == active {
        return;
    }
    stats.alicorn = active;
    bag.set_alicorn(catalog, active);
    if active {
        stats.remove_effect(data, "potion_rat");
        stats.pets.dismiss();
        for name in WEAPONS {
            let id = catalog
                .find(GoodKind::Weapon, name, 0)
                .expect("story weapon");
            if bag.owned_variant(id).is_none() {
                bag.take(
                    catalog,
                    id,
                    SelectionRules {
                        action_blocked: true,
                    },
                )
                .expect("story weapon");
            }
        }
    }
    stats.update_trauma();
    stats.recalculate(data);
}

// The transformation clears timed effects, not independent spell clocks.
fn heal(stats: &mut Vitals) {
    stats.effects.clear();
    stats.addictions.clear();
    stats.radiation = 0.;
    stats.bleeding = 0.;
    stats.poison = 0.;
    stats.healing = 0.;
    stats.organs = [stats.organ_hp; 3];
    stats.blood = stats.organ_hp;
    stats.magic_health = stats.max_magic_health;
    stats.mana = Vitals::MAX_MANA;
    stats.health = stats.max_health;
}

pub(super) fn transform(
    mut events: MessageReader<StoryCommand>,
    mut commands: Commands,
    catalog: Res<Catalog>,
    data: Res<PipData>,
    mut players: Query<(&PlayerId, &mut Vitals, &mut Inventory, &Position), With<Player>>,
    companions: Query<(Entity, &summon::Shield), With<summon::pet::Pet>>,
) {
    for action in events.read() {
        match action {
            StoryCommand::Alicorn(active) => {
                for (&owner, mut stats, mut bag, pos) in &mut players {
                    if stats.alicorn == *active {
                        continue;
                    }
                    if *active {
                        if owner == PlayerId::HOST || stats.health > 0. {
                            heal(&mut stats);
                        }
                        for (pet, body) in &companions {
                            if body.owner == owner {
                                commands.entity(pet).despawn();
                            }
                        }
                        commands.write_message(PlayerEmission::Alicorn(pos.0));
                        commands.write_message(SpatialCue(Cue("al_armor".into(), 1.), pos.0));
                    }
                    sync_form(*active, &mut stats, &mut bag, &catalog, &data);
                }
            }
            StoryCommand::Armor(name) => {
                if let Some(id) = catalog.find(GoodKind::Armor, name, 0)
                    && let Some((_, _, mut bag, _)) =
                        players.iter_mut().find(|(id, ..)| **id == PlayerId::HOST)
                    && bag.worn() != Some(id)
                {
                    let _ = bag.take(
                        &catalog,
                        id,
                        SelectionRules {
                            action_blocked: true,
                        },
                    );
                    if bag.worn() != Some(id) {
                        bag.toggle_armor(&catalog, id);
                    }
                }
            }
            _ => {}
        }
    }
}

// Land.artStep counts reference frames across rooms on the same map.
pub(super) fn artillery(
    room: Res<Room>,
    journey: Res<Journey>,
    time: Res<Time<Fixed>>,
    mut remaining: Local<Option<f32>>,
    mut sounds: MessageWriter<Cue>,
    mut camera: MessageWriter<CameraImpulse>,
) {
    let Some(flag) = room.artillery.as_ref() else {
        if remaining.is_some() {
            *remaining = None;
        }
        return;
    };
    if journey.campaign.read().triggers.contains(flag) {
        return;
    }
    let clock = remaining.get_or_insert(200.);
    *clock -= time.delta_secs() * REFERENCE_HZ;
    if *clock <= 0. {
        *clock += fastrand::u16(20..1020) as f32;
        let sample = if fastrand::bool() {
            "artfire1"
        } else {
            "artfire2"
        };
        sounds.write(Cue(sample.into(), 1.));
        camera.write(CameraImpulse(vec2(10., 3.)));
    }
}

#[cfg(test)]
#[path = "../../tests/unit/play/finale.rs"]
mod tests;
