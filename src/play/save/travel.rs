//! Travel is prepared off to the side. Keep the old expedition and all
//! its return points until the new rooms, entry and outgoing snapshot exist.
use super::*;
use crate::room::{RoomKey, expedition::Run};

// Game.Encounter redirects the first trip until the encounter exit succeeds.
pub(super) fn encounter<'a>(mission: &'a str, journey: &Journey) -> &'a str {
    match mission {
        "random_canter" if !journey.campaign.read().triggers.contains("encounter_way") => "way",
        "random_encl" if !journey.campaign.read().triggers.contains("encounter_post") => "post",
        "stable_pi" => match journey.trigger_value("storm") {
            4 => "stable_pi_atk",
            5 => "stable_pi_surf",
            _ => mission,
        },
        _ => mission,
    }
}

impl Journey {
    pub(crate) fn at_destination(&self, mission: &str, current: &str) -> bool {
        mission == current || encounter(mission, self) == current
    }

    fn pin_access(&self, current: &str, land: &crate::pip_data::Destination) -> MapTravel {
        let campaign = self.campaign.read();
        let unlocked = if campaign.visited_land(&land.id) {
            land.revisit
        } else {
            campaign.triggers.contains(&format!("openland_{}", land.id))
        };
        if !unlocked {
            return MapTravel::Unavailable;
        }
        // Game.checkTravel limits the world map only. Scripted transfers
        // to the ship and the epilogue do not select a map pin.
        let allowed = match journey::trigger_value(&campaign.triggers, "fin") {
            1 => matches!(land.finale, Some(0 | 1)),
            2 => matches!(land.finale, Some(0 | 2)),
            3 => land.finale == Some(2),
            _ => true,
        };
        if !allowed || current == "grave" {
            MapTravel::Finale
        } else {
            MapTravel::Available
        }
    }

