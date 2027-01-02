//! A window keeps its page, input history and system cursors. The inventory
//! itself stays on the actor, including during trades and crafting.
use super::*;
use crate::{
    options::{GameOptions, PickupFilter},
    play::coop::Client,
};
use bevy::ecs::message::MessageCursor;
use std::mem;

pub(crate) struct PipBuck {
    events: Messages<WindowEvent>,
    capture: UiCapture,
    systems: Schedule,
}

impl PipBuck {
    pub(crate) fn new(world: &mut World, owner: PlayerId, camera: Entity) -> Self {
        let mut systems = Schedule::default();
        crate::serial_executor(&mut systems);
        systems.add_systems((process, work::rewards).chain());
        world.insert_resource(Menu {
            camera: Some(camera),
            owner,
            tab: 1,
            ..default()
        });
        Self {
            systems,
            capture: default(),
            events: default(),
        }
    }

    // The campaign sees only unhandled input from its owner. Never look up
    // a shell window's entity number in the simulation world.
    fn story_input(
        &self,
        source: &mut World,
        view: &mut World,
        mut fresh: MessageCursor<WindowEvent>,
    ) {
        if source.resource::<Menu>().owner != PlayerId::HOST {
            return;
        }
        let mut cursor = None;
        for (event, id) in fresh.read_with_id(&self.events) {
            if self.capture.consumed(id.id) {
                continue;
            }
            match event {
                // The dialog's scroll offset belongs to the observer.
                WindowEvent::MouseWheel(_) => {
                    view.write_message(event.clone());
                    continue;
                }
                WindowEvent::CursorMoved(p) => cursor = Some(p.position),
                WindowEvent::CursorLeft(_) | WindowEvent::KeyboardFocusLost(_) => cursor = None,
                WindowEvent::MouseButtonInput(b)
                    if b.state.is_pressed()
                        && b.button == MouseButton::Left
                        && crate::story::trial_click(source, view, event, cursor) =>
                {
                    continue;
                }
                _ => {}
            }
            source.write_message(event.clone());
        }
    }

    fn exchange(&mut self, world: &mut World, pickups: &mut PickupFilter) {
        mem::swap(
            &mut *world.resource_mut::<Messages<WindowEvent>>(),
            &mut self.events,
        );
        mem::swap(&mut *world.resource_mut::<UiCapture>(), &mut self.capture);
        // Menu systems see this window's pickup rules. Borrowing them must
        // not mark the shared profile as edited each frame.
        mem::swap(
            &mut world
                .resource_mut::<GameOptions>()
                .bypass_change_detection()
                .pickups,
            pickups,
        );
    }

    pub(crate) fn pending(world: &World) -> bool {
        !world.resource::<Messages<StoryCommand>>().is_empty()
            || !world.resource::<Messages<QuestUpdate>>().is_empty()
            || !world.resource::<Messages<OpenPanel>>().is_empty()
            || !world.resource::<Messages<OpenTrade>>().is_empty()
            || !world.resource::<Messages<OpenReturnRune>>().is_empty()
            || !world
                .resource::<Messages<crate::play::ItemTaken>>()
                .is_empty()
    }

    pub(crate) fn bind(&self, view: &mut World, actor: Entity) {
        view.resource_mut::<Menu>().live.as_mut().unwrap().actor = actor;
    }

    // Keep graphics handles and all layout systems in the view. The input
    // pass is bound to one authority and receives only its sender's requests.
    pub(crate) fn submit(
        &mut self,
        source: &mut World,
        view: &mut World,
        window: Entity,
        events: &mut Vec<WindowEvent>,
        frame_delta: Option<f32>,
    ) -> bool {
        use crate::hud::info::History;
        let mut menu = view.remove_resource::<Menu>().unwrap();
        let images = mem::take(&mut menu.frame_images);
        let camera = menu.camera.take().unwrap();
        menu.log_len = view.get::<History>(camera).unwrap().0.len();
        let input = WindowSample::from(view.get::<Window>(window).unwrap());
        source.insert_resource(menu);
        source.insert_resource(view.remove_resource::<Lessons>().unwrap());
        let owner = source.resource::<Menu>().owner;
        let sender = source
            .resource::<crate::play::coop::Session>()
            .entity(owner)
            .unwrap();
        source.resource_mut::<Menu>().live = Some(LiveWindow {
            actor: sender,
            window: input,
            frame_delta: frame_delta.unwrap_or_default(),
        });
        source.run_system_cached(scripted_page).unwrap();
        let fresh = self.events.get_cursor_current();
        let frame = frame_delta.is_some();
        let fullscreen = frame && self.update(source, events);
        if frame {
            self.story_input(source, view, fresh);
        }
        source
            .run_system_cached(crate::story::collect_lessons)
            .unwrap();
        let mut menu = source.remove_resource::<Menu>().unwrap();
        menu.camera = Some(camera);
        menu.frame_images = images;
        view.insert_resource(menu);
        view.insert_resource(source.remove_resource::<Lessons>().unwrap());
        fullscreen
    }

