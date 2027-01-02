//! Land.refill is checked at an exit and again when advancing a floor. Use
//! persistent resident outcomes so resuming a checkpoint cannot reset credit.
use super::*;

impl Journey {
    pub(super) fn discovery_key(region: &str, [x, y, z]: crate::room::RoomKey) -> String {
        // Unit.setCel marks only the current Location. A trial can contain
        // its own horseshoes at the same map coordinates as the main room.
        format!("spotted/{region}/{x}/{y}/{z}")
    }

    pub(in crate::play) fn discovered(&self, region: &str) -> bool {
        self.campaign
            .read()
            .triggers
            .contains(&Self::discovery_key(region, self.scene.at))
    }

    #[cfg(any(feature = "client", test))]
    pub(in crate::play) fn clear_floor(
        vendors: &mut crate::play::trade::VendorLedger,
        triggers: &mut BTreeSet<String>,
        region: &str,
    ) {
        vendors.discard_region(region);
        triggers.remove(&format!("refill/{region}"));
        let spotted = format!("spotted/{region}/");
        triggers.retain(|k| !k.starts_with(&spotted));
    }

    fn earned_refill<'a, 's>(
        &self,
        active: &Room,
        live: impl IntoIterator<Item = ActivePropItem<'a, 's>>,
    ) -> bool {
        if !self.campaign.read().runs.contains_key(&active.region) {
            return true;
        }
        // Live health is copied to Room only on departure. A floor exit
        // can settle stock before that handoff, straight from combat.
        let mut defeated: BTreeMap<_, _> =
            self.reforming_slots().map(|slot| (slot, false)).collect();
        for p in live {
            let i = p.prop.0;
            let obj = &active.objects[i];
            if obj.resident_xp() > 0 {
                defeated.insert(
                    (self.scene.at, i),
                    obj.progress_hp(p.health, p.remains) <= 0.,
                );
            }
        }
        // Land.allXp sums the primary rooms only. Defeats in attached rooms
        // and trials also contribute to Land.summXp. Late spawns only grant player XP.
        let mut budget = 0_u64;
        let mut earned = 0_u64;
        for (key, room) in self
            .land
            .region
            .rooms
            .iter()
            .chain(std::iter::once((&self.scene.at, active)))
        {
            for (index, unit) in room.objects.iter().enumerate() {
                let xp = u64::from(unit.resident_xp());
                if xp == 0 {
                    continue;
                }
                // Transfers leave the original budget in place. Only the
                // current slot can report a defeat, even for a moved corpse.
                if key[2] == 0 && !self.land.traffic.origins.contains_key(&(*key, index)) {
                    budget += xp;
                }
                if unit.kind == Kind::Creature && matches!(unit.placement, BodyPlacement::Fallen) {
                    continue;
                }
                if defeated
                    .get(&(*key, index))
                    .copied()
                    .unwrap_or(unit.hp <= 0.)
                    || unit.turret_xp_claimed()
                {
                    earned += xp;
                }
            }
        }
        earned * 10 > budget
    }

    pub(in crate::play) fn restock<'a, 's>(
        &mut self,
        room: &Room,
        live: impl IntoIterator<Item = ActivePropItem<'a, 's>>,
        catalog: &Catalog,
        data: &crate::pip_data::PipData,
        bag: &mut Inventory,
        stats: &Vitals,
    ) -> bool {
        let key = format!("refill/{}", room.region);
        if self.campaign.read().triggers.contains(&key) || !self.earned_refill(room, live) {
            return false;
        }
        let mut campaign = self.campaign.write();
        campaign.triggers.insert(key);
        campaign.vendors.refill(data, stats);
        // Game.refillVendors replaces Velvet's allowance with Pers.goodHp.
        // The invisible stack persists between visits just like medical gel.
        let kindness = catalog
            .find(GoodKind::Item, "good", 0)
            .expect("clinic currency");
        bag.remove_up_to(kindness, u32::MAX);
        bag.add_stack(kindness, 1000);
        // Game.refillVendors releases merchandise promised on the next shipment.
        let ready: Vec<_> = campaign
            .triggers
            .iter()
            .filter_map(|flag| flag.strip_suffix("=wait").map(str::to_owned))
            .collect();
        for id in ready {
            campaign.triggers.remove(&format!("{id}=wait"));
            campaign.triggers.insert(id);
        }
        true
    }
}

#[test]
#[ignore = "requires compiled expedition libraries"]
fn restock_needs_more_than_a_tenth_and_runs_once_per_floor() {
    let factory = &crate::content::LIBRARIES["random_plant"];
    let (catalog, data) = crate::content::inventory_tables();
    let stats = Vitals::new(data.physiology);
    let kindness = catalog.find(GoodKind::Item, "good", 0).unwrap();
    let mut bag = Inventory::default();
    let mut run = factory.start(1, 0);
    run.seed = 17;
    let (mut journey, mut room) = Journey::enter(factory.build(&run).unwrap(), None).unwrap();
    let enemy = journey.land.region.encounters["molerat"].clone();
    assert!(enemy.xp > 0 && enemy.hp > 0.);
    journey.land.region.rooms.clear();
    // One corpse and one live resident crossed into the current room.
    let from = [journey.scene.at[0] + 1, journey.scene.at[1], 0];
    let mut neighbor = room.clone();
    neighbor.objects = vec![enemy.clone(); 2];
    neighbor.objects[0].remember_corpse();
    room.objects = vec![enemy; 8];
    for (i, source) in neighbor.objects.iter_mut().enumerate() {
        journey
            .land
            .traffic
            .install(&mut room, journey.scene.at, (from, i), source.clone());
        source.placement = BodyPlacement::Fallen;
        source.enabled = false;
    }
    journey.land.region.rooms.insert(from, neighbor);
    journey
        .campaign
        .write()
        .triggers
        .insert("pending=wait".into());
    assert!(!journey.restock(&room, [], catalog, data, &mut bag, &stats));
    assert_eq!(bag.quantity(kindness), 0);
    // A late spawn leaves only nine residents in the budget.
    room.objects[0].summoned = true;
    assert!(journey.earned_refill(&room, []));
    room.objects[0].summoned = false;
    // The visitor dies here, before the next room snapshot.
    let mut world = World::new();
    world.spawn((
        Prop(room.objects.len() - 1),
        Position(Vec2::ZERO),
        Health(0.),
    ));
    let mut props = world.query::<ActiveProp>();
    assert!(journey.restock(&room, props.iter(&world), catalog, data, &mut bag, &stats));
    room.objects.last_mut().unwrap().remember_corpse();
    assert_eq!(bag.remove_up_to(kindness, 400), 400);
    assert!(!journey.restock(&room, [], catalog, data, &mut bag, &stats));
    assert_eq!(bag.quantity(kindness), 600);
    assert!(journey.campaign.read().triggers.contains("pending"));
    {
        let mut game = journey.campaign.write();
        let game = &mut *game;
        Journey::clear_floor(&mut game.vendors, &mut game.triggers, &room.region);
    }
    assert!(journey.restock(&room, [], catalog, data, &mut bag, &stats));
    assert_eq!(bag.quantity(kindness), 1000);
}
