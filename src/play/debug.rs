//! Developer-only re-entry. Build the replacement against the installed
//! floor before retiring any live entity or touching campaign progress.
use super::*;
use crate::client::console::Notice;

pub(crate) const QUEST_HALL: &str = "debug_quests";

#[derive(Message)]
pub(crate) struct ResetRoom;

#[derive(Resource, Default, Clone)]
pub(crate) struct FullVision(pub bool);

pub(crate) fn install(app: &mut App) {
    app.init_resource::<FullVision>()
        .add_message::<Notice>()
        .add_message::<Teleport>()
        .add_systems(
            RunFixedMainLoop,
            teleport
                .before(RunFixedMainLoopSystems::BeforeFixedMainLoop)
                .run_if(on_message::<Teleport>),
        )
        .add_systems(
            FixedFirst,
            execute_targets.run_if(any_with_component::<Execute>),
        )
        .add_message::<ResetRoom>()
        .add_systems(
            RunFixedMainLoop,
            reset
                .before(RunFixedMainLoopSystems::BeforeFixedMainLoop)
                .run_if(on_message::<ResetRoom>),
        );
}

// Single-player pauses while typing. A reset retires pending executions.
#[derive(Component)]
pub(crate) struct Execute;

pub(crate) fn enemy(obj: &crate::room::Object) -> bool {
    use crate::creature::Group;
    obj.combat_target()
        && (obj.kind == Kind::Creature || obj.is_turret())
        && Group::of(obj).is_some_and(|g| g.rival(Group::Player))
}

fn execute_targets(
    mut commands: Commands,
    room: Res<Room>,
    targets: Query<(Entity, &Prop, &Position, &Health), With<Execute>>,
) {
    for (id, prop, pos, hp) in &targets {
        commands.entity(id).remove::<Execute>();
        if hp.alive() && enemy(&room.objects[prop.0]) {
            Periodic::Execute.damage(&mut commands, id, pos.0, hp.0, 100);
        }
    }
}

#[derive(Message, Clone, Copy)]
pub(crate) enum Teleport {
    Point(Vec2),
    Spawn,
    Checkpoint,
    Quests,
    Camp,
    Room(crate::room::RoomKey),
}

fn fits(room: &Room, actor: &Player, p: Vec2) -> bool {
    let size = actor.size(room);
    p.is_finite()
        && p.x >= size.x * 0.5
        && p.x + size.x * 0.5 <= room.columns as f32
        && p.y >= 0.
        && p.y + size.y <= room.rows as f32
        && room.clear_for(p, size)
}

fn destination(
    request: Teleport,
    room: &Room,
    journey: &Journey,
    actor: &Player,
) -> Option<(crate::room::RoomKey, Vec2)> {
    let (to, point) = match request {
        Teleport::Point(p) => (journey.scene.at, Some(p)),
        Teleport::Spawn => (journey.scene.at, Some(room.spawn_point()?)),
        Teleport::Checkpoint => {
            let (key, p) = journey.land.checkpoint?;
            (key, Some(p))
        }
        Teleport::Room(key) => (key, None),
        Teleport::Quests => (journey.land.region.start, None),
        Teleport::Camp => return None,
    };
    let dest = if to == journey.scene.at {
        room
    } else {
        journey.land.region.rooms.get(&to)?
    };
    let feet = if let Some(point) = point {
        point
    } else {
        dest.spawn_point()
            .filter(|&p| fits(dest, actor, p))
            .or_else(|| {
                let center = vec2(dest.columns as f32, dest.rows as f32) * 0.5;
                (1..dest.rows)
                    .flat_map(|y| (1..dest.columns).map(move |x| vec2(x as f32, y as f32)))
                    .filter(|&p| {
                        fits(dest, actor, p)
                            && !dest.clear_for(p - Vec2::Y / TILE, actor.size(dest))
                    })
                    .min_by(|a, b| {
                        a.distance_squared(center)
                            .total_cmp(&b.distance_squared(center))
                    })
            })?
    };
    fits(dest, actor, feet).then_some((to, feet))
}

