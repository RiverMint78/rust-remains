//! In-process clients share the same authority, on desktop or in a headless test.
use super::*;

/// Tests that control delivery themselves can install just CoopPlugin.
pub fn local_players(players: usize) -> impl Plugin {
    move |app: &mut App| {
        app.add_plugins(CoopPlugin { players })
            .add_systems(PostStartup, connect);
        install(app);
    }
}

pub(crate) fn install(app: &mut App) {
    app.add_systems(FixedFirst, transmit).add_systems(
        FixedLast,
        (|story: Res<StoryState>| story.game_over())
            .pipe(capture)
            .pipe(acknowledge)
            .run_if(snapshot_due)
            .after(finish_step),
    );
}

/// The factory is populated at startup. A campaign first replaces the
/// initial actor and imports all characters, then takes the same snapshot.
pub(crate) fn connect(world: &mut World) {
    let initial = snapshot(world);
    world.resource_scope(|world, session: Mut<Session>| {
        for &entity in session.seats.iter().flatten() {
            // Joining mid-game must not reset a teammate's pending commands.
            if world.get::<Client>(entity).is_some() {
                continue;
            }
            let id = *world.get::<PlayerId>(entity).unwrap();
            world
                .entity_mut(entity)
                .insert(Client::new(id, initial.clone()));
        }
    });
}

fn transmit(mut seats: Query<(&mut Client, &mut Inbox)>) {
    for (mut client, mut inbox) in &mut seats {
        let cursor = client.cursor;
        if client.advance(cursor).number.is_multiple_of(BATCH) {
            for input in client.recent() {
                inbox.accept(input);
            }
        }
    }
}

fn snapshot_due(
    clients: Query<(&Client, &Inbox)>,
    game: Res<Session>,
    story: Res<StoryState>,
) -> bool {
    clients.iter().any(|(client, inbox)| {
        story.game_over()
            || inbox.visit != client.avatar().visit
            || game.tick - client.state().tick >= 2 * BATCH
    })
}

fn acknowledge(
    In(state): In<Arc<Snapshot>>,
    mut clients: Query<&mut Client>,
    campaign: Option<Res<journey::active::CampaignStep>>,
) {
    for mut client in &mut clients {
        if client.seat() != PlayerId::HOST || !campaign.as_ref().is_some_and(|s| s.departing()) {
            // An arriving guest may have been sampled in its old room at
            // this same tick. The local room now owns the seat.
            client.reconcile(state.clone());
        }
    }
}
