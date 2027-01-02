//! The menu owns the active tab and task rows. Pricing and stock belong
//! to the visitor's trade in the simulation.
use super::*;
pub(super) use crate::play::TaskState;
use crate::play::trade::{CAP, Quote, Selection, Shop, Side, Trade};

mod menu;
mod tasks;
pub(super) use tasks::Task;

impl Shop {
    pub(crate) fn prompt(self) -> &'static str {
        match self.initial() {
            Tab::Clinic(_) => "gui/therapy",
            _ => "gui/trade",
        }
    }

    fn initial(self) -> Tab {
        use clinic::Service::*;
        match self {
            Self::Doctor => Tab::Clinic(Doctor),
            Self::Machine => Tab::Clinic(Machine),
            Self::Charity => Tab::Clinic(Charity),
            _ => Tab::Buy,
        }
    }

    fn tabs(self) -> Tabs {
        use Tab::*;
        match self {
            Self::Merchant => &[(Buy, "vend1"), (Sell, "vend2")],
            Self::Repair => &[(Buy, "vend1"), (Sell, "vend2"), (Repair, "vend3")],
            Self::Doctor => &[
                (Buy, "vend1"),
                (Sell, "vend2"),
                (Clinic(clinic::Service::Doctor), "med1"),
            ],
            _ => &[],
        }
    }
}

impl Quote {
    pub fn shown_price(&self, gear: bool) -> f64 {
        // PipPageVend.setStatItem rounds gear to whole caps on the row.
        // Checkout always uses the unrounded quote.
        let scale = if gear { 1. } else { 10. };
        (self.price as f64 * scale / CAP as f64).round() / scale
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Buy,
    Sell,
    Repair,
    Clinic(clinic::Service),
    Tasks,
}

type Tabs = &'static [(Tab, &'static str)];

impl Selection {
    fn click(button: MouseButton, ctrl: bool, shift: bool) -> Self {
        let step = batch_size(ctrl, shift).unwrap_or(if shift { u32::MAX } else { 1 });
        if button == MouseButton::Right {
            Self::Remove(step)
        } else {
            Self::Add(step)
        }
    }
}

#[derive(Default, Deref, DerefMut)]
pub(super) struct TradePage {
    #[deref]
    visit: Trade,
    pub(super) tab: Tab,
    pub(super) tasks: Vec<Task>,
}

impl TradePage {
    pub(super) fn new(visit: Trade) -> Self {
        Self {
            tab: visit.shop.initial(),
            visit,
            tasks: Vec::new(),
        }
    }

    pub(super) fn treating(&self) -> bool {
        matches!(self.tab, Tab::Clinic(_))
    }

    pub(super) fn offers_tasks(&self) -> bool {
        self.visit.offers_tasks() && !self.treating()
    }

    pub(super) fn repair_rows(
        &self,
        c: &Content,
        bag: &Inventory,
        stats: &Vitals,
        rows: &mut Vec<Id>,
    ) {
        // Sort on the equipment value, not the bill. Completed rows stay
        // put until the next page visit, so a second click cannot buy a
        // repair on the next item by mistake.
        let mut damaged = c
            .owned_owl(bag)
            .into_iter()
            .chain(bag.gear().map(|(id, _)| id))
            .filter_map(|id| {
                let value = self.repair_quote(c, bag, stats, id)?.listed_value()?;
                Some((value, id))
            })
            .collect::<Vec<_>>();
        damaged.sort_by_key(|&(value, _)| value);
        rows.extend(damaged.into_iter().map(|(_, id)| id));
    }

