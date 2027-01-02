//! GUI.showSelector opens on the current entry. Only further scrolls change it.
use super::*;
use crate::{client::UiFont, room::REFERENCE_HZ};

#[derive(Component, Default, Clone)]
pub(crate) struct Selector {
    rows: Vec<Id>,
    index: usize,
    ammo_for: Option<Id>,
    deadline: f64,
    dirty: bool,
}

impl Selector {
    pub(super) fn active(&self) -> bool {
        !self.rows.is_empty()
    }

    pub(crate) fn showing_gear(&self) -> bool {
        !self.rows.is_empty() && self.ammo_for.is_none()
    }

    pub(crate) fn showing_ammo(&self) -> bool {
        !self.rows.is_empty() && self.ammo_for.is_some()
    }

    pub(crate) fn close(&mut self) {
        if !self.rows.is_empty() {
            self.rows.clear();
            self.dirty = true;
        }
    }

    fn scroll(
        &mut self,
        catalog: &Catalog,
        data: &PipData,
        (bag, stats): (&Inventory, &Vitals),
        down: bool,
        shifted: bool,
        now: f64,
    ) {
        if self.rows.is_empty() {
            self.ammo_for = None;
            let current = if shifted {
                let Some(id) = bag.selected() else { return };
                let def = catalog.get(id);
                let entry = data.entry(def);
                if entry.magazine(def.variant).capacity == 0
                    || entry.charge_ticks != 0
                    || def.alicorn_only
                    || entry.ammo.is_empty()
                {
                    return;
                }
                self.ammo_for = Some(id);
                // Invent.items includes variants with zero stock.
                self.rows.extend(catalog.entries().filter_map(|(id, item)| {
                    (item.role.kind() == Kind::Item
                        && item.variant == 0
                        && data.entry(item).tab == 5
                        && data.entry(item).base == entry.ammo)
                        .then_some(id)
                }));
                bag.selected_ammo()
            } else {
                self.rows = bag
                    .selectable_gear(catalog, data, |entry| weapon_restricted(data, entry, stats));
                bag.selected()
            };
            if self.rows.len() < 2 {
                self.rows.clear();
                return;
            }
            self.index = self
                .rows
                .iter()
                .position(|&id| Some(id) == current)
                .unwrap_or(0);
        } else {
            let count = self.rows.len();
            self.index = (self.index + if down { 1 } else { count - 1 }) % count;
        }
        // GUI.step confirms when the counter decrements from 60 to 1.
        self.deadline = now + 59. / f64::from(REFERENCE_HZ);
        self.dirty = true;
    }

    pub(super) fn confirm(
        &mut self,
        catalog: &Catalog,
        data: &PipData,
        bag: &mut Inventory,
        rules: SelectionRules,
    ) {
        let choice = self.rows[self.index];
        if let Some(id) = self.ammo_for {
            if bag.selected() == Some(id) && bag.selected_ammo() != Some(choice) {
                bag.choose_ammo(catalog, data, choice);
            }
        } else if bag.selected() != Some(choice) {
            let _ = bag.select(catalog, choice, rules);
        }
        self.close();
    }

    // Handle physical events in First, before committing the virtual clock.
    // A paused selector cannot rely on a fixed step to dismiss itself.
    pub(super) fn press(
        &mut self,
        (button, action): (InputButton, Option<Action>),
        menu: &Menu,
        c: &Content,
        bag: &mut Mut<Inventory>,
        stats: &Vitals,
        now: f64,
    ) -> bool {
        match action {
            Some(Action::SelectPrevious | Action::SelectNext) => {
                self.scroll(
                    &c.catalog,
                    &c.data,
                    (bag, stats),
                    action == Some(Action::SelectNext),
                    menu.run_held(&c.keys),
                    now,
                );
                self.active()
            }
            _ if !self.active() => false,
            _ if button == InputButton::Key(KeyCode::Escape)
                || action == Some(Action::Telekinesis) =>
            {
                self.close();
                true
            }
            Some(Action::Attack) => {
                self.confirm(&c.catalog, &c.data, bag, weapon_rules(stats));
                true
            }
            Some(action) if Controls::slot_for(action, false).is_some() => {
                // Let the shortcut reach the first resumed fixed tick.
                self.close();
                false
            }
            _ => false,
        }
    }