fn teleport(
    mut events: MessageReader<Teleport>,
    mut notices: MessageWriter<Notice>,
    mut story: ResMut<StoryState>,
    room: Res<Room>,
    mut journey: ResMut<Journey>,
    player: crate::LocalActor<(&mut Player, &mut Position, &Vitals)>,
    mut focus: crate::LocalActor<&mut Focus>,
    mut aim: crate::LocalActor<&mut ranged::Aim>,
    mut swing: crate::LocalActor<&mut swing::Swing>,
    mut sats: crate::LocalActor<&mut sats::Sats>,
) {
    let Some(&request) = events.read().last() else {
        return;
    };
    let (mut actor, mut position, stats) = player.into_inner();
    if !story.can_travel()
        || journey.land.travel.is_some()
        || stats.health <= 0.
        || actor.fetter.is_some()
    {
        notices.write(Notice("console/unavailable"));
        return;
    }
    let land = match request {
        Teleport::Quests => Some(QUEST_HALL),
        Teleport::Camp => Some(Journey::HOME),
        _ => None,
    };
    if let Some(id) = land
        && room.region != id
    {
        journey.land.travel = Some((id.to_owned(), LandEntry::Transfer(None)));
        story.depart();
        return;
    }
    let Some((key, feet)) = destination(request, &room, &journey, &actor) else {
        notices.write(Notice("console/blocked"));
        return;
    };
    if key != journey.scene.at {
        if !journey.debug_passage(key, feet) {
            notices.write(Notice("console/unavailable"));
            return;
        }
        actor.velocity = Vec2::ZERO;
        actor.outward = Vec2::ZERO;
        notices.write(Notice("console/queued"));
        return;
    }
    focus.drop_carried();
    actor.teleport(feet);
    actor.velocity = Vec2::ZERO;
    actor.strike = None;
    position.0 = feet + Vec2::Y * actor.height(&room) * 0.5;
    aim.move_to(position.0);
    swing.move_to(position.0);
    sats.clear();
    notices.write(Notice("console/moved"));
}

struct FreshRoom {
    room: Room,
    floor: Vec<Drop>,
    color: Option<String>,
    feet: Vec2,
}

impl FreshRoom {
    fn prepare(
        atlas: &save::Atlas,
        data: &crate::pip_data::PipData,
        journey: &Journey,
        current: &Room,
        actor: &Player,
        stats: &Vitals,
    ) -> Result<Self, String> {
        let base = atlas.baseline(&current.region, journey, stats.difficulty)?;
        // Only the land entrance needs a spawn marker. Interior and trial
        // rooms use the same coordinate override as scripted travel.
        let (mut initial, mut room) =
            Journey::enter_with_triggers(base, None, &journey.campaign.read().triggers)?;
        let mut floor = initial.take_floor();
        initial.arrive_at(journey.scene.at, &mut room, &mut floor)?;
        if room.name != current.name {
            return Err("room does not match the installed floor".into());
        }
        initial.detect_metal(&room, data, stats);
        floor.extend(initial.take_floor());
        let color = initial.land.region.colors.remove(&journey.scene.at);
        room.refresh_residents(journey, false);
        let feet = room
            .safe_feet(actor.feet, actor.size(&room))
            .ok_or("no free position in the restored room")?;
        Ok(Self {
            room,
            floor,
            color,
            feet,
        })
    }
}

type LocalEntities = Or<(With<Terrain>, With<Prop>, With<Drop>, With<Transient>)>;

