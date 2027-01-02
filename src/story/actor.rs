//! Story-directed movement ends before the actor's ordinary AI takes over.
use super::{Action, ActorAction, Content, StoryCommand, StoryState, StoryStep};
use crate::{
    catalog::Kind as GoodKind,
    creature::{Brain, Group, Level, LowProfile},
    motion::ControlHistory,
    pip_data::PipData,
    play::{
        Cue, Health, Journey, Prop, SpatialCue,
        ranged::{AlliedCycle, Discharge, Flights, WeaponAim},
    },
    pulse::{PulseData, PulseFx},
    room::{Kind, Object, REFERENCE_HZ, Room, TILE},
};
use avian2d::prelude::Position;
use bevy::prelude::*;

pub(crate) fn install(app: &mut App) {
    app.add_systems(
        FixedUpdate,
        (
            direct.after(StoryStep).run_if(on_message::<StoryCommand>),
            fly.before(StoryStep),
            restore.before(assist),
            assist
                .before(crate::play::AttackStep)
                .run_if(any_with_component::<Ally>),
        )
            .run_if(resource_exists::<Room>)
            .run_if(resource_exists::<Content>),
    );
}

#[cfg(feature = "client")]
pub(super) fn install_view(app: &mut App) {
    app.register_required_components::<Flight, crate::client::PreviousPose>()
        .register_required_components::<Ally, crate::client::PreviousPose>();
    app.add_systems(
        Update,
        (
            view::bind,
            view::draw
                .after(view::bind)
                .before(crate::pulse::RenderPulse),
        ),
    )
    .add_systems(
        FixedUpdate,
        view::sleep.run_if(any_with_component::<view::Patient>),
    );
}

#[derive(Component, Clone)]
pub(crate) struct Flight {
    start: Vec2,
    destination: Vec2,
    duration: f32,
    elapsed: f32,
    remove_on_arrival: bool,
}

#[derive(Component)]
pub(crate) struct Intangible;

/// UnitNPC.npcFun turns once on activation. The pose lasts for this visit
/// without changing the room's authored direction.
#[derive(Component, Clone)]
pub(crate) struct Greeting(i8);

impl Content {
    pub(crate) fn greet(&self, id: &str, dx: f32, entity: Entity, commands: &mut Commands) {
        let speaker = self.programs.speakers.get(id);
        if !speaker.is_some_and(|s| s.fixed_facing) {
            commands
                .entity(entity)
                .insert(Greeting(if dx < 0. { -1 } else { 1 }));
        }
    }
}

#[test]
#[ignore = "requires the compiled speaker table"]
fn residents_turn_once_on_greeting_unless_the_speaker_is_fixed() {
    let content = Content {
        programs: crate::content::test_game().decode("story").unwrap(),
        texts: default(),
    };
    let mut world = World::new();
    let vendor = world.spawn_empty().id();
    let clinic = world.spawn_empty().id();
    content.greet("vendor_medic", -1., vendor, &mut world.commands());
    content.greet("autodoc", -1., clinic, &mut world.commands());
    world.flush();
    assert_eq!(world.get::<Greeting>(vendor).unwrap().0, -1);
    assert!(world.get::<Greeting>(clinic).is_none());
    content.greet("vendor_medic", 1., vendor, &mut world.commands());
    world.flush();
    assert_eq!(world.get::<Greeting>(vendor).unwrap().0, 1);
}

// UnitNPC.show reveals the body and weapon until the room is reloaded.
// It does not re-enable the hidden NPC's interaction or change quest flags.
#[cfg(feature = "client")]
#[derive(Component, Clone)]
pub(crate) struct Revealed(f64);

#[cfg(feature = "client")]
impl Revealed {
    fn alpha(&self, now: f64) -> f32 {
        ((now - self.0) as f32 * REFERENCE_HZ * 0.05).clamp(0., 1.)
    }
}

// NPC.refresh describes which member of a recurring cast is currently
// present. This follows campaign flags, independent of room coordinates.
pub(crate) fn actor_present(id: &str, journey: &crate::play::Journey) -> Option<bool> {
    let flagged = |key: &str| journey.campaign.read().triggers.contains(key);
    let storm = || journey.trigger_value("storm");
    Some(match id {
        // NPC.init hides the first encounter after a visit to the base.
        // Until then, the entrance script controls when the actor appears.
        "calam" if flagged("rbl_visited") => false,
        "calam" if flagged("npc/calam") => true,
        "calam2" => storm() == 0,
        "calam3" => storm() == 1,
        "calam4" => matches!(storm(), 2 | 3),
        "calam5" => storm() == 3,
        "steel2" => !flagged("mbase_visited"),
        "steel" => storm() != 5,
        "askari" => !flagged("story_ranger"),
        "askari2" => flagged("story_ranger") && storm() == 0,
        "askari3" => storm() >= 2,
        "observer" => flagged("observer"),
        "observer2" => storm() == 2,
        "mentor" => !flagged("theend"),
        _ => return None,
    })
}

