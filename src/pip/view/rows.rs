//! A page owns its headings and a single ordered window of row entities.
//! Changing the data or layout replaces the page. Scrolling keeps the shaped
//! text, images and selection borders of every row that stays in view.
use super::*;

#[derive(Component, Default)]
pub(in crate::pip) struct Rows {
    inventory_edge: Option<f32>,
    first: usize,
}

impl Canvas<'_, '_, '_, '_> {
    pub(super) fn rows(&mut self, inventory_edge: Option<f32>) {
        self.parent.spawn((
            Rows {
                inventory_edge,
                first: 0,
            },
            self.stage
                .rect([0., 0., Stage::SIZE.x, Stage::SIZE.y], Vec2::ZERO),
        ));
    }
}

impl Rows {
    fn update(
        &mut self,
        commands: &mut Commands,
        nodes: &mut Query<&mut Node>,
        root: Entity,
        children: Option<&Children>,
        m: &Menu,
        mut paint: impl FnMut(&mut ChildSpawnerCommands, usize),
    ) {
        // Children are in visual order. Remove departing rows first so
        // inserting at either end also preserves the original paint order.
        let previous = children.map_or(&[][..], |children| &children[..]);
        let visible = m.offset..m.offset + m.visible_rows().len();
        for (i, &row) in previous.iter().enumerate() {
            if !visible.contains(&(self.first + i)) {
                commands.entity(row).despawn();
            }
        }
        // Layout rounds local positions but measures sizes at cumulative
        // coordinates. A fractional parent offset can shrink a selection
        // border by a pixel. Snap each row independently to avoid drift.
        let density = m.stage.scale * m.stage.dpi;
        for (i, (index, by)) in m.visible_rows().enumerate() {
            let by = (by * density).round() / density;
            let existing = index.checked_sub(self.first).and_then(|j| previous.get(j));
            let row = if let Some(&row) = existing {
                if self.first != m.offset {
                    nodes.get_mut(row).unwrap().top = px(by.y * m.stage.unit);
                }
                if !m
                    .rows
                    .get(index)
                    .is_some_and(|id| m.changed_items.contains(id))
                {
                    continue;
                }
                commands.entity(row).despawn_children();
                row
            } else {
                let row = commands
                    .spawn(m.stage.rect([0., 0., Stage::SIZE.x, Stage::SIZE.y], by))
                    .id();
                commands.entity(root).insert_children(i, &[row]);
                row
            };
            commands
                .entity(row)
                .with_children(|parent| paint(parent, index));
        }
        self.first = m.offset;
    }
}

pub(in crate::pip) fn sync_rows(
    mut commands: Commands,
    mut rows: Query<(Entity, &mut Rows, Option<&Children>)>,
    surface: surface::Surface,
    mut nodes: Query<&mut Node>,
    mut m: ResMut<Menu>,
    c: Content,
    server: Res<crate::vector::Artwork>,
    font: Res<UiFont>,
    mut portraits: crate::client::title::PortraitView,
    actor: Query<(&Inventory, &Vitals)>,
) {
    let rows = if m.camera.is_some() {
        rows.iter_mut().find(|(id, ..)| surface.owns(&m, *id))
    } else {
        rows.single_mut().ok()
    };
    let Some((entity, mut rows, children)) = rows else {
        return;
    };
    let length = m.showing(Section::Log).then(|| c.history(&m).len());
    if let Some(len) = length.filter(|&n| n != m.log_len) {
        m.sync_history(len);
    } else if !rows.is_added() && rows.first == m.offset && m.changed_items.is_empty() {
        return;
    }
    let Some((bag, stats)) = m.actor(actor) else {
        return;
    };
    let edge = rows.inventory_edge;
    {
        let counts = c.item_counts(
            bag,
            m.visible_rows().filter_map(|(i, _)| m.rows.get(i).copied()),
        );
        rows.update(
            &mut commands,
            &mut nodes,
            entity,
            children,
            &m,
            |parent, index| {
                let mut canvas = Canvas {
                    parent,
                    stage: m.stage,
                    server: &server,
                    font: &font,
                    data: &c.data,
                    portraits: &mut portraits,
                    clock: None,
                    footer_end: None,
                };
                if m.showing(Section::Controls) {
                    return canvas.controls_row(&c, &m, index);
                }
                if m.showing(Section::Log) {
                    return canvas.log_row(&c, &m, index);
                }
                match m.line(index) {
                    Line::Item(id) => canvas.inventory_row(
                        &c,
                        &m,
                        id,
                        (bag, stats),
                        edge.expect("inventory header"),
                        &counts,
                    ),
                    Line::Stat(i) => canvas.status_row(&c, &m, i, stats),
                    Line::Journal(i) => canvas.journal_row(&c, &m, i),
                    Line::Recipe(i) => canvas.recipe_row(&c, i, bag, stats),
                    Line::Maintain(_) => canvas.job_row(&c, &m, index, bag, stats),
                    Line::Trade(id) => canvas.trade_row(&c, &m, id, bag, stats),
                    Line::Task(task) => canvas.task_row(&c, task),
                    Line::Vault(id) => canvas.vault_row(&c, &m, id, bag),
                }
            },
        );
    }
    m.changed_items.clear();
}