fn reset(
    mut commands: Commands,
    atlas: Res<save::Atlas>,
    data: Res<crate::pip_data::PipData>,
    mut journey: ResMut<Journey>,
    mut room: ResMut<Room>,
    story: Res<StoryState>,
    entities: Query<(Entity, Option<&Drop>), LocalEntities>,
    catalog: Res<Catalog>,
    mut rolls: ResMut<LootRolls>,
    real: Res<Time<Real>>,
    mut players: Query<(
        Entity,
        &PlayerId,
        &mut Player,
        &mut Position,
        &mut Vitals,
        &mut Inventory,
        &mut ranged::Aim,
        &mut swing::Swing,
        &mut sats::Sats,
        &mut vision::Vision,
    )>,
) {
    let (_, _, actor, _, stats, mut inventory, ..) = players
        .iter_mut()
        .find(|(_, id, ..)| **id == PlayerId::HOST)
        .unwrap();
    if !story.can_travel() || journey.land.travel.is_some() || stats.health <= 0. {
        commands.write_message(Notice("console/unavailable"));
        return;
    }
    let fresh = match FreshRoom::prepare(&atlas, &data, &journey, &room, &actor, &stats) {
        Ok(fresh) => fresh,
        Err(error) => {
            warn!("Could not reset room: {error}");
            commands.write_message(Notice("console/unavailable"));
            return;
        }
    };

    journey.claim_trial(
        &room,
        entities.iter().filter_map(|(_, drop)| drop),
        (&catalog, &data, &mut rolls),
        (crate::play::PlayerId::HOST, &mut inventory, &stats),
        real.elapsed(),
        &mut commands,
        fresh.feet,
    );
    for (old, _) in &entities {
        commands.entity(old).despawn();
    }
    journey.reset_visit(&room.region, fresh.color);
    *room = fresh.room;
    room.prepare_deliveries(&journey, &inventory, &catalog, &data);
    // A reset also abandons queued quest triggers. A normal transition
    // preserves them and delivers the newly entered room's pending triggers.
    commands.queue(clear_room_messages::<Trigger>);
    #[cfg(feature = "client")]
    commands.queue(crate::breakable::reset_marks);
    spawn_environment(&mut commands, &room, &journey, default());
    loot::restore_floor(&mut commands, fresh.floor);

    // Every occupant loses references to the old room. Restored terrain
    // can also cover a guest whose feet were clear before the reset.
    for (
        entity,
        id,
        mut actor,
        mut position,
        mut stats,
        mut bag,
        mut aim,
        mut swing,
        mut sats,
        mut vision,
    ) in &mut players
    {
        let feet = if *id == PlayerId::HOST {
            fresh.feet
        } else {
            room.safe_feet(actor.feet, actor.size(&room))
                .unwrap_or(fresh.feet)
        };
        actor.velocity = Vec2::ZERO;
        actor.outward = Vec2::ZERO;
        actor.strike = None;
        actor.enter_room(&room, feet, None);
        position.0 = actor.center(&room);
        stats.enter_room();
        bag.reset_primary();
        aim.move_to(position.0);
        swing.move_to(position.0);
        sats.clear();
        commands
            .entity(entity)
            .insert((crate::creature::Senses::default(), Focus::default()));
        vision.rediscover(&room, journey.scene.at, &actor);
    }
    commands.insert_resource(ranged::Flights::default());
    // The room key has not changed. Explicitly invalidate the terrain,
    // lighting, hazard and camera views that key off an ordinary load.
    commands.write_message(save::Loaded::Travel);
    commands.write_message(Notice("console/reset"));
}