    // Land.enterLand gives an explicit entrance priority for this trip only.
    pub(in crate::play) fn arrival_feet(&self, room: &Room, explicit: bool) -> Option<Vec2> {
        self.land
            .checkpoint
            .filter(|_| !explicit)
            .map(|(_, feet)| feet)
            .or_else(|| room.spawn_point())
            .filter(|&feet| room.contains_point(feet))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MapTravel {
    Available,
    Unavailable,
    Finale,
}

#[cfg(feature = "coop")]
impl Atlas {
    // Joining the expedition resumes its live instance, even when the
    // matching pin would normally start a new floor or a story detour.
    pub(in crate::play) fn guest_destination(
        &self,
        id: &str,
        current: &str,
        host_region: &str,
        journey: &Journey,
        data: &PipData,
    ) -> bool {
        if id == current {
            return false;
        }
        if id == host_region {
            return true;
        }
        // A boss locking the host's room cannot lock an unrelated guest's camp.
        self.includes(id)
            && encounter(id, journey) == id
            && data.destinations.iter().any(|land| {
                land.id == id
                    && land.base
                    && land.revisit
                    && journey.pin_access(current, land) == MapTravel::Available
            })
    }

    pub(in crate::play) fn prepare_camp(
        &self,
        id: &str,
        game: &mut crate::play::Shared<journey::CampaignState>,
        host: &Vitals,
        catalog: &Catalog,
        data: &PipData,
    ) -> Result<Landing, String> {
        let campaign = game.read();
        // A visitor may be the first to enter a generated base. Commit its
        // seed only after a successful arrival, just like host travel.
        let fresh = self
            .library(id)
            .filter(|_| !campaign.runs.contains_key(id))
            .map(|book| (book, book.start(host.progress.level, 0)));
        let region = if let Some((book, run)) = &fresh {
            book.build_with_trials(run, &TrialPlan::new())?
        } else {
            self.region(id, &campaign.runs, campaign.trial_plans.get(id))?
        };
        let old = campaign.visited.get(id).cloned();
        let mut landing = Landing::prepare(&campaign, region, old, None, host, catalog, data)?;
        drop(campaign);
        landing.journey.campaign = game.clone();
        if let Some((_, run)) = fresh {
            game.write().runs.insert(id.into(), run);
        }
        Ok(landing)
    }

    /// Read the live rooms for saving, host arrival and last-visitor departure.
    /// The camp remains usable if either the baseline or the capture fails.
    pub(in crate::play) fn capture_camp(
        &self,
        id: &str,
        camp: &World,
        vision: Option<&vision::Vision>,
        difficulty: u8,
    ) -> Result<JourneySave, String> {
        let journey = camp.resource::<Journey>();
        let base = self.baseline(id, journey, difficulty)?;
        let mut rooms = journey.room_states(vision);
        rooms.capture_world(journey.scene.at, camp.resource(), camp)?;
        rooms.occupied(camp.resource())?;
        Ok(rooms.snapshot(&base)?)
    }
}

impl Atlas {
    pub(crate) fn can_start(
        &self,
        mission: &str,
        current: &str,
        journey: &Journey,
        data: &PipData,
    ) -> bool {
        self.map_travel(mission, current, journey, data) == MapTravel::Available
    }

    /// Selecting a mission and actually starting it must agree. An initial
    /// encounter needs both its own map and the intended destination.
    pub(crate) fn map_travel(
        &self,
        mission: &str,
        current: &str,
        journey: &Journey,
        data: &PipData,
    ) -> MapTravel {
        let arrival = encounter(mission, journey);
        let Some(land) = data.destinations.iter().find(|land| land.id == mission) else {
            return MapTravel::Unavailable;
        };
        if journey.boss_fight()
            || journey.at_destination(mission, current)
            || !self.includes(mission)
            || !self.includes(arrival)
        {
            return MapTravel::Unavailable;
        }
        journey.pin_access(current, land)
    }

    pub(crate) fn rune_target(
        &self,
        journey: &Journey,
        current: &str,
        bag: &Inventory,
        catalog: &Catalog,
    ) -> Result<(String, crate::catalog::Id), &'static str> {
        if bag.alicorn() {
            return Err("info/alicornNot");
        }
        if journey.exit_blocked() {
            return Err("info/noUseCombat");
        }
        let game = journey.campaign.read();
        let base = game.base.as_deref().ok_or("info/noReturnBase")?;
        if base == current || !self.includes(base) || game.triggers.contains("noreturn") {
            return Err("info/noReturnHere");
        }
        let rune = catalog
            .find(crate::catalog::Kind::Item, "retr", 0)
            .filter(|&id| bag.quantity(id) > 0)
            .ok_or("info/noReturnHere")?;
        Ok((base.to_owned(), rune))
    }
}

impl LandEntry {
    fn destination<'a>(&self, mission: &'a str, journey: &Journey) -> &'a str {
        // When leaving a detour the script's first-visit flag is still pending.
        if matches!(self, Self::Encounter { .. }) {
            mission
        } else {
            encounter(mission, journey)
        }
    }

    pub(in crate::play) fn arrive_actor(
        &self,
        base: bool,
        emergency: bool,
        stats: &mut Vitals,
        bag: &mut Inventory,
        sats: &mut sats::Sats,
        catalog: &Catalog,
        data: &PipData,
    ) -> bool {
        // Clinic evacuations restore reserves at resurrection, after the blackout.
        let refill = self.refills_reserves(base) && !emergency;
        if refill {
            stats.replenish_for_travel(bag, catalog, data);
        }
        bag.reset_action();
        // Temporary wings survive ordinary room crossings, not a land transfer.
        let lost_flight = stats.remove_effect(data, "potion_fly");
        stats.enter_room();
        if refill {
            sats.refill_for_transition(stats);
        } else {
            sats.clear();
        }
        lost_flight
    }

    fn refills_reserves(&self, base: bool) -> bool {
        match self {
            Self::WorldMap | Self::Checkpoint | Self::ReturnRune => true,
            Self::Transfer(_) | Self::Exit(_) | Self::Encounter { .. } => base,
            Self::NextFloor => false,
        }
    }

    /// Game.beginMission starts a fresh visit only for a non-base map pin.
    /// Checkpoints return to the same floor even after its exit is unlocked.
    fn new_stage(&self, previous: Option<&Run>, base: bool) -> Result<Option<u8>, &'static str> {
        match self {
            Self::WorldMap if !base => Ok(Some(previous.map_or(0, Run::unlocked_stage))),
            Self::WorldMap
            | Self::Transfer(_)
            | Self::Exit(_)
            | Self::Encounter { .. }
            | Self::Checkpoint => Ok(previous.is_none().then_some(0)),
            Self::ReturnRune => Ok(None),
            Self::NextFloor => previous
                .filter(|r| r.cleared)
                .map(|r| Some(r.unlocked_stage()))
                .ok_or("unfinished stage"),
        }
    }
}

// Land.lootLimit follows the character's level on entry, independently
// of whether this region also scales its encounters.
pub(super) fn loot_level(level: u32, triggers: &std::collections::BTreeSet<String>) -> u32 {
    if triggers.contains("firstroom") {
        crate::progression::land_difficulty(level)
    } else {
        0
    }
}