    pub(super) fn refresh(
        &mut self,
        c: &Content,
        bag: &Inventory,
        stats: &Vitals,
        rows: &mut Vec<Id>,
    ) {
        self.refresh_tasks(c, bag, &stats.progress);
        match self.tab {
            Tab::Buy => self.side = Side::Buy,
            Tab::Sell => self.side = Side::Sell,
            _ => {
                self.quotes.clear();
                if self.tab == Tab::Repair {
                    self.repair_rows(c, bag, stats, rows);
                }
                return;
            }
        }
        self.quote(c, bag, stats);
        rows.extend(self.quotes.keys().copied());
        rows.sort_by(|&a, &b| {
            let key = |id| {
                let item = c.entry(id);
                (
                    self.tab == Tab::Sell && item.category != "valuables",
                    c.category(item),
                )
            };
            key(a)
                .cmp(&key(b))
                .then_with(|| self.quotes[&a].price.cmp(&self.quotes[&b].price))
                .then_with(|| c.name(a).cmp(c.name(b)))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field_market() -> (App, [OpenTrade; 2]) {
        let (mut app, vendors) = crate::play::trade::tests::field_market();
        let game = crate::content::test_game();
        let lang = crate::content::Pack::language(crate::content::TEST_ROOT, "zh").unwrap();
        crate::story::load(&mut app, game, &lang).unwrap();
        crate::play::save::install(&mut app, game).unwrap();
        let stats = Vitals::new(app.world().resource::<PipData>().physiology);
        app.init_resource::<Language>()
            .init_resource::<Bindings>()
            .init_resource::<Menu>()
            .add_message::<StoryCommand>()
            .add_message::<QuestUpdate>()
            .add_message::<OpenPanel>()
            .add_message::<OpenTrade>()
            .add_message::<OpenReturnRune>()
            .add_systems(Update, scripted_page);
        let world = app.world_mut();
        world.spawn(crate::hud::info::History::default());
        world.spawn((Inventory::default(), stats, Selector::default()));
        (app, vendors)
    }

    #[test]
    #[ignore = "requires compiled field shops"]
    fn same_named_traders_keep_their_own_stock_and_till() {
        let (mut app, [first, second]) = field_market();
        let world = app.world_mut();
        let potion = world.resource::<Catalog>().grant_id("pot1").unwrap();
        for (request, count) in [(second, 3), (first, 2), (second, 3)] {
            world.write_message(request);
            world.run_schedule(Update);
            let trade = &world.resource::<Menu>().trade;
            assert_eq!(trade.till(), Some(100 * count));
            assert_eq!(trade.quotes[&potion].available, count);
        }
        *world.resource_mut::<Menu>() = default();
        world.write_message(first);
        world.despawn(first.0);
        world.run_schedule(Update);
        assert!(!world.resource::<Menu>().open);
    }

    #[test]
    #[ignore = "requires compiled field shops"]
    fn quest_dialogue_only_closes_the_hosts_trade_window() {
        let (mut app, [mut request, _]) = field_market();
        let world = app.world_mut();
        let actor = world
            .query_filtered::<Entity, With<Inventory>>()
            .single(world)
            .unwrap();
        world.resource_mut::<Menu>().live = Some(LiveWindow {
            actor,
            window: default(),
            frame_delta: 0.,
        });
        for owner in [PlayerId::HOST, PlayerId(1)] {
            world.resource_mut::<Menu>().owner = owner;
            request.2 = owner;
            world.write_message(request);
            world.run_schedule(Update);
            assert!(world.resource::<Menu>().open);
            assert!(!world.resource::<Time<Virtual>>().is_paused());
            world.write_message(QuestUpdate::Dialogue);
            world.run_schedule(Update);
            assert_eq!(world.resource::<Menu>().open, owner != PlayerId::HOST);
        }
    }

    #[test]
    #[ignore = "requires compiled field shops"]
    fn selecting_valuables_arms_the_same_button_for_checkout() {
        use bevy::ecs::system::SystemState;
        let (mut app, [vendor, _]) = field_market();
        let world = app.world_mut();
        world.write_message(vendor);
        world.run_schedule(Update);
        let mut state = SystemState::<(
            Content,
            ResMut<Menu>,
            crate::LocalActor<(&mut Inventory, &Vitals)>,
        )>::new(world);
        let (c, mut menu, actor) = state.get_mut(world).unwrap();
        let (mut bag, stats) = actor.into_inner();
        let valuable = c
            .catalog
            .entries()
            .find_map(|(id, def)| {
                let item = c.data.entry(def);
                (item.category == "valuables" && item.sell > 0.).then_some(id)
            })
            .unwrap();
        bag.add_stack(valuable, 2);
        bag.add_stack(c.catalog.grant_id("pot1").unwrap(), 1);
        menu.trade.tab = Tab::Sell;
        let [x, y, w, h] = c.data.layout["ok"];
        menu.cursor = Some(vec2(x + w * 0.5, y + h * 0.5));
        menu.refresh(&c, &bag, stats);
        assert!(menu.hover == Target::SelectValuables);
        menu.select_valuables(&c);
        assert_eq!(menu.trade.basket, BTreeMap::from([(valuable, 2)]));
        assert_eq!(bag.quantity(valuable), 2);
        assert!(menu.hover == Target::Transaction);
    }

    #[test]
    fn basket_clicks_apply_the_same_steps_in_both_directions() {
        let catalog = Catalog::fixture(&[("ammo", Role::Stack)]);
        let ammo = catalog.find(Kind::Item, "ammo", 0).unwrap();
        for side in [Side::Buy, Side::Sell] {
            let mut trade = Trade::default();
            trade.side = side;
            trade.quotes.insert(ammo, Quote::new(150, 1., 1.));
            let mut click = |button, ctrl, shift| {
                let change = Selection::click(button, ctrl, shift);
                trade.select(&catalog, ammo, change, 125);
                trade.basket.get(&ammo).copied()
            };
            use MouseButton::{Left, Right};
            assert_eq!(click(Left, false, false), Some(1));
            assert_eq!(click(Left, true, false), Some(11));
            assert_eq!(click(Left, true, true), Some(111));
            assert_eq!(click(Right, true, false), Some(101));
            assert_eq!(click(Right, true, true), Some(1));
            assert_eq!(click(Right, false, false), None);
            let max = if side == Side::Buy { 125 } else { 150 };
            assert_eq!(click(Left, false, true), Some(max));
            assert_eq!(click(Right, false, true), None);
        }
    }
}