#[derive(Component, Default, Clone)]
pub(crate) struct Ally {
    target: Option<Entity>,
    weapons: [AlliedCycle; 2],
    aim: ControlHistory<f32>,
    phase: f32,
    hover: f32,
    descent: f32,
    left: bool,
}

impl Ally {
    fn new(obj: &Object) -> Self {
        let mut ally = Self {
            left: obj.actor.as_ref().is_some_and(|spec| spec.facing < 0),
            ..default()
        };
        let angle = Self::resting_aim(obj, ally.left).to_angle();
        ally.aim = ControlHistory::new(angle);
        for weapon in &mut ally.weapons {
            weapon.angle = angle;
        }
        ally
    }

    // UnitNPC.control looks 100 px ahead and 10 px above the feet at rest.
    fn resting_aim(obj: &Object, left: bool) -> Vec2 {
        vec2(
            if left { -100. } else { 100. } / TILE,
            10. / TILE - obj.size[1] * 0.5,
        )
    }

    /// UnitNPC.control acquires on one frame and attacks on subsequent
    /// frames.
    fn plan(&mut self, target: Option<(Entity, Vec2)>) -> bool {
        let acquired = target.is_some_and(|(id, _)| self.target == Some(id));
        self.target = target.map(|(id, delta)| {
            self.left = delta.x < 0.;
            id
        });
        acquired
    }

    fn descend(&mut self) {
        // Unit.forces brakes before the next hover impulse. Positive speeds
        // point down here, in source pixels per reference frame.
        if self.descent.abs() < 1. {
            self.descent = 0.;
        }
        self.hover += 0.243;
        self.descent += self.hover.cos() * 0.5;
        if self.target.is_none() && self.descent < 5. {
            self.descent += 1.;
        }
    }
}

#[test]
fn airborne_support_acquires_before_firing_and_descends_without_a_visible_target() {
    let mut ally = Ally::default();
    let target = Some((Entity::PLACEHOLDER, Vec2::X));
    assert!(!ally.plan(target));
    assert!(ally.plan(Some((Entity::PLACEHOLDER, -Vec2::X))));
    assert!(ally.left);
    for _ in 1..24 {
        ally.descend();
        assert!(ally.descent.abs() <= 0.5);
    }
    assert!(!ally.plan(None));
    ally.descend();
    assert!(ally.descent > 0.);
    assert!(!ally.plan(target));
}

// Saving is suspended during scripted entrances. An enabled, airborne
// speaker arriving from a save or a sleeping room has already been revealed.
fn restore(
    mut commands: Commands,
    room: Res<Room>,
    content: Res<Content>,
    journey: Res<Journey>,
    added: Query<(Entity, &Prop), Added<Prop>>,
) {
    for (entity, prop) in &added {
        let obj = &room.objects[prop.0];
        #[cfg(feature = "client")]
        if obj.kind == Kind::Npc
            && let Some(voice) = content
                .programs
                .voices
                .get(&obj.code)
                .or_else(|| content.programs.voices.get(&obj.id))
        {
            commands
                .entity(entity)
                .insert(crate::hud::NpcSpeech::new(voice.clone()));
        }
        if obj.kind == Kind::Npc
            && content.programs.support.contains_key(&obj.id)
            // Availability may run after this first tick. Flash restores the
            // speaker's progress even when no room-local object was saved.
            && actor_present(&obj.id, &journey).unwrap_or(obj.enabled)
            && obj.actor.as_ref().is_some_and(|spec| {
                spec.ai == "agro"
                    || (spec.flying && !obj.interactive)
                    || journey.campaign.read().triggers.contains(&format!("agro/{}", obj.code))
            })
        {
            commands.entity(entity).insert(Ally::new(obj));
        }
    }
}

type Directed<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Prop,
        &'static Position,
        Has<Intangible>,
        Option<&'static mut Flight>,
        Option<&'static mut Brain>,
        Option<&'static Greeting>,
    ),
>;