pub(in crate::play) struct Landing {
    pub(in crate::play) journey: Journey,
    pub(in crate::play) room: Room,
    pub(in crate::play) vision: vision::Vision,
    pub(in crate::play) drops: Vec<Drop>,
    pub(in crate::play) player: Player,
    down: bool,
}

impl Landing {
    fn prepare(
        campaign: &journey::CampaignState,
        region: Region,
        old: Option<JourneySave>,
        entry: Option<RoomKey>,
        host: &Vitals,
        catalog: &Catalog,
        data: &PipData,
    ) -> Result<Self, String> {
        let mut region = region.for_campaign(host.difficulty);
        let (mut journey, mut room, mut vision, mut drops) = if let Some(mut old) = old {
            old.triggers.clone_from(&campaign.triggers);
            old.resume_visit(region, catalog, data)?
        } else {
            region.scale_land(crate::progression::land_difficulty(host.progress.level));
            let (mut journey, room) =
                Journey::enter_with_triggers(region, entry, &campaign.triggers)?;
            journey.detect_metal(&room, data, host);
            journey.land.loot_level = loot_level(host.progress.level, &campaign.triggers);
            (journey, room, vision::Vision::default(), Vec::new())
        };
        if let Some(at) = entry {
            journey.arrive_at(at, &mut room, &mut drops)?;
        }
        let (player, down) = arrival(&journey, &room, entry.is_some())?;
        vision.enter(&room, journey.scene.at, &player);
        Ok(Self {
            journey,
            room,
            vision,
            drops,
            player,
            down,
        })
    }
}

impl journey::CampaignState {
    fn leave(&mut self, from: &str, via: &LandEntry) {
        if let LandEntry::Encounter { flag, .. } = via {
            journey::set_trigger(&mut self.triggers, flag, "1");
        }
        if matches!(
            via,
            LandEntry::Exit(_) | LandEntry::Encounter { passed: true, .. }
        ) {
            self.mark_passed(from);
        }
    }

    // A new seed invalidates the previous floor's shops and discovery flags.
    // First-entry loot has already been rolled using the old flags.
    fn enter_floor(&mut self, id: &str, fresh: Option<(Run, Option<TrialPlan>)>, revisit: bool) {
        if revisit || fresh.is_some() {
            self.triggers.insert("firstroom".into());
        }
        if let Some((run, plan)) = fresh {
            self.stages.remove(id);
            self.runs.insert(id.into(), run);
            if let Some(plan) = plan {
                self.trial_plans.insert(id.into(), plan);
            }
            Journey::clear_floor(&mut self.vendors, &mut self.triggers, id);
            #[cfg(feature = "coop")]
            self.party
                .switches
                .retain(|(origin, _)| origin.region != id);
        }
    }
}

