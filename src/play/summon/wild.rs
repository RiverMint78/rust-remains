//! UnitPhoenix is perched on an existing support. Feeding it is a held
//! interaction, separate from using a cookie on an owned companion.
use super::*;
use crate::pip_data::PipData;

const QUEST: &str = "tamePhoenix";
const TAMED: &str = "pet_phoenix";
const HALF: f32 = 19. / TILE;
const PERCH_GAP: f32 = 1. / TILE;

#[derive(Component, Clone)]
pub(crate) struct Wild {
    pub(crate) feet: Vec2,
    pub(super) facing: i8,
    perch: Entity,
    owner: String,
    falling: f32,
}

impl Wild {
    pub(crate) fn bounds(&self) -> Rect {
        Rect::from_center_size(self.feet + Vec2::Y * HALF, Vec2::splat(HALF * 2.))
    }

    pub(in crate::play) fn observe(&self, commands: &mut Commands, journey: &mut Journey) {
        if !journey.campaign.read().defeats.contains_key("phoenix") {
            journey.campaign.write().defeats.insert("phoenix".into(), 0);
        }
        if !journey.campaign.read().triggers.contains(QUEST) {
            commands.write_message(quests::Change::Start(QUEST.into()));
        }
    }

    pub(in crate::play) fn feed(
        &self,
        commands: &mut Commands,
        room: &Room,
        journey: &mut Journey,
        data: &PipData,
        catalog: &Catalog,
        bag: &mut Inventory,
    ) {
        if journey.campaign.read().triggers.contains(TAMED)
            || journey.campaign.read().triggers.contains(&self.owner)
        {
            return;
        }
        let Some((count, required)) = data
            .quests
            .iter()
            .find(|q| q.id == QUEST)
            .and_then(|q| q.stages.first())
            .and_then(|s| s.progress(&journey.campaign.read(), catalog, bag))
        else {
            return;
        };
        let fed = catalog
            .find(GoodKind::Item, "radcookie", 0)
            .is_some_and(|cookie| bag.consume_one(cookie));
        if fed {
            commands.write_message(quests::Change::Count("tame_ph".into()));
            if count + 1 >= required {
                journey.campaign.write().triggers.insert(TAMED.into());
                commands.write_message(StoryRequest::Script {
                    id: QUEST.into(),
                    owner: self.owner.clone(),
                });
                return;
            }
            // Mark the perch, not the room or its underlying container.
            // Generated room names already include the expedition seed.
            journey.campaign.write().triggers.insert(self.owner.clone());
        }
        commands.write_message(StoryRequest::Message {
            id: if fed { "phoenixFeed2" } else { "phoenixFeed1" }.into(),
            down: (room.rows as f32 - self.feet.y) * TILE < 300.,
        });
    }
}

fn owner(room: &Room, index: usize) -> String {
    format!("perch/{}/{index}", room.name)
}

pub(crate) fn present(room: &Room, journey: &Journey) -> bool {
    !journey.campaign.read().triggers.contains(TAMED)
        && room.objects.iter().enumerate().any(|(i, o)| {
            o.phoenix
                && o.enabled
                && !o.broken
                && !journey.campaign.read().triggers.contains(&owner(room, i))
        })
}

pub(in crate::play) fn place(
    commands: &mut Commands,
    room: &Room,
    journey: &Journey,
    index: usize,
    perch: Entity,
    center: Vec2,
) {
    let obj = &room.objects[index];
    // Avian starts the perch at its settled position, which can differ
    // from the authored centre by more than the bird's ground tolerance.
    let feet = center + Vec2::Y * (obj.size[1] * 0.5 + PERCH_GAP);
    let owner = owner(room, index);
    // During a reload the old journey is still in the world until the
    // room's deferred commands finish. Consult the incoming journey here.
    if journey.campaign.read().triggers.contains(TAMED)
        || journey.campaign.read().triggers.contains(&owner)
    {
        return;
    }
    commands.spawn((
        Terrain,
        Health(1.),
        Wild {
            feet,
            facing: 1,
            perch,
            owner,
            falling: 0.,
        },
    ));
}

