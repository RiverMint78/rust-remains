//! Each observer has a cursor per source queue. Fixed and frame readers
//! consume their own buffers in the presentation world, even across stalls.
use crate::{
    breakable::{DoorBreak, TileImpact},
    creature::{
        Burst, GhoulWave, HitFx, Ripple,
        view::{ElectricArc, Flash, Fleck, Metal, StatusParticle, SummonBurst},
    },
    hud::SpeakerLine,
    motor::MotionEvent,
    play::{
        Bubble, CameraImpulse, CombatNumber, CriticalHealth, Freed, ItemTaken, LevelUp, NumberKind,
        PlayerEmission, RemoteUnlock, TrapEffect, save::Loaded,
    },
    pulse::{Gunner, PulseFx},
    story::StoryCommand,
};
use bevy::{ecs::message::MessageCursor, prelude::*};

struct Queue<T: Message> {
    cursor: MessageCursor<T>,
    pending: Vec<T>,
}

impl<T: Message> Default for Queue<T> {
    fn default() -> Self {
        Self {
            cursor: default(),
            pending: vec![],
        }
    }
}

impl<T: Message + Clone> Queue<T> {
    fn collect(&mut self, world: &World, entering: bool) {
        let events = world.resource::<Messages<T>>();
        if entering {
            // The older buffer may still belong to the previous visit.
            self.cursor = events.get_cursor_current();
            self.pending
                .extend(events.iter_current_update_messages().cloned());
        } else {
            self.pending.extend(self.cursor.read(events).cloned());
        }
    }
}

macro_rules! effects {
    ($($name:ident: $ty:ty),+ $(,)?) => {
        #[derive(Default)]
        pub(super) struct Effects {
            $($name: Queue<$ty>,)+
        }

        impl Effects {
            pub(super) fn install(app: &mut App) {
                $(app.add_message::<$ty>();)+
            }

            pub(super) fn collect(&mut self, world: &World, entering: bool) {
                $(self.$name.collect(world, entering);)+
            }

            pub(super) fn publish(&mut self, view: &mut World, ids: &super::observe::Ids) {
                if !self.loaded.pending.is_empty() {
                    crate::breakable::reset_marks(view);
                }
                self.remap(ids);
                $(if !self.$name.pending.is_empty() {
                    view.write_message_batch(self.$name.pending.drain(..));
                })+
            }
        }
    };
}

effects! {
    bursts: Burst,
    hits: HitFx,
    arcs: ElectricArc,
    flashes: Flash,
    flecks: Fleck,
    metal: Metal,
    statuses: StatusParticle,
    summons: SummonBurst,
    ripples: Ripple,
    waves: GhoulWave,
    bubbles: Bubble,
    emissions: PlayerEmission,
    unlocks: RemoteUnlock,
    traps: TrapEffect,
    shakes: CameraImpulse,
    throws: crate::play::TeleThrow,
    ghosts: crate::play::summon::GhostFlash,
    doors: DoorBreak,
    tiles: TileImpact,
    motion: MotionEvent,
    pulses: PulseFx,
    levels: LevelUp,
    critical: CriticalHealth,
    numbers: CombatNumber,
    pickups: ItemTaken,
    freed: Freed,
    speech: SpeakerLine,
    story: StoryCommand,
    trades: crate::pip::OpenTrade,
    loaded: Loaded,
}

impl Effects {
    fn remap(&mut self, ids: &super::observe::Ids) {
        for burst in &mut self.bursts.pending {
            burst.source = ids.get(burst.source);
        }
        for status in &mut self.statuses.pending {
            status.source = ids.get(status.source);
        }
        for ripple in &mut self.ripples.pending {
            ripple.source = ripple.source.map(|id| ids.get(id));
        }
        for event in &mut self.throws.pending {
            event.entity = ids.get(event.entity);
        }
        for unlock in &mut self.unlocks.pending {
            unlock.0 = ids.get(unlock.0);
        }
        for number in &mut self.numbers.pending {
            match &mut number.kind {
                NumberKind::Creature { target, .. }
                | NumberKind::CreatureMiss(target)
                | NumberKind::Status(target, _) => *target = ids.get(*target),
                _ => {}
            }
        }
        for pulse in &mut self.pulses.pending {
            if let PulseFx::Cast {
                gunner: Gunner::Companion(id),
                ..
            }
            | PulseFx::Afterglow {
                gunner: Gunner::Companion(id),
                ..
            } = pulse
            {
                *id = ids.get(*id);
            }
        }
        for freed in &mut self.freed.pending {
            freed.0 = ids.get(freed.0);
        }
        for line in &mut self.speech.pending {
            line.0 = ids.get(line.0);
        }
        for trade in &mut self.trades.pending {
            trade.0 = ids.get(trade.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_observers_keep_all_steps_and_skip_the_previous_visit() {
        let mut source = App::new();
        Effects::install(&mut source);
        let mut views = [(); 2].map(|_| {
            let mut view = App::new();
            Effects::install(&mut view);
            (view, Effects::default(), MessageCursor::<Flash>::default())
        });
        let source = source.world_mut();
        source.write_message(Flash("old", Vec2::ZERO));
        source.resource_mut::<Messages<Flash>>().update();
        let mut entering = true;
        for steps in [0, 1, 4, 8, 0] {
            for i in 0..steps {
                source.resource_mut::<Messages<Flash>>().update();
                source.write_message(Flash("blast", Vec2::X * i as f32));
                for (_, stream, _) in &mut views {
                    stream.collect(source, false);
                }
            }
            for (view, stream, reader) in &mut views {
                stream.collect(source, entering);
                stream.publish(view.world_mut(), &default());
                let seen = reader.read(view.world().resource()).map(|f| f.1.x);
                assert!(seen.eq((0..steps).map(|i| i as f32)));
            }
            entering = false;
        }
    }
}