impl Session<'_, '_> {
    fn change_land(
        &mut self,
        commands: &mut Commands,
        mission: &str,
        via: LandEntry,
        residents: &mut journey::Residents,
        sats: &mut sats::Sats,
    ) -> Result<(), String> {
        if via == LandEntry::WorldMap {
            if !self
                .atlas
                .can_start(mission, &self.room.region, &self.journey, &self.data)
            {
                return Err("mission unavailable".into());
            }
            if let Some(key) = self.actor.2.departure_error(
                mission,
                self.journey.campaign.read().base.as_deref(),
                || self.actor.1.mass(&self.catalog, &self.data),
            ) {
                return Err(key.into());
            }
        }
        // beginMission checks the selected pin before Encounter redirects it.
        let is_base = |name: &str| {
            self.data
                .destinations
                .iter()
                .find(|land| land.id == name)
                .map(|land| land.base)
        };
        let selected_base = is_base(mission);
        let id = via.destination(mission, &self.journey);
        let arrival_base = if id == mission {
            selected_base
        } else {
            is_base(id)
        };
        let advance = via == LandEntry::NextFloor;
        if advance != (id == self.room.region) || advance && !self.atlas.1.contains_key(id) {
            return Err("invalid floor transition".into());
        }
        let entry = match via {
            LandEntry::Transfer(at) | LandEntry::Exit(at) => at,
            _ => None,
        };
        let campaign = self.journey.campaign.read();
        let (region, fresh) = if let Some(book) = self.atlas.library(id)
            && let Some(stage) =
                via.new_stage(campaign.runs.get(id), selected_base == Some(true))?
        {
            // The first approach is consumed by rangerStory2, not merely
            // entering the area. A restored trip keeps the entrance it drew.
            let stage = if book.layout.conf == 4 {
                u8::from(campaign.triggers.contains("mbase_visited"))
            } else {
                campaign.stages.get(id).copied().unwrap_or(stage)
            };
            let run = book.start(self.actor.2.progress.level, stage);
            let plan = book.draw_trials(&run, &campaign.triggers);
            let region = book.build_with_trials(&run, &plan)?;
            (
                region,
                Some((run, self.atlas.random_floor(id).then_some(plan))),
            )
        } else {
            let region = self
                .atlas
                .region(id, &campaign.runs, campaign.trial_plans.get(id))?;
            (region, None)
        };
        let mut evacuation = self.journey.evacuation_snapshot()?;
        let old = match fresh {
            Some(_) => None,
            #[cfg(feature = "coop")]
            None if let Some(camp) = self.rooms.as_ref().and_then(|rooms| rooms.camps.get(id)) => {
                let vision = &camp.resource::<journey::active::Camp>().vision;
                Some(
                    self.atlas
                        .capture_camp(id, camp, Some(vision), self.actor.2.difficulty)?,
                )
            }
            None if evacuation.as_ref().is_some_and(|save| save.region == id) => evacuation.take(),
            None => campaign.visited.get(id).cloned(),
        };
        let revisit = old.is_some();
        let home = id == Journey::HOME;
        if self.journey.land.respawn_pending && !home {
            return Err("emergency return requires a base".into());
        }
        let Landing {
            mut journey,
            room,
            vision,
            mut drops,
            player,
            down,
        } = Landing::prepare(
            &campaign,
            region,
            old,
            entry,
            &self.actor.2,
            &self.catalog,
            &self.data,
        )?;
        drop(campaign);
        let mut source = None;
        // The console gallery is a throwaway test session, never a map return point.
        let mut previous = if advance
            || self.room.region == crate::play::debug::QUEST_HALL
                && !self.journey.land.respawn_pending
        {
            None
        } else {
            let base =
                self.atlas
                    .baseline(&self.room.region, &self.journey, self.actor.2.difficulty)?;
            let snapshot = self.capture_against(&base, Some(&self.vision))?;
            if self.journey.land.respawn_pending {
                source = Some(base);
            }
            Some(snapshot)
        };
        #[cfg(feature = "coop")]
        let staying = if let Some(rooms) = &self.rooms
            && (!rooms.live.is_empty() || !self.guests.is_empty())
            && self
                .data
                .destinations
                .iter()
                .any(|d| d.id == self.room.region && d.base && d.revisit)
        {
            Some(
                self.journey
                    .recall_point(&self.room)
                    .ok_or("no camp entrance")?,
            )
        } else {
            None
        };
        // CheckPoint.teleport consumes a non-base return only under hardInv.
        // Change the outgoing snapshot once arrival is known to be possible.
        if via == LandEntry::Checkpoint
            && self.actor.2.progress.rules.limited_weight
            && self
                .journey
                .campaign
                .read()
                .runs
                .contains_key(&self.room.region)
            && let Some(past) = &mut previous
        {
            past.spend_return()?;
        }
        // Only spend the rune after both the destination and the departing
        // room's snapshot have been validated. It never spends a checkpoint.
        if via == LandEntry::ReturnRune {
            let (target, rune) = self.atlas.rune_target(
                &self.journey,
                &self.room.region,
                &self.actor.1,
                &self.catalog,
            )?;
            if id != target || !self.actor.1.consume_one(rune) {
                return Err("invalid rune destination".into());
            }
        }
        // Every fallible step is complete. Publish exit rewards together with
        // the destination so a refused transfer cannot clear the source land.
        let (_, bag, stats, _) = &mut *self.actor;
        self.journey.claim_trial(
            &self.room,
            self.drops.iter().map(|(_, d)| d),
            (&self.catalog, &self.data, &mut self.rolls),
            (crate::play::PlayerId::HOST, bag, stats),
            self.real.elapsed(),
            commands,
            player.feet,
        );
        let restocked = advance
            && self.journey.restock(
                &self.room,
                self.props,
                &self.catalog,
                &self.data,
                bag,
                stats,
            );
        journey.campaign = self.journey.campaign.clone();
        let discarded = {
            let mut campaign = journey.campaign.write();
            campaign.leave(&self.room.region, &via);
            if let Some(visit) = evacuation {
                campaign.visited.insert(visit.region.clone(), visit);
            }
            let replaced = campaign.visited.remove(id).is_some();
            let discarded = previous.is_none() || (fresh.is_some() && replaced);
            if let Some(visit) = previous {
                campaign.visited.insert(visit.region.clone(), visit);
            }
            campaign.enter_floor(id, fresh, revisit);
            if home {
                campaign.reach_home();
                self.actor.2.medical = true;
            } else if arrival_base == Some(false) {
                // A detour must resume at the encounter until the exit fires.
                campaign.expedition = Some(id.into());
            } else if selected_base == Some(false) {
                campaign.expedition = Some(mission.into());
            }
            discarded
        };
        if discarded {
            // Only unclaimed rolls on the abandoned instance lose their slots.
            let live = match self.party.as_ref() {
                #[cfg(feature = "coop")]
                Some(_) => self.rooms.as_ref().unwrap().camp_limits(id),
                _ => default(),
            };
            journey.restore_loot_limits(&self.data, &mut drops, live);
        }

        let base = room.base || home || arrival_base == Some(true);
        let (_, bag, stats, _) = &mut *self.actor;
        let lost_flight = via.arrive_actor(
            base,
            source.is_some(),
            stats,
            bag,
            sats,
            &self.catalog,
            &self.data,
        );
        let (center, size) = player.bounds(&room);
        commands.entity(self.actor.0).insert((
            Position(center),
            Collider::rectangle(size.x, size.y),
            player,
        ));
        let mut story = StoryState::arrived(
            self.story.hud_after_scene(),
            &room.region,
            down,
            journey.floor(id),
        );
        if let Some(base) = source {
            journey.evacuate(
                &mut self.journey,
                &self.room,
                residents,
                &mut self.drops,
                base,
                self.vision.take_for_departure(),
            );
            // Preserve the original blackout and resurrection clock. Loading
            // a slot instead always starts from a fresh StoryState.
            story.defeat = self.story.defeat;
        }
        match self.party.as_ref() {
            #[cfg(feature = "coop")]
            Some(_) => {
                commands.entity(self.actor.0).insert((
                    Focus::default(),
                    Pointer::default(),
                    swing::Swing::default(),
                    ranged::Aim::default(),
                ));
                commands.insert_resource(journey::active::Departure {
                    staying: staying.map(|entrance| (entrance, self.vision.take_for_departure())),
                    via,
                    journey,
                    room,
                    drops,
                    story,
                    vision: vision.after_load(&self.vision),
                });
            }
            _ => {
                self.install_world(
                    commands,
                    self.actor.0,
                    (journey, room, vision, drops),
                    story,
                );
                self.loaded.write(Loaded::Travel);
            }
        }
        if lost_flight {
            Focus::queue_effect_end(commands, self.actor.0, "potion_fly", false, center);
        }
        if restocked {
            let actor = self.actor.0;
            commands.queue(move |world: &mut World| {
                world.get_mut::<Focus>(actor).unwrap().notify("info/refill");
            });
        }
        Ok(())
    }
}