#[cfg(test)]
#[derive(Component)]
struct Label(usize);

#[cfg(test)]
fn draw_test_rows(
    mut commands: Commands,
    mut nodes: Query<&mut Node>,
    rows: Single<(Entity, &mut Rows, Option<&Children>)>,
    m: Res<Menu>,
) -> usize {
    let (root, mut rows, children) = rows.into_inner();
    let mut paints = 0;
    rows.update(
        &mut commands,
        &mut nodes,
        root,
        children,
        &m,
        |parent, index| {
            paints += 1;
            parent.spawn(Label(index));
        },
    );
    paints
}

#[test]
fn fractional_scale_keeps_new_and_reused_rows_on_physical_pixels() {
    use bevy::ecs::system::RunSystemOnce;

    let mut stage = Stage::fit(vec2(1280., 720.));
    stage.dpi = 1.25;
    let mut world = World::new();
    world.insert_resource(Menu {
        section: Section::Controls,
        stage,
        ..default()
    });
    let root = world.spawn(Rows::default()).id();
    // At 90% page scale and 125% DPI each 30-unit step spans 33.75 pixels.
    for (offset, paints) in [(0, ROWS), (1, 1), (0, 1)] {
        world.resource_mut::<Menu>().offset = offset;
        assert_eq!(world.run_system_once(draw_test_rows).unwrap(), paints);
        for (i, row) in world.get::<Children>(root).unwrap().iter().enumerate() {
            let Val::Px(top) = world.get::<Node>(row).unwrap().top else {
                panic!("expected an absolute row offset");
            };
            let physical = top * crate::hud::scale_factor(stage.size) * stage.dpi;
            assert!((physical - (i as f32 * 33.75).round()).abs() < 0.001);
        }
    }
}

#[test]
fn scrolling_reuses_overlapping_rows_and_repaints_only_changed_items() {
    use bevy::ecs::system::RunSystemOnce;

    // Count actual row paints and preserve child identities, including on
    // reverse scroll and a jump larger than one viewport.
    let catalog = Catalog::build(
        (0..64)
            .map(|i| crate::catalog::Definition {
                name: i.to_string().into(),
                role: Role::Stack,
                variant: 0,
                alicorn_only: false,
                detail: Detail::Hidden,
            })
            .collect(),
    )
    .unwrap();
    let mut world = World::new();
    world.insert_resource(Menu {
        stage: Stage::fit(Stage::SIZE),
        section: Section::Inventory,
        rows: catalog.entries().map(|(id, _)| id).collect(),
        ..default()
    });
    let root = world.spawn(Rows::default()).id();
    let labels = |world: &World| {
        let m = world.resource::<Menu>();
        let rows = world.get::<Children>(root).unwrap();
        assert_eq!(rows.len(), ROWS);
        rows.iter()
            .zip(m.visible_rows())
            .map(|(row, (index, by))| {
                assert_eq!(world.get::<Node>(row).unwrap().top, px(by.y * m.stage.unit));
                let label = world.get::<Children>(row).unwrap()[0];
                assert_eq!(world.get::<Label>(label).unwrap().0, index);
                label
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(world.run_system_once(draw_test_rows).unwrap(), ROWS);
    let initial = labels(&world);
    for (offset, paints) in [(1, 1), (4, 3), (0, 4), (0, 0), (40, ROWS)] {
        world.resource_mut::<Menu>().offset = offset;
        assert_eq!(world.run_system_once(draw_test_rows).unwrap(), paints);
        let current = labels(&world);
        if offset <= 4 {
            assert_eq!(initial[4..], current[4 - offset..ROWS - offset]);
        }
        assert_eq!(world.query::<&Node>().iter(&world).count(), ROWS);
        assert_eq!(world.query::<&Label>().iter(&world).count(), ROWS);
    }
    let previous = labels(&world);
    let mut m = world.resource_mut::<Menu>();
    let id = m.rows[42];
    m.inventory_action = InventoryAction::ReturnRune;
    m.queue_discard(id, 5);
    assert!(m.dirty && m.confirmation() == Some((Target::Discard, "drop")));
    m.dirty = false;
    m.queue_discard(id, 5);
    assert!(matches!(&m.inventory_action, InventoryAction::Discard(items) if items[&id] == 2));
    m.keys.insert(InputButton::Key(KeyCode::ShiftLeft));
    m.queue_discard(id, 5);
    assert!(!m.dirty && m.offset == 40);
    assert!(matches!(&m.inventory_action, InventoryAction::Discard(items) if items[&id] == 5));
    assert_eq!(world.run_system_once(draw_test_rows).unwrap(), 1);
    let current = labels(&world);
    assert_eq!(previous[..2], current[..2]);
    assert_ne!(previous[2], current[2]);
    assert_eq!(previous[3..], current[3..]);
    let mut m = world.resource_mut::<Menu>();
    m.changed_items.clear();
    m.queue_discard(id, 5);
    assert!(!m.dirty && m.changed_items.is_empty());
}
