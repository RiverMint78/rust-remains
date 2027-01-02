//! UnitPlayer.control uses medicine before locomotion. A weapon selected
//! by a number key replaces the hand only after the current attack.
use super::*;
use crate::{
    input::{Action, Controls},
    inventory::quick::{QuickItems, QuickSlot},
    play::{DispatchShortcuts, ItemTaken, UseItems, UseShortcut, sats::Sats},
    story::{StoryState, StoryStep},
};
use SelectionSource::Ordinary;

#[derive(Message)]
struct Equip(Entity, Id, ItemUse);

pub(in crate::play) fn install(app: &mut App) {
    #[cfg(feature = "client")]
    app.register_required_components::<Inventory, crate::pip::Selector>()
        .add_message::<crate::pip::OpenPanel>()
        .add_message::<crate::pip::OpenTrade>()
        .add_message::<crate::pip::OpenReturnRune>();

    app.add_message::<Equip>()
        .add_systems(Startup, resolve)
        .add_systems(
            FixedUpdate,
            (
                use_shortcut.after(DispatchShortcuts).in_set(UseItems),
                equip
                    .after(StoryStep)
                    .after(UseItems)
                    .run_if(on_message::<Equip>),
                pickup.after(StoryStep).run_if(on_message::<ItemTaken>),
            )
                .run_if(resource_exists::<QuickItems>),
        );
}

fn resolve(mut commands: Commands, catalog: Res<Catalog>, data: Res<PipData>) -> Result {
    commands.insert_resource(QuickItems::resolve(&catalog, &data)?);
    Ok(())
}

fn pickup(
    mut pickups: MessageReader<ItemTaken>,
    c: ItemData,
    items: Res<QuickItems>,
    time: Res<Time<Real>>,
    mut players: Query<(&PlayerId, &mut QuickSlot)>,
) {
    for pickup in pickups.read() {
        if c.entry(pickup.id).refresh_quick
            && let Some((_, mut quick)) = players.iter_mut().find(|(id, _)| **id == pickup.owner)
        {
            quick.pickup(&items, pickup.id, time.elapsed_secs_f64());
        }
    }
}

fn equip(
    mut events: MessageReader<Equip>,
    story: Res<StoryState>,
    mut io: ItemEffects,
    c: ItemData,
    mut players: Query<(
        &PlayerId,
        &Player,
        &mut Inventory,
        &mut Vitals,
        &mut Focus,
        &mut Sats,
    )>,
) {
    for &Equip(actor, id, action) in events.read() {
        if let Ok((&owner, player, mut bag, mut stats, mut focus, mut sats)) =
            players.get_mut(actor)
            && !story
                .for_actor(owner)
                .is_some_and(StoryState::input_blocked)
            && let Activation::Painted = io.activate(
                &c,
                (id, action),
                (owner, player),
                &mut bag,
                &mut stats,
                &mut focus,
            )
            && sats.queued() > 0
        {
            sats.clear();
        }
    }
}

#[derive(SystemParam)]
struct Shortcuts<'w, 's> {
    events: MessageReader<'w, 's, UseShortcut>,
    equipment: MessageWriter<'w, Equip>,
    items: Res<'w, QuickItems>,
}

fn use_shortcut(
    input: Shortcuts,
    story: Res<StoryState>,
    mut io: ItemEffects,
    #[cfg(feature = "client")] mut selectors: Query<&mut crate::pip::Selector>,
    #[cfg(feature = "client")] atlas: Option<Res<crate::play::save::Atlas>>,
    c: ItemData,
    mut actors: Query<(
        Entity,
        &PlayerId,
        &Controls,
        &Player,
        &mut Inventory,
        &mut Vitals,
        &mut QuickSlot,
        &mut Sats,
        &mut Focus,
    )>,
) {
    let Shortcuts {
        mut events,
        mut equipment,
        items,
    } = input;
    let taps = events
        .read()
        .copied()
        .collect::<smallvec::SmallVec<[_; 2]>>();
    for (actor, &owner, controls, player, mut bag, mut stats, mut quick, mut sats, mut focus) in
        &mut actors
    {
        let (bag, stats) = (&mut bag, &mut stats);
        let now = io.real.elapsed_secs_f64();
        if quick.is_added() && quick.selected(&items).is_none() {
            quick.cycle(&items, bag, false, now);
        }
        let blocked = story
            .for_actor(owner)
            .is_some_and(StoryState::input_blocked)
            || player.cover_blocks_actions(controls)
            || bag.rat_form()
            || !stats.active();
        #[cfg(feature = "client")]
        if blocked || taps.iter().any(|tap| tap.1 == actor) {
            let mut selector = selectors.get_mut(actor).unwrap();
            selector.close();
        }
        if blocked {
            continue;
        }
        for &UseShortcut(slot, _) in taps.iter().filter(|tap| tap.1 == actor) {
            let Some(id) = bag.slot(slot) else { continue };
            // Inventory::slot already resolves a bound spell book to its cast.
            let (id, action) = c.data.item_use(&c.catalog, id, Ordinary);
            if matches!(action, ItemUse::Weapon(_) | ItemUse::Paint) {
                // A simultaneous trigger spends its click cancelling the queue
                // in Aim::primary_input, before changeWeapon in UnitPlayer.control.
                // Otherwise cancel now so actions cannot fire the next order.
                if !controls.attacking() && sats.queued() > 0 {
                    sats.clear();
                }
                equipment.write(Equip(actor, id, action));
            } else {
                let _result =
                    io.activate(&c, (id, action), (owner, player), bag, stats, &mut focus);
                #[cfg(feature = "client")]
                match _result {
                    Activation::ConfirmReturn
                        if atlas
                            .as_ref()
                            .is_some_and(|a| c.confirm_return(a, bag, &mut focus)) =>
                    {
                        io.commands
                            .write_message(crate::pip::OpenReturnRune(owner, id));
                    }
                    Activation::OpenStation(station) => {
                        io.commands
                            .write_message(crate::pip::OpenPanel::portable(owner, id, station));
                    }
                    _ => {}
                }
            }
        }
        let next = controls.pressed(Action::ItemNext);
        if next || controls.pressed(Action::ItemPrevious) {
            quick.cycle(&items, bag, !next, now);
        }
        if controls.pressed(Action::UseItem)
            && let Some(id) = quick.request(&items, bag, now)
        {
            let request = c.data.item_use(&c.catalog, id, Ordinary);
            io.activate(&c, request, (owner, player), bag, stats, &mut focus);
        }
        // UnitPlayer.control checks both quick actions independently of slots.
        for (action, remedy) in [
            (Action::QuickHeal, Remedy::Health),
            (Action::QuickMana, Remedy::Mana),
        ] {
            if controls.pressed(action) {
                io.treat(&c, remedy, (owner, player, bag, stats), &mut focus);
            }
        }
        if bag.is_changed() && quick.spent(&items, bag) {
            quick.cycle(&items, bag, false, now);
        }
    }
}