fn direct(
    mut events: MessageReader<StoryCommand>,
    mut commands: Commands,
    #[cfg(feature = "client")] fixed: Res<Time<Fixed>>,
    (state, content, mut journey): (Res<StoryState>, Res<Content>, ResMut<Journey>),
    (mut room, mut vision): (ResMut<Room>, Query<&mut crate::play::vision::Vision>),
    mut actors: Directed,
    mut player: Option<crate::LocalActor<&mut crate::motor::Player>>,
) {
    for event in events.read() {
        if let StoryCommand::Turn(direction) = event {
            if let Some(player) = player.as_mut() {
                player.facing = *direction;
                player.velocity.x += f32::from(*direction) * 3. * REFERENCE_HZ / TILE;
            }
            continue;
        }
        let StoryCommand::Actor(target, action) = event else {
            continue;
        };
        let Some((entity, prop, position, intangible, flight, brain, greeting)) = actors
            .iter_mut()
            .find(|(_, prop, ..)| room.objects[prop.0].is_script_target(target))
        else {
            continue;
        };
        let rows = room.rows as f32;
        let obj = &mut room.objects[prop.0];
        if obj.kind == Kind::Creature && *action == ActorAction::Show {
            if brain.is_some_and(|mut brain| brain.reveal_spectre()) {
                // UnitSpectre.command("show") lights its feet, not its
                // visual center. Ordinary AI detection only changes opacity.
                let feet = position.0 - Vec2::Y * obj.size[1] * 0.5;
                for mut view in &mut vision {
                    view.illuminate(&room, feet);
                }
            }
            continue;
        }
        if obj.kind != Kind::Npc {
            continue;
        }
        let [x, y] = match action {
            #[cfg(feature = "client")]
            ActorAction::Show => {
                commands
                    .entity(entity)
                    .insert(Revealed(fixed.elapsed_secs_f64()));
                continue;
            }
            ActorAction::Ai(mode) if mode == "agro" => {
                if obj.actor.as_ref().is_some_and(|spec| !spec.flying) {
                    journey
                        .campaign
                        .write()
                        .triggers
                        .insert(format!("agro/{}", obj.code));
                }
                commands.entity(entity).insert(Ally::new(obj));
                continue;
            }
            ActorAction::SetProgress(value) => {
                // UnitNPC.command("rep") updates the persistent speaker, not
                // the current dialogue or the player's quest reputation.
                journey.set_trigger(&format!("npc/{}", obj.id), &value.to_string());
                continue;
            }
            ActorAction::Fly(point) => *point,
            ActorAction::Turn(side) => {
                if let Some(actor) = &mut obj.actor {
                    actor.facing = if *side == 0 {
                        -greeting.map_or(actor.facing, |g| g.0)
                    } else {
                        *side
                    };
                }
                if greeting.is_some() {
                    commands.entity(entity).remove::<Greeting>();
                }
                continue;
            }
            ActorAction::Material(solid) => {
                if *solid {
                    commands.entity(entity).remove::<Intangible>();
                } else {
                    obj.enabled = true;
                    commands.entity(entity).insert(Intangible);
                }
                continue;
            }
            ActorAction::Remove => {
                // UnitNPC queues rem behind fly, even when both commands
                // have no script delay. Hide after reaching the destination.
                if let Some(mut flight) = flight {
                    flight.remove_on_arrival = true;
                } else {
                    obj.enabled = false;
                    #[cfg(feature = "client")]
                    commands.entity(entity).remove::<Revealed>();
                }
                continue;
            }
            _ => continue,
        };
        obj.enabled = true;
        let left = (obj.center[0] - obj.size[0] * 0.5).floor();
        let destination = if intangible {
            // UnitNPC.analiz gives an uncollidable actor an absolute
            // coordinate. It can move through walls to leave the scene.
            vec2(x as f32 + 1., rows - y as f32 + obj.size[1] * 0.5)
        } else {
            vec2(
                x as f32 + (obj.center[0] - left),
                rows - 1. - y as f32 + obj.size[1] * 0.5 + 1. / TILE,
            )
        };
        // The following camera hold provides the time for the entrance.
        // Do not delay the dialogue clock or wait an extra frame to reveal it.
        let frames = state
            .running
            .as_ref()
            .and_then(|r| content.programs.scripts[&r.script].get(r.next))
            .filter(|s| matches!(&s.action, Action::Command(StoryCommand::Actor(id, ActorAction::Show)) if id == target))
            .map(|s| f32::from(s.frames.max(1)))
            .unwrap_or_else(|| {
                // Unit.maxSpeed defaults to ten stage pixels per frame.
                (position.0.distance(destination) * TILE / 10.).max(1.)
            });
        commands.entity(entity).insert(Flight {
            start: position.0,
            destination,
            duration: frames / REFERENCE_HZ,
            elapsed: 0.,
            remove_on_arrival: false,
        });
    }
}