pub(super) fn update(
    mut commands: Commands,
    mut events: MessageReader<StoryCommand>,
    (time, room): (Res<Time<Fixed>>, Res<Room>),
    mut journey: ResMut<Journey>,
    mut players: Query<(&PlayerId, &Player, &mut Vitals, &mut Focus)>,
    supports: Query<(&Prop, &Position, Option<&LinearVelocity>)>,
    mut birds: Query<(Entity, &mut Wild, &Health)>,
) {
    let tame = events.read().find_map(|cmd| match cmd {
        StoryCommand::Tame(owner) => Some(owner.as_str()),
        _ => None,
    });
    // The script can resume after the old room and its perch were unloaded.
    // Only the first spawn position depends on the original bird.
    if let Some(owner) = tame
        && let Some((_, _, mut stats, mut focus)) =
            players.iter_mut().find(|p| *p.0 == PlayerId::HOST)
    {
        stats.call_pet(pet::Kind::Phoenix, &room, &mut focus);
        if stats.pets.selected == Some(pet::Kind::Phoenix) {
            stats.pets.tame_at = birds
                .iter()
                .find(|(_, b, _)| b.owner == owner)
                .map(|(_, b, _)| b.feet);
        }
    }
    let feeding = journey.campaign.read().triggers.contains(TAMED);
    for (entity, mut bird, health) in &mut birds {
        if feeding && tame.is_none() {
            // The last bird is the owner of the pending conversation.
            continue;
        }
        if let Some((_, player, _, focus)) = players
            .iter()
            .filter(|p| p.3.selected == Some(entity))
            .min_by_key(|p| (p.3.working.is_none(), *p.0))
        {
            bird.observe(&mut commands, &mut journey);
            if focus.working.is_some() {
                bird.facing = if player.feet.x < bird.feet.x { -1 } else { 1 };
            }
        }
        let support = supports.get(bird.perch).ok();
        let moving = support
            .and_then(|(_, _, v)| v)
            .is_some_and(|v| v.x.abs() * TILE > REFERENCE_HZ);
        let settled = support.is_some_and(|(p, pos, _)| {
            let obj = &room.objects[p.0];
            !obj.broken
                && obj.enabled
                && (pos.x - bird.feet.x).abs() < obj.size[0] * 0.5
                && (pos.y + obj.size[1] * 0.5 + PERCH_GAP - bird.feet.y).abs() <= 1. / TILE
        });
        if settled {
            bird.falling = 0.;
        } else {
            bird.falling += time.delta_secs() * REFERENCE_HZ;
        }
        if !feeding
            && !moving
            && health.alive()
            && bird.falling < 3.
            && !journey.campaign.read().triggers.contains(&bird.owner)
        {
            continue;
        }
        for (.., mut focus) in &mut players {
            focus.forget(entity);
        }
        if !feeding && !journey.campaign.read().triggers.contains(&bird.owner) {
            journey
                .campaign
                .write()
                .defeats
                .entry("phoenix".into())
                .or_default();
            journey.campaign.write().triggers.insert(bird.owner.clone());
        }
        #[cfg(feature = "client")]
        commands.write_message(crate::creature::view::SummonBurst::Phoenix(
            bird.bounds().center(),
        ));
        commands.entity(entity).despawn();
    }
}

#[test]
#[ignore = "requires compiled quest and inventory data"]
fn five_feedings_open_one_conversation_and_award_the_quest_once() {
    use bevy::ecs::system::RunSystemOnce;
    let (catalog, data) = crate::content::test_game().test_inventory();
    let cookie = catalog.find(GoodKind::Item, "radcookie", 0).unwrap();
    let mut app = App::new();
    let player = app
        .world_mut()
        .spawn((
            Player::new(Vec2::ZERO),
            Inventory::default(),
            Vitals::new(data.physiology),
        ))
        .id();
    app.insert_resource(data)
        .insert_resource(catalog)
        .insert_resource(Room::test_grid(6, 5))
        .init_resource::<Journey>()
        .init_resource::<Time<Real>>()
        .init_resource::<Time<Fixed>>()
        .add_message::<StoryCommand>()
        .add_message::<StoryRequest>()
        .add_message::<quests::Change>()
        .add_message::<ItemTaken>()
        .add_message::<Cue>()
        .add_message::<Experience>()
        .add_systems(Update, quests::resolve);
    for i in 0..=5 {
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands,
                      room: Res<Room>,
                      mut journey: ResMut<Journey>,
                      data: Res<PipData>,
                      catalog: Res<Catalog>,
                      mut bag: crate::LocalActor<&mut Inventory>| {
                    let bird = Wild {
                        feet: Vec2::ZERO,
                        facing: 1,
                        perch: Entity::PLACEHOLDER,
                        owner: format!("perch/{i}"),
                        falling: 0.,
                    };
                    bird.observe(&mut commands, &mut journey);
                    if i > 0 {
                        bag.take(&catalog, cookie, default()).unwrap();
                    }
                    bird.feed(
                        &mut commands,
                        &room,
                        &mut journey,
                        &data,
                        &catalog,
                        &mut bag,
                    );
                    assert_eq!(bag.quantity(cookie), 0);
                    assert_eq!(journey.campaign.read().triggers.contains(TAMED), i == 5);
                },
            )
            .unwrap();
        app.update();
        let requests: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<StoryRequest>>()
            .drain()
            .collect();
        match requests.as_slice() {
            [StoryRequest::Message { id, .. }] if i < 5 => assert_eq!(
                id,
                if i == 0 {
                    "phoenixFeed1"
                } else {
                    "phoenixFeed2"
                }
            ),
            [StoryRequest::Script { id, owner }] if i == 5 => {
                assert_eq!(id, QUEST);
                assert_eq!(owner, "perch/5");
            }
            _ => panic!("expected one story request at feeding {i}"),
        }
    }
    for _ in 0..2 {
        app.world_mut()
            .write_message(quests::Change::Stage(QUEST.into(), 2));
    }
    app.update();
    let xp: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<Experience>>()
        .drain()
        .map(|e| e.amount)
        .collect();
    assert_eq!(xp, [10000]);

    // A room transition can have removed the bird before the dialogue ends.
    app.world_mut()
        .write_message(StoryCommand::Tame("perch/5".into()));
    app.world_mut().run_system_once(update).unwrap();
    let pets = &app.world().get::<Vitals>(player).unwrap().pets;
    assert_eq!(pets.selected, Some(pet::Kind::Phoenix));
    assert!(pets.tame_at.is_none());
}
