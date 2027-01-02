//! NPC.patient and NPC.repair choose the next script. The script alone
//! consumes the vaccine or parts and advances the quest.
use super::*;
use crate::catalog::Kind;

impl Journey {
    pub(crate) fn patient_recovered(&self) -> bool {
        self.campaign.read().triggers.contains("patient_tr2")
    }

    pub(super) fn patient_waiting(&self) -> bool {
        self.campaign.read().triggers.contains("patient_tr2=wait")
    }

    pub(crate) fn autodoc_repaired(&self) -> bool {
        self.campaign
            .read()
            .triggers
            .contains("quest/repairAutoDoc/1")
    }

    // NPC.setStatus changes the prompt and the timer together.
    pub(crate) fn clinic_work(&self, action: &str) -> Option<(&'static str, f32)> {
        match action {
            "patient" if !self.patient_recovered() => Some(("gui/see", 30. / REFERENCE_HZ)),
            "adoc" if !self.autodoc_repaired() => Some(("gui/repair", 45. / REFERENCE_HZ)),
            _ => None,
        }
    }

    pub(super) fn patient_line(
        &self,
        progress: &Progress,
        bag: &Inventory,
        catalog: &Catalog,
    ) -> Option<u8> {
        // The medicine check only applies to diagnosis. An accepted dose
        // remains effective until the next shipment.
        if self.patient_recovered() {
            None
        } else if self.patient_waiting() {
            Some(7)
        } else if self.campaign.read().triggers.contains("patient_tr1") {
            let vaccine = catalog
                .find(Kind::Item, "vaccine", 0)
                .is_some_and(|id| bag.quantity(id) > 0);
            Some(if vaccine { 5 } else { 8 })
        } else {
            Some(if progress.rank("medic") >= 4 { 3 } else { 2 })
        }
    }

    pub(crate) fn autodoc_script(
        &self,
        actor: &str,
        progress: &Progress,
        parts: &[(String, u32)],
        bag: &Inventory,
        catalog: &Catalog,
    ) -> (String, Vec<(crate::catalog::Id, u32)>) {
        let flags = &self.campaign.read().triggers;
        let mut missing = Vec::new();
        let line = match progress.rank("repair") {
            _ if !flags.contains("repairAutoDoc") => "start",
            0..=1 => "1",
            5.. => "5",
            _ if !flags.contains(&format!("{actor}_parts")) => "2",
            _ => {
                for (name, required) in parts {
                    let id = catalog
                        .find(Kind::Item, name, 0)
                        .expect("validated clinic part");
                    let need = required.saturating_sub(bag.quantity(id));
                    if need > 0 {
                        missing.push((id, need));
                    }
                }
                if missing.is_empty() { "4" } else { "3" }
            }
        };
        (format!("clinic/{actor}/{line}"), missing)
    }
}

#[test]
#[ignore = "requires compiled patient dialogue and vaccine"]
fn patient_waits_for_restock_without_requesting_a_second_dose() {
    let game = crate::content::test_game();
    let (catalog, _) = crate::content::inventory_tables();
    let story = Content {
        programs: game.decode("story").unwrap(),
        texts: default(),
    };
    let mut journey = Journey::default();
    let mut bag = Inventory::default();
    let mut progress = Progress::default();
    let line = |j: &Journey, p: &Progress, b: &Inventory| {
        story.conversation("patient", j, p, b, catalog).unwrap()
    };
    progress.skills.insert("medic".into(), 14);
    assert_eq!(line(&journey, &progress, &bag), "clinic/patient/3");
    journey.set_trigger("patient_tr1", "1");
    progress.skills.clear();
    assert_eq!(line(&journey, &progress, &bag), "clinic/patient/8");
    bag.add_stack(catalog.find(Kind::Item, "vaccine", 0).unwrap(), 2);
    assert_eq!(line(&journey, &progress, &bag), "clinic/patient/5");
    journey.set_trigger("patient_tr2", "wait");
    assert_eq!(line(&journey, &progress, &bag), "clinic/patient/7");
    assert_eq!(
        journey.clinic_work("patient"),
        Some(("gui/see", 30. / REFERENCE_HZ))
    );
    journey.set_trigger("patient_tr2", "1");
    assert!(journey.clinic_work("patient").is_none());
    assert_eq!(line(&journey, &progress, &bag), "npc/patient/dialPatient9");
}

#[cfg(feature = "client")]
#[test]
#[ignore = "requires compiled repair materials"]
fn autodoc_checks_parts_after_diagnosis_and_leaves_payment_to_the_script() {
    let (catalog, data) = crate::content::inventory_tables();
    let mut bag = Inventory::default();
    let mut journey = Journey::default();
    let parts = &data.clinic_parts["autodoc"];
    let repair = |j: &Journey, points, b: &Inventory| {
        let mut progress = Progress::default();
        progress.skills.insert("repair".into(), points);
        j.autodoc_script("autodoc", &progress, parts, b, catalog)
    };
    assert_eq!(
        journey.clinic_work("adoc"),
        Some(("gui/repair", 45. / REFERENCE_HZ))
    );
    assert_eq!(repair(&journey, 20, &bag).0, "clinic/autodoc/start");
    journey.set_trigger("repairAutoDoc", "1");
    assert_eq!(
        repair(&journey, 20, &bag),
        ("clinic/autodoc/5".into(), vec![])
    );
    assert_eq!(repair(&journey, 5, &bag).0, "clinic/autodoc/2");
    journey.set_trigger("autodoc_parts", "1");
    let glue = catalog.find(Kind::Item, "glue", 0).unwrap();
    for (name, n) in parts {
        bag.add_stack(catalog.find(Kind::Item, name, 0).unwrap(), *n);
    }
    bag.consume_one(glue);
    assert_eq!(
        repair(&journey, 5, &bag),
        ("clinic/autodoc/3".into(), vec![(glue, 1)])
    );
    bag.add_stack(glue, 1);
    assert_eq!(
        repair(&journey, 5, &bag),
        ("clinic/autodoc/4".into(), vec![])
    );
    journey.set_trigger("quest/repairAutoDoc/1", "1");
    assert!(journey.clinic_work("adoc").is_none());
}