pub(super) fn arrival(
    journey: &Journey,
    room: &Room,
    explicit: bool,
) -> Result<(Player, bool), &'static str> {
    let feet = journey
        .arrival_feet(room, explicit)
        .ok_or("no return point")?;
    let mut player = Player::new(feet);
    // Land.setGGToSpawnPoint also gives an entrance a small forward step.
    player.velocity.x = 3. * SPEED_UNIT;
    // Place the area title opposite a high entrance (Game.enterToCurLand).
    let title_below = (room.rows as f32 - feet.y) * TILE < 300.;
    Ok((player, title_below))
}

#[test]
fn an_explicit_entrance_cannot_borrow_the_checkpoint() {
    let room = crate::creature::tests::arena();
    let feet = vec2(3., 1.);
    let mut journey = Journey::default();
    journey.land.checkpoint = Some((journey.scene.at, feet));
    assert!(arrival(&journey, &room, true).is_err());
    assert_eq!(arrival(&journey, &room, false).unwrap().0.feet, feet);
}

pub(super) fn departed(
    journey: Res<Journey>,
    story: Res<StoryState>,
    screen: Option<Res<LoadScreen>>,
    triggers: Res<Messages<Trigger>>,
    campaign: Option<(Res<PartyRules>, Res<Messages<StoryRequest>>)>,
) -> bool {
    // Pit pickups can enqueue take scripts and quotas in FixedLast. Settle
    // them on the old land before replacing its scripts and recounting drops.
    if journey.land.travel.is_none() || !triggers.is_empty() {
        return false;
    }
    // A guest can trigger a one-shot script even on the last step of
    // departure. Finish it before the destination replaces StoryState.
    if let Some((_, requests)) = campaign
        && (!story.scripts_idle() || script_requested(&requests))
    {
        return false;
    }
    journey.land.respawn_pending || (story.departed() && screen.is_none_or(|s| s.ready))
}

