use super::*;
#[cfg(feature = "coop")]
pub(super) mod live;
#[cfg(any(feature = "client", test))]
use crate::pip_data::{RangedSpec, TossSpec};
#[cfg(feature = "client")]
use crate::{
    creature::view::Picture,
    input::{Bindings, InputButton, InputCamera, world_point},
};

// Sats.trass used the unmodified XML radius. Match the actual player
// projectile and throw, including a blast with a secondary damage effect.
#[cfg(any(feature = "client", test))]
fn area_radius(stats: &Vitals, shot: Option<&RangedSpec>, toss: Option<&TossSpec>) -> f32 {
    let radius = toss
        .map(|s| s.radius)
        .or_else(|| shot.filter(|s| s.splash > 0.).map(|s| s.radius))
        .unwrap_or_default();
    radius * stats.bonuses.value("explRadMult", 1.) / TILE
}

#[derive(Default, PartialEq, Clone)]
pub(super) struct Analysis {
    pub level: f32,
    pub hp: f32,
    pub skin: f32,
    pub armor: f32,
    pub magic: f32,
    pub chance: f32,
}

#[derive(PartialEq, Clone)]
pub(super) struct Candidate {
    pub analysis: Option<Analysis>,
    pub entity: Entity,
    pub index: usize,
    pub center: Vec2,
    pub size: Vec2,
    pub chance: Option<f32>,
    pub(super) bounds: Rect,
}

#[derive(Default, Clone)]
pub(super) struct Screen {
    pub candidates: Vec<Candidate>,
    pub cursor: Option<Vec2>,
    hover: Option<usize>,
    spec: Option<SatsSpec>,
    proficiency: f32,
    #[cfg(feature = "client")]
    pub preview: Preview,
}

#[cfg(feature = "client")]
#[derive(Default, Clone)]
pub(super) struct Preview {
    pub origin: Vec2,
    pub speed: f32,
    pub acceleration: f32,
    pub gravity: f32,
    pub arc: Option<toss::ArcSpec>,
    pub melee: bool,
    pub radius: f32,
}

impl Screen {
    fn point_at(&mut self, point: Option<Vec2>) {
        self.cursor = point;
        self.hover = point.and_then(|p| self.candidates.iter().rposition(|u| u.bounds.contains(p)));
    }

    pub(super) fn hovered(&self) -> Option<&Candidate> {
        self.candidates.get(self.hover?)
    }

    // Sats.mOver shows the analysis even for a weapon that can only
    // mark a point. Only the red glow grants a lock in Sats.setCel.
    fn locked(&self) -> Option<&Candidate> {
        self.hovered().filter(|c| c.chance.is_some())
    }
}

#[cfg(feature = "client")]
impl Sats {
    pub(crate) fn highlight(&self, entity: Entity) -> Option<bool> {
        (self.planning && self.screen.candidates.iter().any(|c| c.entity == entity))
            .then_some(self.screen.locked().is_some_and(|c| c.entity == entity))
    }
}

