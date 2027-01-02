//! The authority can open a shop for a player without a window or a menu.
//! Reopening discards the visitor's local copy and reads today's stock.
use super::*;
use crate::{
    motor::Player,
    play::{
        ItemTaken, TargetBody, Trigger,
        items::{can_manage, report_items},
    },
    story::StoryState,
};

enum Order {
    Transfer(Side, u32),
    Repair,
}

impl Trade {
    pub fn visit(world: &mut World, player: Entity, vendor: Entity) -> bool {
        world
            .run_system_cached_with(visit, (player, vendor))
            .unwrap()
    }

    pub fn close(world: &mut World, player: Entity) {
        world.entity_mut(player).remove::<Trade>();
    }

    pub fn available(&self, id: Id) -> u32 {
        self.quotes.get(&id).map_or(0, |q| q.available)
    }

    pub fn buy(world: &mut World, player: Entity, id: Id, count: u32) -> Result<u32, &'static str> {
        world
            .run_system_cached_with(order, (player, id, Order::Transfer(Side::Buy, count)))
            .unwrap()
    }

    /// Charge the visitor for as much repair as they can afford.
    pub fn repair(world: &mut World, player: Entity, id: Id) -> Result<u32, &'static str> {
        world
            .run_system_cached_with(order, (player, id, Order::Repair))
            .unwrap()
    }

    pub fn sell(
        world: &mut World,
        player: Entity,
        id: Id,
        count: u32,
    ) -> Result<u32, &'static str> {
        world
            .run_system_cached_with(order, (player, id, Order::Transfer(Side::Sell, count)))
            .unwrap()
    }
}

fn visit(
    In((player, vendor)): In<(Entity, Entity)>,
    mut commands: Commands,
    players: Query<(&PlayerId, &Player, &Inventory, &Vitals)>,
    vendors: Query<TargetBody>,
    c: ItemData,
    story: Res<StoryState>,
    content: Option<Res<crate::story::Content>>,
) -> bool {
    let Ok((&owner, actor, bag, stats)) = players.get(player) else {
        return false;
    };
    let Some(seller) = c.service(&vendors, vendor, Some((owner, actor, stats))) else {
        return false;
    };
    let Some(shop) = seller.shop() else {
        return false;
    };
    if !can_manage(bag, stats, Some((owner, &story))) || !shop.retail() {
        return false;
    }
    // The host has to finish the speaker's current conversation first.
    // Guests never start the host's dialogue.
    if owner == PlayerId::HOST
        && (story.owner_busy(&seller.code)
            || content.as_ref().is_some_and(|story| {
                story
                    .conversation(&seller.id, &c.journey, &stats.progress, bag, &c.catalog)
                    .is_some()
            }))
    {
        return false;
    }
    let request = OpenTrade(vendor, shop, owner);
    let Some(mut trade) = Trade::open(request, seller, &c, stats, &mut commands) else {
        return false;
    };
    trade.quote(&c, bag, stats);
    commands.entity(player).insert(trade);
    true
}

fn order(
    In((player, id, request)): In<(Entity, Id, Order)>,
    mut commands: Commands,
    mut players: Query<(
        &PlayerId,
        &mut Trade,
        &mut Inventory,
        &mut Vitals,
        &mut Focus,
    )>,
    vendors: Query<TargetBody>,
    c: ItemData,
    story: Res<StoryState>,
    clock: Res<Time<Real>>,
    items: MessageWriter<ItemTaken>,
    triggers: MessageWriter<Trigger>,
) -> Result<u32, &'static str> {
    let (&owner, mut trade, mut bag, mut stats, mut focus) =
        players.get_mut(player).map_err(|_| "info/noAct")?;
    if !can_manage(&bag, &stats, Some((owner, &story))) || !trade.valid_for(&c, &vendors, owner) {
        return Err("info/noAct");
    }
    let Order::Transfer(side, count) = request else {
        return Ok(trade.pay_repair(&c, &mut bag, &mut stats, id, &mut commands));
    };
    let stats = &*stats;
    trade.side = side;
    if let Some(q) = trade.current_quote(id, &c, &bag, stats) {
        trade.quotes.insert(id, q);
        let caps = c.count(&bag, "money");
        trade.select(&c.catalog, id, Selection::Add(count), caps);
    }
    let quantity = trade.basket.get(&id).copied().unwrap_or(0);
    let mut received = Vec::new();
    let result = trade.transact(
        &c,
        &mut bag,
        stats,
        clock.elapsed(),
        &mut commands,
        &mut received,
        &mut focus,
    );
    trade.clear();
    // Buying a weapon can also remove the matching plans and variants.
    trade.side = Side::Buy;
    trade.quote(&c, &bag, stats);
    let tables = (&*c.catalog, &*c.data);
    report_items(trade.owner, received, tables, items, triggers);
    Ok(if result? { quantity } else { 0 })
}