// Unlike the solo in-place switch, this can exchange the driving World.
// Run the same validation and preparation outside the previous schedule.
#[cfg(feature = "coop")]
pub(in crate::play) fn change_map(main: &mut World) {
    if main
        .get_resource::<Journey>()
        .is_some_and(|j| j.land.travel.is_some())
        && main.contains_resource::<Atlas>()
        && main.run_system_cached(departed).unwrap()
    {
        let receipts = main.resource::<Messages<ItemTaken>>().get_cursor_current();
        main.run_system_cached(travel).unwrap();
        if let Some(ready) = main.remove_resource::<journey::active::Departure>() {
            ready.install(main, receipts);
        }
    }
}

pub(super) fn travel(
    mut session: Session,
    mut commands: Commands,
    mut residents: journey::Residents,
    mut sats: crate::LocalActor<&mut sats::Sats>,
) {
    let Some((id, via)) = session.journey.land.travel.take() else {
        return;
    };
    if let Err(error) = session.change_land(&mut commands, &id, via, &mut residents, &mut sats) {
        recovery::travel_failed(format_args!("Unable to enter {id}: {error}"));
        if !session.journey.land.respawn_pending {
            *session.story = StoryState::loaded(session.story.hud_after_scene());
        }
    }
}

#[test]
#[ignore = "requires the compiled camp and inventory"]
fn an_exit_marks_its_source_only_after_successful_arrival() {
    use crate::room::Effect;
    use bevy::ecs::system::RunSystemOnce;

    let (mut world, ..) = strike::mortal_target();
    world.init_resource::<Time<Real>>();
    world.init_resource::<Language>();
    world.init_resource::<StoryState>();
    world.init_resource::<Messages<StoryRequest>>();
    world.init_resource::<Messages<StoryCommand>>();
    world.init_resource::<Messages<quests::Change>>();
    world.init_resource::<Messages<Loaded>>();
    journey::init_transfer(&mut world);
    let source = crate::play::debug::QUEST_HALL;
    let target = Journey::HOME;
    let flag = format!("passed_{source}");
    world.resource_mut::<Room>().region = source.into();
    world.resource_mut::<Room>().objects[0].actions =
        vec![Effect::GoToLand(target.into(), None), Effect::Passed];
    world.insert_resource(Atlas::from(MapData(
        BTreeMap::from([(target.into(), Vec::new())]),
        default(),
    )));
    let depart = |world: &mut World| {
        world.write_message(Trigger::Use(0, PlayerId::HOST));
        world.run_system_once(events::resolve).unwrap();
        let journey = world.resource::<Journey>();
        assert!(matches!(
            journey.land.travel,
            Some((_, LandEntry::Exit(None)))
        ));
        assert!(!journey.campaign.read().triggers.contains(&flag));
        world.resource_mut::<StoryState>().depart_in_blackout();
        world.write_message(Trigger::LimitPicked("book_cm".into()));
        assert!(!world.run_system_once(departed).unwrap());
        world.run_system_once(events::resolve).unwrap();
        assert!(world.run_system_once(departed).unwrap());
        world.run_system_once(travel).unwrap();
    };
    depart(&mut world);
    assert_eq!(world.resource::<Room>().region, source);
    assert!(
        !world
            .resource::<Journey>()
            .campaign
            .read()
            .triggers
            .contains(&flag)
    );

    let game = crate::content::test_game();
    world.insert_resource(read_regions(game).unwrap().0);
    depart(&mut world);
    assert_eq!(world.resource::<Room>().region, target);
    assert!(
        world
            .resource::<Journey>()
            .campaign
            .read()
            .triggers
            .contains(&flag)
    );
    assert_eq!(world.resource::<Journey>().trigger_value("book_cm"), 2);
}

#[test]
fn limited_drops_start_scaling_after_the_first_visit() {
    let mut triggers = std::collections::BTreeSet::new();
    assert_eq!(loot_level(7, &triggers), 0);
    triggers.insert("firstroom".into());
    for (level, expected) in [(1, 1), (29, 28), (30, 29), (31, 29), (100, 29)] {
        assert_eq!(loot_level(level, &triggers), expected);
    }
}

#[test]
fn the_home_pin_follows_the_main_quest() {
    let mut journey = Journey::default();
    for (flag, expected) in [
        ("storm", "stable_pi"),
        ("storm=3", "stable_pi"),
        ("storm=4", "stable_pi_atk"),
        ("storm=5", "stable_pi_surf"),
    ] {
        journey.campaign.write().triggers.insert(flag.into());
        assert_eq!(encounter("stable_pi", &journey), expected);
        journey.campaign.write().triggers.remove(flag);
    }
    assert_eq!(encounter("stable_pi", &journey), "stable_pi");
}

