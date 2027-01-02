use super::*;

/// Only forward the stack. Its pickup script and source index belong to
/// the room where the guest found it.
#[derive(Message)]
pub(in crate::play) struct HostPickup(Id, u32);

pub(in crate::play) fn install(app: &mut App) {
    app.add_message::<HostPickup>();
    app.add_systems(FixedFirst, share_host_access.in_set(Authority::Campaign))
        .add_systems(
            FixedLast,
            give_host_pickups
                .after(journey::offscreen::step)
                .before(quests::resolve)
                .in_set(Authority::Campaign)
                .run_if(on_message::<HostPickup>),
        );
}

// Journey visits every active room. Guests can use the host's keys and
// roll a new field shop from the host's barter level even in another room.
pub(super) fn share_host_access(
    host: crate::LocalActor<(&Inventory, &Vitals)>,
    mut journey: ResMut<Journey>,
    catalog: Res<Catalog>,
    data: Res<PipData>,
    mut keys: Local<Option<Vec<Id>>>,
) {
    let party = &mut journey.campaign.write().party;
    party.host_barter = host.1.bonuses.value("barterLvl", 0.);
    let keys = keys.get_or_insert_with(|| {
        data.entries[&GoodKind::Item]
            .values()
            .filter(|entry| entry.category == "key")
            .filter_map(|entry| catalog.find(GoodKind::Item, &entry.id, 0))
            .collect()
    });
    party.host_keys.clear();
    party
        .host_keys
        .extend(keys.iter().copied().filter(|&id| host.0.quantity(id) > 0));
}

pub(super) fn give_host_pickups(
    mut pending: ResMut<Messages<HostPickup>>,
    host: crate::LocalActor<(&Player, &Vitals, &mut Inventory, &mut Focus)>,
    catalog: Res<Catalog>,
    data: Res<PipData>,
    time: Res<Time<Real>>,
    mut taken: MessageWriter<ItemTaken>,
) {
    let (player, stats, mut bag, mut focus) = host.into_inner();
    for HostPickup(id, count) in pending.drain() {
        let pickup = ItemTaken {
            owner: PlayerId::HOST,
            id,
            count,
            feet: Some(player.feet),
        };
        pickup
            .acquire(
                (&catalog, &data),
                (stats, &mut bag),
                time.elapsed(),
                &mut focus,
                Acquisition::Gift,
            )
            .expect("validated story pickup");
        taken.write(pickup);
    }
}

impl Drop {
    pub(super) fn host_pickup(
        &self,
        owner: PlayerId,
        id: Id,
        data: &PipData,
    ) -> Option<HostPickup> {
        if owner == PlayerId::HOST || self.kind != GoodKind::Item {
            return None;
        }
        // Important also marks ordinary weapons and recipes. Tradable
        // commission materials stay personal, unlike unique trial items.
        let entry = &data.entries[&self.kind][&self.id];
        let shared = matches!(self.origin, LootOrigin::TrialDelivery)
            || matches!(entry.category.as_str(), "key" | "note")
            || entry.category == "spec" && entry.sell == 0.;
        shared.then_some(HostPickup(id, self.count))
    }
}

pub(super) fn occupants(rooms: &journey::active::Rooms) -> impl Iterator<Item = Participant<'_>> {
    rooms.live.iter().flat_map(|(&key, world)| {
        let seats = &world.resource::<coop::Session>().seats;
        seats.iter().flatten().map(move |&id| {
            let player = world.entity(id).components::<RecipientReadOnly>();
            (Some(key), player)
        })
    })
}

// The campaign consumes the trigger in the source world. The player's
// shortcuts and HUD consume the receipt where the item was delivered.
impl Recipients<'_, '_> {
    pub(in crate::play) fn forward_pickups<'a>(
        &mut self,
        items: impl Iterator<Item = &'a ItemTaken>,
    ) {
        let Some(rooms) = self.rooms.as_deref_mut() else {
            return;
        };
        for item in items {
            if let Some(world) = rooms
                .live
                .values_mut()
                .find(|w| w.resource::<coop::Session>().present(item.owner))
            {
                world.write_message(item.clone());
            }
        }
    }
}