// The same First-stage event pass owns inventory and S.A.T.S. so a click is
// attributed to the mode and pointer position that were current at that edge.
#[cfg(feature = "client")]
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Planner<'w, 's> {
    keys: Res<'w, Bindings>,
    aim: Query<
        'w,
        's,
        (
            &'static vision::Vision,
            &'static ranged::Aim,
            &'static swing::Swing,
        ),
    >,
    camera: InputCamera<'w, 's>,
    targets: Targets<'w, 's>,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(in crate::play) struct Targets<'w, 's> {
    room: Res<'w, Room>,
    catalog: Res<'w, Catalog>,
    data: Res<'w, PipData>,
    creatures: Res<'w, crate::creature::CreatureData>,
    origins: Res<'w, CastOrigins>,
    objects: Query<'w, 's, (Entity, Subject<'static>, Option<&'static Rotation>)>,
    actors: Query<'w, 's, &'static crate::creature::Brain>,
    mounts: Query<'w, 's, &'static crate::creature::Turret>,
    #[cfg(feature = "client")]
    pictures: Query<'w, 's, (&'static Picture, &'static Transform, &'static Sprite)>,
}

#[cfg(feature = "client")]
impl Planner<'_, '_> {
    pub(crate) fn cursor(&self, state: &mut Sats, pos: Option<Vec2>) {
        if state.planning {
            state.screen.point_at(world_point(&self.camera, pos));
        }
    }

    // In co-op the simulation plans shots from the actor's command stream.
    pub(crate) fn press(
        &mut self,
        button: InputButton,
        cursor: Option<Vec2>,
        actor: (&Player, &Inventory, &Vitals),
        (focus, state): (&mut Focus, &mut Sats),
    ) -> bool {
        let action = self.keys.0.get(&button).copied();
        if !state.planning {
            if action != Some(Action::Sats) {
                return false;
            }
            if let Some((id, screen)) = self.targets.scan(actor, self.aim.single().unwrap(), focus)
            {
                state.open(id, screen, focus);
            }
            self.cursor(state, cursor);
            return state.planning;
        }
        self.cursor(state, cursor);
        state.command(action, focus);
        true
    }
}

impl Sats {
    fn open(&mut self, id: Id, screen: Screen, focus: &mut Focus) {
        self.begin(id);
        self.screen = screen;
        focus.selected = None;
        focus.working = None;
    }

    fn command(&mut self, action: Option<Action>, focus: &mut Focus) {
        match action {
            Some(Action::Attack) => {
                let screen = &self.screen;
                if let (Some(cursor), Some(spec)) = (screen.cursor, screen.spec) {
                    let target = screen.locked();
                    let unit = target.map(|c| c.entity);
                    let point = target.map_or(cursor, |c| c.center);
                    let proficiency = screen.proficiency;
                    if !self.select(unit, point, &spec, proficiency) {
                        focus.notify("info/noOd");
                    }
                }
            }
            Some(Action::Telekinesis) => self.undo(),
            Some(Action::Interact | Action::Sats) => self.confirm(),
            _ => {}
        }
    }
}

impl Targets<'_, '_> {
    fn scan(
        &self,
        (player, bag, stats): (&Player, &Inventory, &Vitals),
        (vision, aim, swing): (&vision::Vision, &ranged::Aim, &swing::Swing),
        focus: &mut Focus,
    ) -> Option<(Id, Screen)> {
        if !permitted(&self.room, stats)
            || !stats.can_attack()
            || stats.pip_off()
            || !stats.active()
        {
            return None;
        }
        let Some((id, mut spec)) = bag
            .selected()
            .and_then(|id| Some((id, *self.data.sats_for(self.catalog.get(id))?)))
        else {
            focus.notify("info/noSats");
            return None;
        };
        if let Some((msg, item)) = unavailable(bag, stats, id, &self.catalog, &self.data) {
            focus.notify(msg).item = item;
            return None;
        }
        let def = self.catalog.get(id);
        let entry = self.data.entry(def);
        let toss = self.data.toss.get(def.name.as_ref());
        if let Some(reason) = entry.weapon_restriction(&stats.progress, toss) {
            focus.notify(reason);
            return None;
        }
        let bonus = strike::WeaponStats::new(stats, entry, toss);
        spec.cost *= bonus.cost;
        spec.precision *= bonus.precision;
        let shot = self.data.ranged_emitter(def).map(|(s, _)| s);
        let origin = if aim.primary().id == Some(id) {
            aim.primary().origin
        } else {
            // The destination weapon may not have a pose yet. Never draw
            // its preview from the outgoing weapon's last world position.
            if shot.is_some_and(|s| !s.cast.is_empty()) {
                self.origins.position(player, &self.room)
            } else {
                let ahead = player.feet + Vec2::X * f32::from(player.facing);
                ranged::anchor(player, &self.room, ahead, false, false)
            }
        };
        let melee = if spec.melee {
            let Some(weapon) = swing::weapon(&self.data, def) else {
                focus.notify("info/noSats");
                return None;
            };
            Some(swing::MeleeAim::new(&self.room, player, stats, weapon))
        } else {
            None
        };
        let chance_origin = melee.as_ref().map_or(origin, |aim| {
            if swing.id == Some(id) {
                swing.origin
            } else {
                aim.origin
            }
        });
        // UnitPlayer.detecting is also the rear reach of a melee scan.
        // Ranged S.A.T.S. uses the all-around variant of Unit.look.
        let rear = if player.in_cover() || stats.bonuses.value("stealthMult", 1.) < 0.5 {
            0.
        } else {
            crate::creature::REACH
        };
        let mut screen = Screen {
            #[cfg(feature = "client")]
            preview: Preview {
                origin: melee.as_ref().map_or(origin, |aim| aim.origin),
                speed: shot.map_or(0., |s| s.speed * bonus.speed / TILE),
                acceleration: shot.map_or(0., |s| s.acceleration / TILE),
                gravity: shot.map_or(0., |s| s.gravity / TILE),
                arc: toss.map(|s| toss::ArcSpec::new(s, &bonus)),
                melee: spec.melee,
                radius: melee
                    .as_ref()
                    .map_or_else(|| area_radius(stats, shot, toss), |aim| aim.radius),
            },
            spec: Some(spec),
            proficiency: bonus.sats_proficiency,
            ..default()
        };
        for (entity, (prop, pose, hp), rotation) in &self.objects {
            let object = &self.room.objects[prop.0];
            // Sats.getUnits checks invis, not isVis. An undiscovered mine
            // can be selected here without revealing it for normal interaction.
            if !(object.is_turret()
                || matches!(
                    object.kind,
                    Kind::Creature | Kind::Training | Kind::Snare | Kind::Mine
                ))
                || !object.direct_player_target()
            {
                continue;
            }
            let Some((center, size)) = object.impact_bounds(pose, Some(hp), None) else {
                continue;
            };
            if !spec.melee && !vision.sees_unit(center) {
                continue;
            }
            let Some(target) = self.data.targets.get(object.combat_profile()) else {
                continue;
            };
            let brain = self.actors.get(entity).ok();
            let mount = self.mounts.get(entity).ok();
            if brain.is_some_and(|b| !b.visible_for_targeting())
                || mount.is_some_and(|t| t.retracted(object))
            {
                continue;
            }
            let species = brain.and_then(|_| self.creatures.entries.get(&object.id));
            let dexter = brain
                .zip(species)
                .map_or(target.dexterity, |(brain, species)| {
                    brain.target_dexterity(&species.stats, target.dexterity)
                });
            let size = crate::physics::rotated_size(size, rotation);
            let target = center + Vec2::Y * size.y * 0.1;
            let visible = if let Some(aim) = &melee {
                // Unit.look is a visibility test, not a limit on the swing.
                let range = aim.radius * 1.2 + 100. / TILE;
                look(&self.room, player, target, range, Some(rear))
            } else {
                let visibility = if matches!(object.kind, Kind::Mine | Kind::Snare) {
                    trap_visibility(object)
                } else if species.is_some_and(|s| s.stats.slime) {
                    TRAP_VISIBILITY
                } else {
                    1000.
                };
                ranged_look(
                    &self.room,
                    player,
                    target,
                    spec.vision,
                    visibility,
                    brain.map_or_else(
                        || mount.map_or(0., |turret| turret.demask()),
                        |b| b.demask(),
                    ),
                )
            };
            if !visible {
                continue;
            }
            let feet = center - Vec2::Y * size.y * 0.5;
            let bounds = Rect::from_center_size(center, size);
            #[cfg(feature = "client")]
            let bounds = self
                .pictures
                .iter()
                .find(|(pic, _, _)| pic.0 == entity)
                .and_then(|(_, tr, sprite)| Picture::bounds(tr, sprite))
                .unwrap_or(bounds);
            let training = object.kind == Kind::Training;
            let analysis = (training || stats.bonuses.value("modAnalis", 0.) > 0.).then(|| {
                let mut result = Analysis {
                    hp: hp.0,
                    skin: if training { object.passive_skin() } else { 0. },
                    ..default()
                };
                if let (Some(brain), Some(species)) = (brain, species) {
                    let spec = &species.stats;
                    result.level = brain.combat_level();
                    let scale = spec.armor_scale(result.level);
                    result.skin = spec.scaled_skin(result.level, object.hero_type());
                    if brain.armor_health().is_some() {
                        result.armor = spec.armor * scale;
                        result.magic = spec.magic_armor * scale;
                        result.chance = spec.armor_chance;
                    }
                } else if let Some(turret) = mount
                    && let Some(spec) = self.creatures.turrets.get(&object.id)
                {
                    let (level, intact) = turret.armor_state();
                    result.level = level;
                    if intact {
                        let scale = 1. + level * 0.1;
                        result.armor = spec.armor * scale;
                        result.magic = spec.magic_armor * scale;
                        result.chance = spec.armor_chance;
                    }
                }
                result
            });
            screen.candidates.push(Candidate {
                analysis,
                entity,
                index: prop.0,
                center,
                size,
                bounds,
                chance: (!spec.hide_chance).then(|| {
                    spec.chance(
                        chance_origin.distance(feet),
                        size.y,
                        dexter,
                        bonus.sats_proficiency,
                        bonus.skill,
                        bonus.mazil,
                    )
                }),
            });
        }
        Some((id, screen))
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires the compiled equipment and perk tables"]
fn pistol_range_and_sats_estimate_distinguish_proficiency_from_perks() {
    let data = &crate::content::PIP;
    let mut stats = Vitals::new(data.physiology);
    stats.progress.skills.insert("smallguns".into(), 20);
    stats.progress.perks.insert("pistol".into(), 1);
    stats.progress.perks.insert("mathlogic".into(), 2);
    stats.recalculate(data);
    let bonus = strike::WeaponStats::new(&stats, &data.entries[&GoodKind::Weapon]["r32"], None);
    let mut spec = data.sats["r32"][0];
    assert_eq!(
        data.ranged["r32"][0].precision * bonus.nominal_precision,
        10.
    );
    spec.precision *= bonus.precision;
    assert_eq!(
        spec.chance(30., 2., 0.9, bonus.sats_proficiency, bonus.skill, 0.),
        0.5
    );
    assert_eq!(spec.cost * bonus.cost / bonus.sats_proficiency, 18.);
}

#[test]
#[ignore = "requires the compiled equipment and perk tables"]
fn sats_previews_explosive_and_secondary_effect_radii_with_and_without_zona() {
    let data = &crate::content::PIP;
    let mut stats = Vitals::new(data.physiology);
    for (learned, scale) in [(false, 1.), (true, 1.25)] {
        if learned {
            stats.progress.perks.insert("zona".into(), 1);
            stats.recalculate(data);
        }
        assert_eq!(area_radius(&stats, Some(&data.ranged["r32"][0]), None), 0.);
        for id in ["mlau", "incin", "fireball"] {
            let shot = &data.ranged[id][0];
            assert_eq!(
                area_radius(&stats, Some(shot), None),
                shot.radius * scale / TILE
            );
        }
        for id in ["grenade", "gasgr", "acidgr", "molotov"] {
            let toss = &data.toss[id];
            assert_eq!(
                area_radius(&stats, None, Some(toss)),
                toss.radius / TILE * scale
            );
        }
    }
}