#[test]
fn only_non_base_map_pins_restart_a_visit() {
    use LandEntry::*;
    let mut run = Run {
        seed: 17,
        stage: 2,
        difficulty: 7.,
        cleared: false,
        entrance: None,
    };
    assert_eq!(WorldMap.new_stage(None, true), Ok(Some(0)));
    assert_eq!(WorldMap.new_stage(Some(&run), true), Ok(None));
    assert_eq!(WorldMap.new_stage(Some(&run), false), Ok(Some(2)));
    assert!(NextFloor.new_stage(Some(&run), false).is_err());
    run.cleared = true;
    assert_eq!(Checkpoint.new_stage(Some(&run), false), Ok(None));
    assert_eq!(ReturnRune.new_stage(Some(&run), true), Ok(None));
    assert_eq!(WorldMap.new_stage(Some(&run), false), Ok(Some(3)));
    assert_eq!(NextFloor.new_stage(Some(&run), false), Ok(Some(3)));
}

#[test]
#[ignore = "requires the compiled campaign atlas"]
fn travel_checks_the_real_first_encounter_and_rune_availability() {
    let (_, catalog, data, mut atlas) = debug::staged_data();
    let mut journey = Journey::default();
    journey.reach_home();
    let mission = "random_canter";
    assert_eq!(
        atlas.map_travel(mission, Journey::HOME, &journey, &data),
        MapTravel::Unavailable
    );
    journey
        .campaign
        .write()
        .triggers
        .insert(format!("openland_{mission}"));
    assert!(atlas.can_start(mission, Journey::HOME, &journey, &data));
    assert_eq!(
        atlas.map_travel(mission, mission, &journey, &data),
        MapTravel::Unavailable
    );
    atlas.0.remove("way").unwrap();
    assert!(!atlas.can_start(mission, Journey::HOME, &journey, &data));
    journey
        .campaign
        .write()
        .triggers
        .insert("encounter_way".into());
    assert!(atlas.can_start(mission, Journey::HOME, &journey, &data));
    assert_eq!(
        atlas.map_travel(mission, "grave", &journey, &data),
        MapTravel::Finale
    );

    let mut bag = Inventory::default();
    let rune = catalog.find(crate::catalog::Kind::Item, "retr", 0).unwrap();
    assert_eq!(
        atlas.rune_target(&journey, mission, &bag, &catalog),
        Err("info/noReturnHere")
    );
    bag.add_stack(rune, 1);
    assert_eq!(
        atlas.rune_target(&journey, mission, &bag, &catalog),
        Ok((Journey::HOME.to_owned(), rune))
    );
    assert_eq!(
        atlas.rune_target(&journey, Journey::HOME, &bag, &catalog),
        Err("info/noReturnHere")
    );
    journey.campaign.write().triggers.insert("noreturn".into());
    assert_eq!(
        atlas.rune_target(&journey, mission, &bag, &catalog),
        Err("info/noReturnHere")
    );
    journey.campaign.write().triggers.remove("noreturn");
    journey.campaign.write().base = None;
    assert_eq!(
        atlas.rune_target(&journey, mission, &bag, &catalog),
        Err("info/noReturnBase")
    );
    journey.spotted(PlayerId::HOST, None);
    assert_eq!(
        atlas.rune_target(&journey, mission, &bag, &catalog),
        Err("info/noUseCombat")
    );
    bag.set_alicorn(&catalog, true);
    assert_eq!(
        atlas.rune_target(&journey, mission, &bag, &catalog),
        Err("info/alicornNot")
    );
    assert_eq!(bag.quantity(rune), 1);
}