    fn update(&mut self, world: &mut World, events: &mut Vec<WindowEvent>) -> bool {
        let actor = world.resource::<Menu>().live.unwrap().actor;
        self.events.update();
        self.events.write_batch(events.drain(..));
        let mut pickups = world.get::<Client>(actor).unwrap().pickups;
        self.exchange(world, &mut pickups);
        self.systems.run(world);
        self.exchange(world, &mut pickups);
        let mut menu = world.resource_mut::<Menu>();
        let inspecting = menu.open || self.capture.modal;
        let fullscreen = mem::take(&mut menu.toggle_fullscreen);
        let mut client = world.get_mut::<Client>(actor).unwrap();
        client.pickups = pickups;
        client.menu(inspecting);
        fullscreen
    }
}

#[test]
fn guest_pickup_filter_reaches_only_their_input_stream() {
    use crate::{
        options::PickupRule,
        play::{Loadout, RoomVisit, coop},
    };
    let mut sim = App::new();
    let mut data = PipData::default();
    data.entries.entry(Kind::Item).or_default();
    sim.add_plugins(coop::local_players(2))
        .insert_resource(data)
        .insert_resource(Catalog::fixture(&[
            ("pip", Role::Outfit),
            ("potion_rat", Role::Stack),
        ]))
        .insert_resource(Room::test_grid(12, 8))
        .init_resource::<Loadout>()
        .init_resource::<Journey>()
        .init_resource::<crate::story::StoryState>()
        .init_resource::<RoomVisit>()
        .init_resource::<Bindings>()
        .init_resource::<GameOptions>()
        .init_resource::<UiCapture>()
        .init_resource::<Menu>()
        .add_message::<WindowEvent>();
    let room = sim.world_mut();
    room.spawn((
        Player::new(vec2(5., 3.)),
        Inventory::default(),
        Vitals::new(default()),
    ));
    room.run_schedule(Startup);
    room.run_schedule(PostStartup);
    let rule = PickupRule::AmmoAll;
    let mut pip = PipBuck::new(room, coop::GUEST, Entity::PLACEHOLDER);
    pip.systems = Schedule::default();
    pip.systems
        .add_systems(move |mut prefs: ResMut<GameOptions>| {
            options::Toggle::Pickup(rule).toggle(&mut prefs);
        });
    let actor = room
        .resource::<coop::Session>()
        .entity(coop::GUEST)
        .unwrap();
    room.resource_mut::<Menu>().live = Some(LiveWindow {
        actor,
        window: default(),
        frame_delta: 0.,
    });
    pip.update(room, &mut Vec::new());
    assert!(room.resource::<GameOptions>().pickups.enabled(rule));
    for client in room.query::<&Client>().iter(room) {
        assert_eq!(
            client.pickups.enabled(rule),
            client.seat() == PlayerId::HOST
        );
    }
}

#[test]
fn only_unconsumed_host_clicks_can_advance_dialogue() {
    use bevy::input::{ButtonState, mouse::MouseButtonInput};
    let mut room = World::new();
    room.init_resource::<Messages<WindowEvent>>();
    for (id, open) in [
        (crate::play::coop::GUEST, false),
        (PlayerId::HOST, true),
        (PlayerId::HOST, false),
    ] {
        let mut panel = PipBuck::new(&mut room, id, Entity::PLACEHOLDER);
        let fresh = panel.events.get_cursor_current();
        panel
            .events
            .write(WindowEvent::MouseButtonInput(MouseButtonInput {
                button: MouseButton::Right,
                state: ButtonState::Pressed,
                window: Entity::PLACEHOLDER,
            }));
        panel.capture.modal = open;
        panel.story_input(&mut room, &mut World::new(), fresh);
        assert_eq!(
            room.resource::<Messages<WindowEvent>>().len(),
            usize::from(id == PlayerId::HOST && !open)
        );
    }
}