#[test]
#[ignore = "requires the compiled surface room and entrance program"]
fn surface_actor_progress_restores_support_until_the_camp_visit() {
    use bevy::ecs::system::RunSystemOnce;
    let game = crate::content::test_game();
    let region = crate::content::test_land("surf");
    let content = Content {
        programs: game.decode("story").unwrap(),
        texts: default(),
    };
    let (target, action) = content.programs.scripts["surfStory"]
        .iter()
        .find_map(|s| match &s.action {
            Action::Command(StoryCommand::Actor(id, a @ ActorAction::SetProgress(_))) => {
                Some((id.clone(), a.clone()))
            }
            _ => None,
        })
        .unwrap();
    let (room, index) = region
        .rooms
        .into_values()
        .find_map(|room| {
            let index = room.objects.iter().position(|o| o.uid == target)?;
            Some((room, index))
        })
        .unwrap();
    let mut world = World::new();
    let obj = &room.objects[index];
    assert!(!obj.enabled && !obj.interactive);
    let actor = world.spawn((Prop(index), Position(obj.center.into()))).id();
    world.spawn(crate::motor::Player::new(Vec2::ZERO));
    world.insert_resource(room);
    world.insert_resource(content);
    world.init_resource::<Journey>();
    world.init_resource::<StoryState>();
    world.init_resource::<Time<Fixed>>();
    world.init_resource::<Messages<StoryCommand>>();
    assert_eq!(actor_present("calam", world.resource::<Journey>()), None);
    world.write_message(StoryCommand::Actor(target, action));
    world.run_system_once(direct).unwrap();
    assert_eq!(
        actor_present("calam", world.resource::<Journey>()),
        Some(true)
    );
    world.run_system_once(restore).unwrap();
    assert!(world.get::<Ally>(actor).is_some());
    let mut journey = world.resource_mut::<Journey>();
    journey.set_trigger("rbl_visited", "1");
    assert_eq!(actor_present("calam", &journey), Some(false));
}

#[cfg(all(test, feature = "client"))]
#[test]
#[ignore = "requires the compiled command post and storm dialogue"]
fn storm_show_reveals_the_hidden_observer_without_restoring_interaction() {
    use bevy::ecs::system::RunSystemOnce;
    let game = crate::content::test_game();
    let mut region = crate::content::test_land("src");
    let mut room = region.rooms.remove(&[0, 0, 0]).unwrap();
    let mut journey = Journey::default();
    journey.set_trigger("storm", "3");
    let content = Content {
        programs: game.decode("story").unwrap(),
        texts: default(),
    };
    let target = content.programs.scripts["npc/steel/dialStorm5"]
        .iter()
        .find_map(|step| match &step.action {
            Action::Command(StoryCommand::Actor(id, ActorAction::Show)) => Some(id.clone()),
            _ => None,
        })
        .unwrap();
    let index = room.objects.iter().position(|o| o.uid == target).unwrap();
    let obj = &mut room.objects[index];
    obj.enabled = actor_present(&obj.id, &journey).unwrap();
    assert!(!obj.enabled && obj.spawns_entity());
    let mut world = World::new();
    let actor = world.spawn((Prop(index), Position(obj.center.into()))).id();
    world.spawn(crate::motor::Player::new(Vec2::ZERO));
    world.insert_resource(journey);
    world.insert_resource(content);
    world.insert_resource(room);
    world.init_resource::<StoryState>();
    world.init_resource::<Time<Fixed>>();
    world.init_resource::<Messages<StoryCommand>>();
    world.write_message(StoryCommand::Actor(target, ActorAction::Show));
    world.run_system_once(direct).unwrap();
    let reveal = world.get::<Revealed>(actor).unwrap();
    assert_eq!(reveal.alpha(0.), 0.);
    assert_eq!(reveal.alpha(20. / f64::from(REFERENCE_HZ)), 1.);
    assert!(!world.resource::<Room>().objects[index].enabled);
}

type Opponent<'a> = (
    Entity,
    &'a Prop,
    &'a Position,
    &'a Health,
    &'a Brain,
    Option<&'a LowProfile>,
);

#[derive(bevy::ecs::system::SystemParam)]
struct Assistance<'w> {
    story: Res<'w, Content>,
    profiles: Res<'w, PipData>,
    pulses: Res<'w, PulseData>,
    flights: ResMut<'w, Flights>,
}

