//! The existing views read Journey, including the map, the quest log and
//! checkpoint lights. Keep their own copy of those inputs. No live campaign
//! handle, sleeping physics world, transfer queue or save crosses this boundary.
use super::*;

impl Journey {
    pub(crate) fn observe(&self, view: &mut Self, entering: bool, menu: bool, map: bool) {
        let src = &self.land;
        let dst = &mut view.land;
        let at = self.scene.at;
        view.scene.at = at;
        view.scene.battle.clone_from(&self.scene.battle);
        view.scene.surface_ambush = self.scene.surface_ambush;
        dst.checkpoint = src.checkpoint;
        dst.travel.clone_from(&src.travel);
        if entering {
            dst.region_id.clone_from(&src.region_id);
            dst.region.start = src.region.start;
            dst.region.exit = src.region.exit;
            dst.region.shafts.clone_from(&src.region.shafts);
            dst.region
                .trial_origins
                .clone_from(&src.region.trial_origins);
            dst.region.skies.clone_from(&src.region.skies);
            dst.region.colors.clone_from(&src.region.colors);
            dst.region.rooms.clone_from(&src.region.rooms);
        } else {
            if src.region.colors.get(&at) != dst.region.colors.get(&at) {
                dst.region.colors.clone_from(&src.region.colors);
            }
            // Neighbours can still be fighting while the map is open.
            for (at, room) in &src.region.rooms {
                let other = dst.region.rooms.get_mut(at).unwrap();
                if room.sight.revision != other.sight.revision
                    || room.template != other.template
                    || map
                {
                    room.observe(other);
                }
            }
        }
        let live = self.campaign.read();
        let mut copy = view.campaign.write();
        if live.triggers != copy.triggers {
            copy.triggers.clone_from(&live.triggers);
        }
        if copy.party.host_keys != live.party.host_keys {
            copy.party.host_keys.clone_from(&live.party.host_keys);
        }
        if menu || entering {
            if map {
                dst.survey.clone_from(&src.survey);
            }
            if copy.notes != live.notes {
                copy.notes.clone_from(&live.notes);
            }
            if copy.defeats != live.defeats {
                copy.defeats.clone_from(&live.defeats);
            }
            if copy.objectives.counts != live.objectives.counts
                || copy.objectives.reputation != live.objectives.reputation
            {
                copy.objectives.clone_from(&live.objectives);
            }
            if copy.stages != live.stages {
                copy.stages.clone_from(&live.stages);
            }
            if copy.runs != live.runs {
                copy.runs.clone_from(&live.runs);
            }
            copy.base.clone_from(&live.base);
            copy.expedition.clone_from(&live.expedition);
        }
    }
}

// Retain authored data and its heap allocations on an unchanged placement.
// Object equality includes nested actor, device, trap and artwork state.
impl Room {
    pub(crate) fn observe(&self, view: &mut Room) {
        // A power switch can change the template without changing sight.
        if self.template != view.template {
            view.template.clone_from(&self.template);
        }
        view.last_spawn = self.last_spawn;
        view.levit_off = self.levit_off;
        view.port_off = self.port_off;
        view.pet_off = self.pet_off;
        view.des_off = self.des_off;
        view.tremor = self.tremor;
        view.sight = self.sight;
        if view.trial != self.trial {
            view.trial.clone_from(&self.trial);
        }
        if view.tiles != self.tiles {
            view.tiles.clone_from(&self.tiles);
        }
        view.objects.truncate(self.objects.len());
        for (old, obj) in view.objects.iter_mut().zip(&self.objects) {
            if old != obj {
                old.clone_from(obj);
            }
        }
        view.objects
            .extend_from_slice(&self.objects[view.objects.len()..]);
    }
}

#[test]
fn a_power_switch_and_trial_completion_reach_the_next_observation() {
    use crate::room::GridPower;
    let mut source = Room::test_grid(3, 2);
    source.name = "power".into();
    source.levit_off = true;
    source.port_off = true;
    source.pet_off = true;
    let mut view = source.clone();
    source.set_power(GridPower::Off);
    source.release_trial_abilities();
    source.tiles[1].broken = true;
    source.observe(&mut view);
    assert_eq!(view.power(), Some(GridPower::Off));
    assert!(!view.port_off && !view.levit_off && !view.pet_off);
    assert!(view.tiles[1].broken);
    source.set_power(GridPower::On);
    source.observe(&mut view);
    assert_eq!(view.power(), Some(GridPower::On));
}
