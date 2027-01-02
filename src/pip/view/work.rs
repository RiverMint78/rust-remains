use super::*;

const SHORT: Color = Color::srgb_u8(255, 51, 51);
const MET: Color = Color::srgb_u8(252, 127, 237);
const MATERIAL: Color = Color::srgb_u8(255, 153, 0);

impl Canvas<'_, '_, '_, '_> {
    pub(super) fn work(&mut self, c: &Content, m: &Menu) {
        self.numbered_tabs(c, m, m.work.page, "work");
        if m.work.page != 1 {
            self.maintenance(c, m);
            return;
        }
        if m.work.recipes.is_empty() {
            self.label("empty", Vec2::ZERO, c.pip("emptycreate"));
            return;
        }
        let head = -Vec2::Y * ROW_HEIGHT;
        let edge = self.value_edge(false);
        self.item_name(head, c.pip("work1"), Some(c.pip("iv6").into()), edge, MINT);
        self.rows(None);
    }

    pub(super) fn recipe_row(
        &mut self,
        c: &Content,
        index: usize,
        bag: &Inventory,
        stats: &Vitals,
    ) {
        let by = Vec2::ZERO;
        let edge = self.value_edge(false);
        let recipe = &c.data.recipes[index];
        let product = recipe.display_id(&c.catalog);
        let color = if recipe.meets_skill(stats) {
            MINT
        } else {
            MINT.with_alpha(0.5)
        };
        self.art("row", by);
        let held = bag.quantity(recipe.output_id(&c.catalog));
        self.item_name(
            by,
            c.name(product),
            (held > 0).then(|| held.to_string()),
            edge,
            color,
        );
    }

    fn maintenance(&mut self, c: &Content, m: &Menu) {
        let repair = m.work.page == 3;
        if repair {
            self.top(c, "inforepair");
        }
        if m.work.jobs.is_empty() {
            let key = if repair { "emptyrep" } else { "emptyupgrade" };
            self.label("empty", Vec2::ZERO, c.pip(key));
            return;
        }
        let edge = self.value_edge(false);
        if repair {
            let head = -Vec2::Y * ROW_HEIGHT;
            self.item_name(head, c.pip("ii2"), Some(c.pip("ii3").into()), edge, MINT);
            self.label("type", head, c.pip("repairto"));
        }
        self.rows(None);
    }

    pub(super) fn job_row(
        &mut self,
        c: &Content,
        m: &Menu,
        index: usize,
        bag: &Inventory,
        stats: &Vitals,
    ) {
        let by = Vec2::ZERO;
        use crate::pip::work::Task;
        let edge = self.value_edge(false);
        let job = &m.work.jobs[index];
        self.art("row", by);
        let value = if let Task::Repair { points, .. } = job.task {
            let condition = if matches!(c.entry(job.id).pet_info(), Some(Pet::Owl)) {
                let owl = stats.pet_stats(Pet::Owl);
                Some((owl.hp, owl.max_hp))
            } else {
                bag.repair_condition(&c.catalog, &c.data, job.id)
                    .map(|(hp, max)| (hp as f32, max as f32))
            };
            condition.map(|(hp, max)| {
                let relative = |amount: f32| format!("{}%", (amount / max * 1000.).round() / 10.);
                self.label("type", by, &relative(points));
                relative(hp)
            })
        } else {
            None
        };
        self.item_name(by, &c.gear_name(job.id, bag), value, edge, MINT);
    }

    pub(super) fn work_info(&mut self, c: &Content, m: &Menu, bag: &Inventory, stats: &Vitals) {
        use crate::pip::work::Task;
        if let Target::Row(Line::Recipe(index)) = m.inspected {
            if !m.work.recipes.contains(&index) {
                return;
            }
            let recipe = &c.data.recipes[index];
            let product = recipe.display_id(&c.catalog);
            let y = self.detail_title(c.name(product));
            self.product_info(c, product, bag, stats, y, Some(recipe));
            return;
        }
        let Target::Row(Line::Maintain(id)) = m.inspected else {
            return;
        };
        let Some(job) = m.work.jobs.iter().find(|job| job.id == id) else {
            return;
        };
        if let Task::UpgradeWeapon { recipe, variant } = job.task {
            let y = self.detail_title(c.name(variant));
            self.product_info(c, variant, bag, stats, y, Some(&c.data.recipes[recipe]));
            return;
        }
        let Some((part, count)) = job.task.part() else {
            return;
        };
        let y = self.detail_title(&c.gear_name(id, bag));
        let (intro, text) = Self::product_text(c, id, bag, stats, None);
        let mut lines = Vec::new();
        append_material(
            &mut lines,
            c.name(part),
            count,
            bag.quantity(part),
            if c.room.base { bag.stored(part) } else { 0 },
        );
        lines.push(("\n\n".into(), MINT));
        lines.extend(text);
        self.description("info", Some(y), intro, lines);
    }
}

pub(super) fn append_recipe(
    spans: &mut Vec<(String, Color)>,
    c: &Content,
    recipe: &Recipe,
    bag: &Inventory,
    stats: &Vitals,
) {
    let quantity = recipe.yield_count(&stats.progress);
    if quantity > 1 {
        spans.push((format!("\n\n{}: {quantity}", c.pip("crekol")), MINT));
    }
    let skill = c.text(&format!("eff/{}", recipe.skill));
    let color = if recipe.meets_skill(stats) {
        MET
    } else {
        SHORT
    };
    spans.push((format!("\n\n{}: ", c.pip("needskill")), MINT));
    spans.push((format!("{skill} - {}\n", recipe.rank), color));
    for (material, need) in recipe.materials(&c.catalog) {
        append_material(
            spans,
            c.name(material),
            need,
            bag.quantity(material),
            bag.stored(material),
        );
    }
}

fn append_material(spans: &mut Runs, name: &str, need: u32, have: u32, stored: u32) {
    let count = if stored > 0 {
        format!("({have} +{stored})")
    } else {
        format!("({have})")
    };
    spans.push((format!("\n{name} - {need} "), MATERIAL));
    spans.push((
        count,
        if have + stored < need {
            SHORT
        } else {
            MATERIAL
        },
    ));
}