    pub(super) fn expired(&self, now: f64) -> bool {
        self.active() && now >= self.deadline
    }
}

#[test]
#[ignore = "requires compiled inventory and Pip-Buck"]
fn selector_pauses_only_for_real_choices_and_restarts_its_deadline() {
    let (catalog, data) = crate::content::inventory_tables();
    let mut selector = Selector::default();
    let mut menu = Menu::default();
    let mut clock = Time::<Virtual>::default();
    let mut stats = Vitals::new(data.physiology);
    let empty = Inventory::default();
    selector.scroll(catalog, data, (&empty, &stats), true, false, 0.);
    menu.pause(&mut clock, selector.active());
    assert!(!clock.is_paused());

    let mut bag = Inventory::new_game(catalog, true);
    bag.finish_switch();
    let dynamite = catalog.find(Kind::Item, "dinamit", 0).unwrap();
    bag.take(catalog, dynamite, default()).unwrap();
    assert!(bag.consume_one(dynamite));
    let mine = catalog.find(Kind::Item, "mine", 0).unwrap();
    bag.take(catalog, mine, default()).unwrap();
    selector.scroll(catalog, data, (&bag, &stats), true, false, 0.);
    assert_eq!(Some(selector.rows[selector.index]), bag.held());
    for name in ["dinamit", "mine"] {
        let weapon = catalog.find(Kind::Weapon, name, 0).unwrap();
        assert!(!selector.rows.contains(&weapon));
    }
    menu.pause(&mut clock, selector.active());
    assert!(clock.is_paused());
    let first = selector.rows[selector.index];
    selector.scroll(catalog, data, (&bag, &stats), true, false, 1.);
    let next = selector.rows[selector.index];
    assert_ne!(first, next);
    assert!(!selector.expired(2.));
    assert!(selector.expired(1. + 59. / f64::from(REFERENCE_HZ)));
    stats.add_effect(data, "vote", data.timed_effects["vote"].seconds);
    let original = bag.selected();
    selector.confirm(catalog, data, &mut bag, weapon_rules(&stats));
    assert_eq!(bag.selected(), original);
    assert!(!selector.active());
    stats.remove_effect(data, "vote");
    selector.scroll(catalog, data, (&bag, &stats), true, false, 2.);
    selector.scroll(catalog, data, (&bag, &stats), true, false, 3.);
    selector.confirm(catalog, data, &mut bag, weapon_rules(&stats));
    assert_eq!(bag.selected(), Some(next));
    menu.open = true;
    menu.pause(&mut clock, selector.active());
    assert!(clock.is_paused());
    menu.open = false;
    menu.pause(&mut clock, selector.active());
    assert!(!clock.is_paused());
}

#[derive(Component)]
pub(super) struct Panel;

pub(super) fn draw(
    mut commands: Commands,
    panels: Query<Entity, With<Panel>>,
    menu: Res<Menu>,
    surface: surface::Surface,
    c: Content,
    actor: Query<(&Inventory, &mut Selector)>,
    font: Res<UiFont>,
    server: Res<crate::vector::Artwork>,
) {
    let Some((bag, mut selector)) = menu.actor(actor) else {
        return;
    };
    if !selector.dirty {
        return;
    }
    selector.dirty = false;
    for entity in panels.iter().filter(|&e| surface.owns(&menu, e)) {
        commands.entity(entity).despawn();
    }
    if selector.rows.is_empty() {
        return;
    }

    let ammo = selector.ammo_for.is_some();
    let range = if ammo { 2 } else { 3 };
    let rows = (-range..=range).map(|offset| {
        let i = (selector.index as isize + offset).rem_euclid(selector.rows.len() as isize);
        (offset, selector.rows[i as usize])
    });
    let quantities = c.item_counts(bag, rows.clone().map(|(_, id)| id));
    let root = commands
        .spawn((
            Panel,
            GlobalZIndex(20),
            Node {
                position_type: PositionType::Absolute,
                left: percent(50.),
                top: percent(50.),
                ..default()
            },
        ))
        .with_children(|parent| {
            for (offset, id) in rows {
                crate::hud::favorites::Row {
                    id,
                    slot: if ammo { None } else { bag.shortcut(id) },
                    offset: offset as i32,
                }
                .draw(parent, &c, quantities(id), &server, &font);
            }
        })
        .id();
    menu.bind_root(&mut commands, root);
}