fn assist(
    mut commands: Commands,
    fixed: Res<Time<Fixed>>,
    story: Res<StoryState>,
    mut actions: Assistance,
    mut room: ResMut<Room>,
    mut allies: Query<
        (Entity, &Prop, &mut Position, &mut Ally, Option<&Greeting>),
        Without<Flight>,
    >,
    others: Query<Opponent, Without<Ally>>,
) {
    if story.input_blocked() {
        return;
    }
    for (entity, prop, mut at, mut ally, greeting) in &mut allies {
        let obj = &room.objects[prop.0];
        if !obj.enabled {
            continue;
        }
        let Some(profiles) = actions.story.programs.support.get(&obj.id) else {
            continue;
        };
        let airborne = obj.actor.as_ref().is_some_and(|spec| spec.flying);
        let size = Vec2::from(obj.size);
        let dt = fixed.delta_secs() * REFERENCE_HZ;
        ally.phase += dt;
        if ally.phase >= 1. {
            let ally = &mut *ally;
            ally.phase -= 1.;
            let origin = at.0;
            let eye = origin + size * vec2(if ally.left { -0.25 } else { 0.25 }, 0.25);
            let visible = |(id, index, position, hp, brain, low): Opponent| {
                let other = &room.objects[index.0];
                let (center, size) = other.stance_bounds(position.0, low);
                // Unit.look tests 60% of the height. Unit.setCel then aims
                // at half height and a quarter width toward the facing side.
                let sight = center + Vec2::Y * (size.y * 0.1);
                (hp.alive()
                    && other.enabled
                    && other.kind == Kind::Creature
                    && brain.visible_for_targeting()
                    && Group::of(other).is_some_and(|group| Group::Player.rival(group))
                    && room.line_open(eye, sight))
                .then(|| (id, index.0, brain.aim_point(center, size.x)))
            };
            // Keep a visible target. Otherwise UnitNPC.findCel chooses the
            // first eligible unit in room order, independent of ECS ordering.
            let contact = ally
                .target
                .and_then(|id| others.get(id).ok())
                .and_then(visible)
                .or_else(|| others.iter().filter_map(visible).min_by_key(|c| c.1));
            let target = contact.map(|(id, _, point)| (id, point - origin));
            let was_left = ally.left;
            let acquired = ally.plan(target);
            if !airborne
                && target.is_none()
                && let Some(greeting) = greeting
            {
                ally.left = greeting.0 < 0;
            }
            let direction = target.map_or_else(|| Ally::resting_aim(obj, ally.left), |(_, d)| d);
            ally.aim.push(ally.weapons[0].angle);
            // Both attachments advance even while their owner changes targets.
            for (slot, action) in profiles.iter().enumerate() {
                let spec = &actions.profiles.ranged[&action.action][action.tier];
                let entry = &actions.profiles.entries[&GoodKind::Weapon][&action.action];
                let weapon = &mut ally.weapons[slot];
                weapon.track(spec, direction);
                let status = weapon.support(acquired, spec, entry, action.tier);
                if slot == 0 && (was_left != ally.left || status == Discharge::Fired) {
                    ally.aim = ControlHistory::new(weapon.angle);
                }
                if status == Discharge::Reload && !entry.reload_sound.is_empty() {
                    commands.write_message(SpatialCue(Cue(entry.reload_sound.clone(), 1.), origin));
                }
                if status == Discharge::Fired {
                    let angle = weapon.angle;
                    // Weapon.getBulXY falls back to the owner for an internal
                    // weapon. Sharing a rocket sprite does not add a muzzle.
                    let marker = if action.has_model {
                        actions
                            .pulses
                            .emit(&action.symbol)
                            .expect("story weapon marker")
                    } else {
                        Vec2::ZERO
                    };
                    let round = (!entry.ammo.is_empty())
                        .then(|| &actions.profiles.entries[&GoodKind::Item][&entry.ammo]);
                    actions.flights.support(
                        Level::for_object(obj),
                        action,
                        spec,
                        round,
                        marker,
                        WeaponAim::mounted(origin, angle, ally.left),
                    );
                    commands.write_message(SpatialCue(Cue(spec.sound.clone(), 1.), origin));
                    if action.has_model {
                        commands.write_message(PulseFx::Cast {
                            gunner: crate::pulse::Gunner::Resident(prop.0),
                            symbol: action.symbol.clone(),
                            at: origin,
                            angle,
                        });
                    }
                }
            }
            if airborne {
                ally.descend();
            } else {
                // A ground ally can talk between targets and keeps watch
                // after the first encounter. Only flying NPCs land and stop.
                room.objects[prop.0].interactive = contact.is_none();
            }
        }
        if !airborne {
            continue;
        }
        // Hidden enemies do not suspend landing. Flying actors pass through
        // one-way shelves and become interactive on contact with the floor.
        let feet = at.0 - Vec2::Y * (size.y * 0.5);
        let surface = room.vertical_for(feet, size, -ally.descent * dt / TILE, true);
        at.0.y = surface.y + size.y * 0.5;
        if surface.support.is_some() {
            let obj = &mut room.objects[prop.0];
            obj.interactive = true;
            if let Some(actor) = &mut obj.actor {
                actor.flying = false;
            }
            commands.entity(entity).remove::<Ally>();
        }
    }
}

fn fly(
    mut commands: Commands,
    fixed: Res<Time<Fixed>>,
    mut room: ResMut<Room>,
    mut actors: Query<(Entity, &Prop, &mut Position, &mut Flight)>,
) {
    for (entity, prop, mut at, mut flight) in &mut actors {
        flight.elapsed += fixed.delta_secs();
        let t = (flight.elapsed / flight.duration).min(1.);
        at.0 = flight.start.lerp(flight.destination, t * t * (3. - 2. * t));
        if t >= 1. {
            if flight.remove_on_arrival {
                room.objects[prop.0].enabled = false;
                #[cfg(feature = "client")]
                commands.entity(entity).remove::<Revealed>();
            }
            commands.entity(entity).remove::<Flight>();
        }
    }
}