#[cfg(feature = "coop")]
#[test]
#[ignore = "requires the compiled campaign atlas"]
fn guests_resume_a_camp_without_taking_the_expeditions_return_point() {
    let (_, catalog, data, atlas) = debug::staged_data();
    let mut host = Vitals::new(data.physiology);
    host.progress.level = 20;
    let mut field = Journey::default();
    field.reach_home();
    field.campaign.write().triggers.insert("firstroom".into());
    let return_point = Some(([2, 1, 0], vec2(4., 3.)));
    field.land.checkpoint = return_point;
    field
        .campaign
        .write()
        .triggers
        .insert("openland_stable_pi".into());
    field
        .campaign
        .write()
        .triggers
        .insert("openland_random_sewer".into());
    let may_enter = |id: &str, current: &str, j: &Journey| {
        atlas.guest_destination(id, current, "random_plant", j, &data)
    };
    assert!(may_enter("random_plant", "rbl", &field));
    assert!(!may_enter("random_sewer", "rbl", &field));
    assert!(may_enter("stable_pi", "rbl", &field));
    field.set_trigger("storm", "4");
    assert!(!may_enter("stable_pi", "rbl", &field));
    assert!(may_enter("rbl", "random_plant", &field));

    let Landing {
        mut journey,
        mut room,
        vision,
        ..
    } = atlas
        .prepare_camp("rbl", &mut field.campaign, &host, &catalog, &data)
        .unwrap();
    assert!(journey.land.checkpoint.is_none());
    let station = room
        .objects
        .iter()
        .position(|o| o.kind == Kind::Station && o.body && o.interactive)
        .unwrap();
    room.objects[station].interactive = false;
    journey.land.region.rooms.insert(journey.scene.at, room);
    let base = atlas.baseline("rbl", &journey, host.difficulty).unwrap();
    let visit = JourneySave::snapshot_dormant(&base, &journey, &vision).unwrap();
    journey.campaign.write().visited.insert("rbl".into(), visit);
    assert_eq!(field.land.checkpoint, return_point);
    host.progress.level = 100;
    let revisit = atlas
        .prepare_camp("rbl", &mut field.campaign, &host, &catalog, &data)
        .unwrap();
    assert!(!revisit.room.objects[station].interactive);
    assert_eq!(revisit.journey.land.loot_level, 19);
}

#[test]
#[ignore = "requires the compiled factory and inventory"]
fn checkpoint_returns_and_depleted_doorway_reserves_survive_reentry() {
    let book = &crate::content::LIBRARIES["random_plant"];
    let (catalog, data) = crate::content::inventory_tables();
    let run = Run {
        seed: 17,
        ..book.start(1, 0)
    };
    let make = |difficulty| book.build(&run).unwrap().for_campaign(difficulty);
    let (mut journey, room) = Journey::enter(make(2), None).unwrap();
    let index = room
        .objects
        .iter()
        .position(|o| o.kind == Kind::Checkpoint)
        .unwrap();
    let point = &room.objects[index];
    let feet = point.checkpoint_feet();
    journey.reach_home();
    assert!(point.opened && point.offers_action(&journey));
    assert_eq!(journey.land.checkpoint, Some((journey.scene.at, feet)));
    assert_eq!(
        point.checkpoint_destination(&journey).as_deref(),
        Some("rbl")
    );
    journey.campaign.write().triggers.insert("noreturn".into());
    assert!(point.checkpoint_destination(&journey).is_none());
    journey.campaign.write().triggers.remove("noreturn");

    let (&key, _) = journey
        .land
        .region
        .rooms
        .iter()
        .find(|(_, r)| r.objects.iter().any(|o| o.reinforcement.is_some()))
        .unwrap();
    let mut area = journey.land.region.rooms.remove(&key).unwrap();
    let quota = area
        .objects
        .iter()
        .find_map(|o| o.reinforcement.as_ref())
        .unwrap()
        .limit;
    assert!(quota > 0);
    let mut rng = fastrand::Rng::with_seed(17);
    let mut world = World::new();
    for _ in 0..quota {
        assert!(spawn_reinforcement(
            &mut area,
            &mut journey,
            &mut world.commands(),
            &mut rng,
            crate::play::ReserveCall::Alarm,
        ));
    }
    let defeated = area.objects.last_mut().unwrap();
    defeated.hp = 0.;
    let code = defeated.code.clone();
    journey.land.region.rooms.insert(key, area);
    let mut save =
        JourneySave::snapshot_on_entry(&make(2), &journey, &room, &vision::Vision::default())
            .unwrap();
    save.spend_return().unwrap();
    let (mut restored, active, ..) = save.restore(make(2), catalog, data).unwrap();
    restored.campaign.write().base = Some("rbl".into());
    assert_eq!(restored.land.checkpoint, Some((journey.scene.at, feet)));
    assert!(
        active.objects[index]
            .checkpoint_destination(&restored)
            .is_none()
    );
    let mut area = restored.land.region.rooms.remove(&key).unwrap();
    assert!(area.objects.iter().any(|o| o.code == code && o.hp == 0.));
    assert!(!spawn_reinforcement(
        &mut area,
        &mut restored,
        &mut world.commands(),
        &mut rng,
        crate::play::ReserveCall::Alarm,
    ));
}