#[test]
#[ignore = "requires the compiled tutorial"]
fn reset_restores_a_spent_room_but_keeps_the_character_and_neighbour() {
    use bevy::ecs::system::RunSystemOnce;
    let game = crate::content::test_game();
    let mut app = App::new();
    app.add_plugins(PlayPlugin).add_message::<Notice>();
    let region = save::install(&mut app, game).unwrap();
    let at = [3, 0, 0];
    let (mut journey, mut room) = Journey::enter(region, Some(at)).unwrap();
    let enemy = room
        .objects
        .iter()
        .position(|o| o.kind == Kind::Creature)
        .unwrap();
    let chest = room
        .objects
        .iter()
        .position(|o| o.body && !o.contents.is_empty())
        .unwrap();
    room.objects[enemy].hp = 0.;
    room.objects[chest].opened = true;
    room.objects[chest].take_loot();
    let neighbour = [2, 0, 0];
    let other = journey.land.region.rooms.get_mut(&neighbour).unwrap();
    other.tiles[0].solid = !other.tiles[0].solid;
    let solid = other.tiles[0].solid;
    journey
        .campaign
        .write()
        .triggers
        .insert("quest/test/done".into());
    journey.spotted(PlayerId::HOST, None);
    assert!(journey.discovered(&room.region));
    let data: crate::pip_data::PipData = game.decode("pip").unwrap();
    let mut stats = Vitals::new(data.physiology);
    stats.health = 37.;
    let catalog = Catalog::decode(&game.read("inventory").unwrap()).unwrap();
    let rune = catalog.find(GoodKind::Item, "retr", 0).unwrap();
    let mut bag = Inventory::default();
    bag.add_stack(rune, 3);
    let world = app.world_mut();
    let actor = Player::new(room.spawn_point().unwrap());
    let player = world.spawn((Position(actor.feet), actor, bag, stats)).id();
    let old = world.spawn(Prop(enemy)).id();
    world.insert_resource(data);
    world.insert_resource(room);
    world.insert_resource(journey);
    world.insert_resource(catalog);
    world.init_resource::<Time<Real>>();
    world.run_system_once(reset).unwrap();

    assert!(world.get::<Prop>(old).is_none());
    assert_eq!(world.get::<Vitals>(player).unwrap().health, 37.);
    assert_eq!(world.get::<Inventory>(player).unwrap().quantity(rune), 3);
    let room = world.resource::<Room>();
    assert!(room.objects[enemy].hp > 0.);
    assert!(!room.objects[chest].opened && !room.objects[chest].contents.is_empty());
    let journey = world.resource::<Journey>();
    assert_eq!(journey.scene.at, at);
    assert_eq!(journey.land.region.rooms[&neighbour].tiles[0].solid, solid);
    assert!(journey.campaign.read().triggers.contains("quest/test/done"));
    assert!(!journey.discovered(&room.region));
}

#[test]
#[ignore = "requires the compiled game"]
fn console_execution_preserves_allies_and_uses_the_death_pipeline() {
    use bevy::ecs::system::RunSystemOnce;
    let (mut world, mut strike, enemy, pos) = strike::mortal_target();
    let mut ally = world.resource::<Room>().objects[0].clone();
    ally.actor.as_mut().unwrap().player_guard = true;
    world.resource_mut::<Room>().objects.push(ally);
    let friend = world
        .spawn((Execute, Prop(1), Position(pos), Health(10.)))
        .id();
    world.entity_mut(enemy).insert(Execute);
    world.run_system_once(execute_targets).unwrap();
    strike.run(&mut world);
    assert_eq!(world.get::<Health>(friend).unwrap().0, 10.);
    assert!(!world.get::<Health>(enemy).unwrap().alive());
    assert_eq!(world.resource::<Messages<Experience>>().len(), 1);
    assert_eq!(world.resource::<Messages<Trigger>>().len(), 1);
    assert!(!world.entity(enemy).contains::<Execute>());
}

#[test]
fn teleport_validates_feet_and_room_keys() {
    let mut room = crate::creature::tests::arena();
    // The console only needs a clear body volume, even in opaque water.
    for tile in room.tiles.iter_mut().filter(|t| !t.solid) {
        tile.water = true;
        tile.opacity = 1.;
    }
    let mut journey = Journey::default();
    let player = Player::new(vec2(2., 1.));
    let point = |p| destination(Teleport::Point(p), &room, &journey, &player);
    assert!(point(vec2(2., 1.)).is_some());
    assert!(point(vec2(2., 0.)).is_none());
    assert!(point(vec2(-1., 1.)).is_none());
    assert!(point(vec2(f32::NAN, 1.)).is_none());
    let next = [1, 0, 0];
    assert!(destination(Teleport::Room(next), &room, &journey, &player).is_none());
    journey.land.region.rooms.insert(next, room.clone());
    let (key, p) = destination(Teleport::Room(next), &room, &journey, &player).unwrap();
    assert_eq!(key, next);
    assert!(fits(&room, &player, p));
    assert!(journey.debug_passage(key, p));
    assert!(!journey.debug_passage(key, p));
}