#[cfg(feature = "client")]
mod view {
    use super::*;
    use crate::{
        catalog::Catalog,
        client::PreviousPose,
        inventory::Inventory,
        motion::control_phase,
        options::GameOptions,
        play::{Journey, Vitals},
        pulse::{Gunner, PulseOrigin},
        vector::{Artwork, actor::Frames},
    };

    #[derive(Component)]
    pub(super) struct Picture {
        source: Entity,
        start: f64,
        behind_units: bool,
        layer: Layer,
    }

    enum Layer {
        Body {
            idle: Vec<u32>,
            idle_phase: usize,
            flight: Vec<u32>,
            native: bool,
        },
        Held(u32),
        Badge {
            idle: Option<u32>,
            dialogue: u32,
            important: Vec<u32>,
            quiet: u32,
        },
    }

    #[derive(Component)]
    pub(super) struct Patient(f32);

    #[test]
    #[ignore = "requires camp and vector assets"]
    fn a_guest_can_see_the_doctor_in_a_room_without_the_host() {
        use crate::content::{Pack, TEST_ROOT, test_game, test_land};
        use bevy::render::RenderApp;

        // A detached room installs its systems before the window lends it artwork.
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            crate::story::StoryPlugin,
            crate::story::StoryView,
        ))
        .add_plugins(AssetPlugin::default())
        .init_asset::<Image>()
        .init_asset::<crate::client::FlashFill>()
        .init_resource::<crate::room::Language>()
        .init_resource::<crate::input::UiCapture>()
        .init_resource::<crate::pip::Menu>()
        .add_message::<bevy::window::WindowEvent>()
        .add_message::<crate::play::save::Loaded>()
        .insert_resource(Content::test_programs())
        .insert_resource(test_game().test_inventory().0);
        app.insert_sub_app(RenderApp, bevy::app::SubApp::new());
        crate::vector::install(&mut app, &Pack::graphics(TEST_ROOT).unwrap()).unwrap();
        let (journey, room) = Journey::enter(test_land(Journey::HOME), None).unwrap();
        let i = room
            .objects
            .iter()
            .position(|o| o.id == "vendor_medic")
            .unwrap();
        assert!(room.objects[i].enabled);
        app.insert_resource(journey)
            .insert_resource(room)
            .init_resource::<StoryState>();
        let world = app.world_mut();
        let doctor = world.spawn((Prop(i), Position::default())).id();
        world.run_schedule(Update);
        assert!(
            world
                .query::<(&Picture, &Sprite, &Visibility)>()
                .iter(world)
                .any(|(p, sprite, v)| {
                    p.source == doctor
                        && matches!(p.layer, Layer::Body { .. })
                        && *v == Visibility::Inherited
                        && sprite.custom_size.is_some()
                })
        );
    }

    // NPC.refresh keeps zzzGen set after treatment. The next sleep cue closes
    // the eyes again even if UnitNPC.openEyes was called during a conversation.
    pub(super) fn sleep(
        mut patients: Query<(&Prop, &Position, &mut Patient)>,
        mut room: ResMut<Room>,
        journey: Res<Journey>,
        story: Res<StoryState>,
        fixed: Res<Time<Fixed>>,
        mut flecks: MessageWriter<crate::creature::view::Fleck>,
    ) {
        if story.speaking() || !(journey.patient_waiting() || journey.patient_recovered()) {
            return;
        }
        for (prop, position, mut timer) in &mut patients {
            let obj = &mut room.objects[prop.0];
            if !obj.enabled {
                continue;
            }
            timer.0 -= fixed.delta_secs() * REFERENCE_HZ;
            if timer.0 <= 0. {
                timer.0 += 120.;
                obj.opened = false;
                flecks.write_batch((0..3).map(|_| crate::creature::view::Fleck {
                    name: "zzz",
                    position: position.0,
                }));
            }
        }
    }

    #[test]
    #[ignore = "requires the compiled covert camp"]
    fn treated_patient_falls_asleep_again_after_an_interaction() {
        use std::time::Duration;

        let (mut journey, entry) =
            Journey::enter(crate::content::test_land("covert"), None).unwrap();
        let mut room = if entry.name == "covert/room_0_0" {
            entry
        } else {
            let at = journey
                .land
                .region
                .rooms
                .iter()
                .find_map(|(&at, room)| (room.name == "covert/room_0_0").then_some(at))
                .unwrap();
            journey.land.region.rooms.remove(&at).unwrap()
        };
        let index = room
            .objects
            .iter()
            .position(|obj| obj.id == "patient")
            .unwrap();
        room.objects[index].enabled = true;
        room.objects[index].opened = true;
        let mut fixed = Time::<Fixed>::default();
        fixed.advance_by(Duration::from_secs_f32(1. / REFERENCE_HZ));
        let mut world = World::new();
        world.insert_resource(room);
        world.insert_resource(journey);
        world.init_resource::<StoryState>();
        world.init_resource::<Messages<crate::creature::view::Fleck>>();
        world.insert_resource(fixed);
        let patient = world
            .spawn((Prop(index), Position(Vec2::ZERO), Patient(1.5)))
            .id();
        let mut schedule = Schedule::default();
        schedule.add_systems(sleep);
        schedule.run(&mut world);
        assert_eq!(world.get::<Patient>(patient).unwrap().0, 1.5);
        world
            .resource_mut::<Journey>()
            .set_trigger("patient_tr2", "wait");
        schedule.run(&mut world);
        assert!(world.resource::<Room>().objects[index].opened);
        schedule.run(&mut world);
        assert!(!world.resource::<Room>().objects[index].opened);
        assert_eq!(
            world
                .resource::<Messages<crate::creature::view::Fleck>>()
                .len(),
            3
        );
        // A second interaction wakes Zera without clearing the sleep cycle.
        world.resource_mut::<Room>().objects[index].opened = true;
        for _ in 0..120 {
            schedule.run(&mut world);
        }
        assert!(!world.resource::<Room>().objects[index].opened);
    }

    pub(super) fn bind(
        mut commands: Commands,
        room: Res<Room>,
        art: Res<Artwork>,
        story: Res<Content>,
        fixed: Res<Time<Fixed>>,
        added: Query<(Entity, &Prop), Added<Prop>>,
    ) {
        for (source, prop) in &added {
            let obj = &room.objects[prop.0];
            if obj.kind != Kind::Npc {
                continue;
            }
            if obj.all_action == "patient" {
                commands
                    .entity(source)
                    .insert(Patient(fastrand::f32() * 120.));
            }
            let mut idle = art.track(&format!("npc/{}/stay/", obj.id));
            let native = idle.is_empty();
            if native {
                idle = art.track(&format!("npc/{}/native/", obj.id));
            }
            let flight = art.track(&format!("npc/{}/fly/", obj.id));
            if idle.is_empty() {
                warn!("Missing actor pose for {}", obj.id);
                continue;
            }
            let speaker = story.programs.speakers.get(&obj.id);
            let mut spawn = |layer| {
                let held = matches!(&layer, Layer::Held(_));
                let mut picture = commands.spawn((
                    Picture {
                        source,
                        start: fixed.elapsed_secs_f64(),
                        behind_units: speaker.is_some_and(|s| s.behind_units),
                        layer,
                    },
                    Sprite::default(),
                    Visibility::Hidden,
                ));
                if held
                    && let Some(weapon) = story
                        .programs
                        .support
                        .get(&obj.id)
                        .and_then(|slots| slots.first())
                {
                    picture.insert(PulseOrigin {
                        gunner: Gunner::Resident(prop.0),
                        symbol: weapon.symbol.clone(),
                        ..default()
                    });
                }
            };
            spawn(Layer::Body {
                // Independent blinks and gestures share the scene clock.
                idle_phase: fastrand::usize(0..idle.len()),
                idle,
                flight,
                native,
            });
            if let Some(node) = art.frames(&format!("npc/{}/held/", obj.id)).next() {
                spawn(Layer::Held(node));
            }
            let icon = art.frames(&format!("npc/{}/icon/", obj.id)).next();
            if speaker.is_some() || icon.is_some() {
                spawn(Layer::Badge {
                    idle: icon,
                    dialogue: art
                        .frames("npc/status/dial1/")
                        .next()
                        .expect("NPC status icon"),
                    important: art.track("npc/status/dial2/"),
                    quiet: art
                        .frames("npc/status/quiet/")
                        .next()
                        .expect("NPC status icon"),
                });
            }
        }
    }

    #[derive(bevy::ecs::system::SystemParam)]
    pub(super) struct Screen<'w, 's> {
        views: crate::client::WorldViews<'w, 's>,
        story: Res<'w, Content>,
        catalog: Res<'w, Catalog>,
        options: Res<'w, GameOptions>,
    }

    type Drawable<'a> = (
        Entity,
        &'a Picture,
        &'a mut Sprite,
        &'a mut Transform,
        &'a mut Visibility,
        Option<&'a mut PulseOrigin>,
    );

    pub(super) fn draw(
        mut commands: Commands,
        mut frames: Frames<512>,
        title: Option<Res<crate::client::title::Title>>,
        (room, journey, fixed): (Res<Room>, Res<Journey>, Res<Time<Fixed>>),
        screen: Screen,
        host: Option<crate::LocalActor<(&Vitals, &Inventory)>>,
        actors: Query<(
            &Prop,
            &Position,
            Option<&PreviousPose>,
            Option<&Ally>,
            Option<&Revealed>,
            Option<&Greeting>,
        )>,
        mut pictures: Query<Drawable>,
    ) {
        if title.is_some() {
            frames.clear();
            return;
        }
        let density = screen.views.density(2);
        let t = fixed.overstep_fraction();
        // Match the interpolated body position, including frames between physics steps.
        let display_time =
            fixed.elapsed_secs_f64() - f64::from(1. - t) * fixed.timestep().as_secs_f64();
        for (entity, picture, mut sprite, mut pose, mut visible, muzzle) in &mut pictures {
            let Ok((prop, position, previous, ally, reveal, greeting)) = actors.get(picture.source)
            else {
                commands.entity(entity).despawn();
                continue;
            };
            let obj = &room.objects[prop.0];
            let badge = matches!(&picture.layer, Layer::Badge { .. });
            if !obj.enabled && (reveal.is_none() || badge) {
                visible.set_if_neq(Visibility::Hidden);
                continue;
            }
            let center = PreviousPose::position(previous, position.0, t);
            // The actor profile comes from the original room on a reload.
            // A landed ally's restored interaction state wins over its
            // initial flying flag. Other airborne speakers keep hovering.
            let airborne = obj.actor.as_ref().is_some_and(|a| a.flying)
                && (ally.is_some()
                    || !obj.interactive
                    || !screen.story.programs.support.contains_key(&obj.id));
            let left = if let Some(ally) = ally {
                ally.left
            } else if let Some(greeting) = greeting {
                greeting.0 < 0
            } else {
                obj.actor.as_ref().is_some_and(|actor| actor.facing < 0)
            };
            let depth = |held| crate::client::npc_layer(picture.behind_units, prop.0, held);
            let (frame, left, height, z) = match &picture.layer {
                Layer::Body {
                    idle,
                    idle_phase,
                    flight,
                    native,
                } => {
                    let clock = (display_time - picture.start).max(0.) * f64::from(REFERENCE_HZ);
                    let scale = if *native { 1 } else { density };
                    let step = clock as usize;
                    let phase = clock.fract() as f32;
                    let frame = if airborne && !flight.is_empty() {
                        frames.cycle(flight, step, phase, scale)
                    } else if obj.all_action == "patient" {
                        // Two stopped eye poses. This is not a blink loop.
                        frames.frame(
                            idle.get(usize::from(obj.opened))
                                .copied()
                                .unwrap_or(idle[0]),
                            scale,
                        )
                    } else {
                        frames.cycle(idle, step + idle_phase, phase, scale)
                    };
                    (frame, left, 0., depth(false))
                }
                Layer::Held(node) => {
                    let hand = obj.size[1] * 0.5;
                    let angle = ally.map_or_else(
                        || Ally::resting_aim(obj, left).to_angle(),
                        |a| a.aim.angle(a.weapons[0].angle, control_phase(a.phase, t)),
                    );
                    pose.rotation = Quat::from_rotation_z(if left {
                        angle + std::f32::consts::PI
                    } else {
                        angle
                    });
                    if let Some(mut muzzle) = muzzle {
                        muzzle.origin = center;
                        muzzle.angle = angle;
                        muzzle.left = left;
                    }
                    (frames.frame(*node, density), left, hand, depth(true))
                }
                Layer::Badge {
                    idle,
                    dialogue,
                    important,
                    quiet,
                } => {
                    // A guest can see and trade with residents without the story owner here.
                    let topic = host.as_ref().and_then(|host| {
                        screen.story.topic(
                            &obj.id,
                            &journey,
                            &host.0.progress,
                            host.1,
                            &screen.catalog,
                        )
                    });
                    let node = match topic {
                        _ if !obj.interactive => None,
                        Some(c) if !c.important => Some(*dialogue),
                        Some(_) if screen.options.training => {
                            let elapsed = fixed.elapsed_secs_f64() - picture.start;
                            let step = (elapsed * f64::from(REFERENCE_HZ)) as usize;
                            Some(important[step % important.len()])
                        }
                        Some(_) => Some(*quiet),
                        None => *idle,
                    };
                    let Some(node) = node else {
                        visible.set_if_neq(Visibility::Hidden);
                        continue;
                    };
                    (frames.frame(node, density), false, 140. / TILE, 3.6)
                }
            };
            let anchor = center + Vec2::Y * (height - obj.size[1] * 0.5);
            let offset = frame.offset * vec2(if left { -1. } else { 1. }, 1.);
            sprite.image = frame.image.clone();
            sprite.custom_size = Some(frame.size);
            sprite.flip_x = left;
            sprite.color = journey.tint();
            if let Some(reveal) = reveal.filter(|_| !badge) {
                sprite.color.set_alpha(reveal.alpha(display_time));
            }
            pose.translation = anchor.extend(z) + pose.rotation * offset.extend(0.);
            visible.set_if_neq(Visibility::Inherited);
        }
    }
}
