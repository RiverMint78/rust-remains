//! UnitTransmitter and UnitSpectre share a source clock but have no
//! ordinary patrol or weapon.
use super::*;

#[derive(Clone, Copy)]
pub(super) enum Field {
    Transmitter { gain: f32 },
    Spectre { visible: bool },
}

/// UnitMsp and UnitTransmitter probe the ground first. Only a suspended
/// placement can use the ceiling or the first available side wall.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Mount {
    Ceiling,
    Wall(f32),
}

impl Mount {
    pub(super) fn locate(room: &Room, center: &mut Vec2, size: Vec2) -> Option<(Self, IVec2)> {
        let feet = Brain::feet_at(*center, size);
        let support = |offset: Vec2| {
            let point = feet + offset / TILE;
            room.solid_support(point).then(|| point.floor().as_ivec2())
        };
        if support(vec2(0., -10.)).is_some() {
            return None;
        }
        if let Some(cell) = support(vec2(0., 50.)) {
            // A saved transform may already contain the mounting offset.
            // Rebuild it from the authored cell to keep reloads idempotent.
            center.y = feet.y.floor() + size.y * 0.5 + 1. / TILE;
            return Some((Self::Ceiling, cell));
        }
        for side in [-1., 1.] {
            if let Some(cell) = support(vec2(side * 40., 10.)) {
                center.x = feet.x.floor() + 0.5 + side * ((40. / TILE - size.x) * 0.5 - 1. / TILE);
                return Some((Self::Wall(side), cell));
            }
        }
        None
    }
}

pub(super) fn transmitter_mount(
    room: &Room,
    center: &mut Vec2,
    obj: &crate::room::Object,
    facing: &mut f32,
    rotation: &mut f32,
) -> Option<Anchor> {
    // A box-borne speaker must not attach to a passing wall.
    *facing = 1.;
    if obj.shelf_transmitter() {
        return None;
    }
    let (mount, cell) = Mount::locate(room, center, obj.size.into())?;
    match mount {
        Mount::Ceiling => {
            center.y += 10. / TILE;
            *rotation = -std::f32::consts::FRAC_PI_2;
        }
        Mount::Wall(side) => *facing = -side,
    }
    Some(Anchor::Surface(mount, cell))
}

fn attenuation(distance: f32, radius: f32) -> f32 {
    (2. * (1. - distance / radius)).clamp(0., 1.)
}

impl Brain {
    pub(crate) fn reveal_spectre(&mut self) -> bool {
        if let Some(Field::Spectre { visible }) = &mut self.field {
            *visible = true;
            return true;
        }
        false
    }

    #[cfg(feature = "client")]
    pub(crate) fn opacity(&self) -> f32 {
        if matches!(self.field, Some(Field::Spectre { visible: false })) {
            0.
        } else {
            self.veil.alpha()
        }
    }

    fn spectre_step(&mut self, body: &Body, stats: &Stats, target: &mut Victim, pip: &PipData) {
        let center = body.center();
        let player = target.player.center(body.room);
        if self.decision.is_multiple_of(10) {
            let observer = body.observer(stats, self.facing, self.level, self.notice_delay);
            // UnitSpectre keeps aiState=1 after findCel clears celUnit.
            // It can still follow through walls, but loses its attacks.
            let (contact, alerted) = if body.room.protects_player() {
                (Detection::None, false)
            } else {
                target.senses.find_target(
                    body.room,
                    target.player,
                    &target.vitals.bonuses,
                    observer,
                )
            };
            self.tracking = contact == Detection::Seen;
            if alerted {
                self.mode = Mode::Pursue;
                self.reveal_spectre();
                self.walk = (self.walk + 0.01).min(stats.run);
            }
            self.target = player;
            self.facing = if self.target.x > center.x { 1. } else { -1. };
        }
        if self.mode == Mode::Pursue {
            self.velocity += flight::steer(self.target - center, stats.acceleration * SPEED);
            if self.velocity.length_squared() > (self.walk * SPEED).powi(2) {
                self.velocity *= 0.8;
            }
            if body.wet {
                self.velocity *= 0.9;
            }
            if self.tracking && self.decision == 0 && target.vitals.add_effect(pip, "horror", 3.) {
                target.focus.notify("eff_start/horror");
            }
        }
        let angle = (-4. * self.velocity.x / SPEED).to_radians();
        self.rotation += (angle - self.rotation) * 0.25;
    }

    pub(super) fn field_step(
        &mut self,
        players: &mut [AvatarItem],
        index: usize,
        body: &Body,
        species: &Species,
        source: Entity,
        events: &mut Interactions,
    ) {
        let tick = self.decision;
        let stats = &species.stats;
        match self.field {
            Some(Field::Spectre { .. }) => {
                let mut victim = players[index].victim();
                self.spectre_step(body, stats, &mut victim, &events.pip);
                if self.tracking
                    && !body.room.protects_player()
                    && victim.senses.touch(body, victim.player)
                {
                    victim.contact(
                        events.contact_resources(),
                        Contact::Body,
                        (self, species, None, body.center()),
                        body.room,
                    );
                }
            }
            Some(Field::Transmitter { ref mut gain }) if tick.is_multiple_of(3) => {
                *gain = (*gain + 0.05).min(1.);
                let emitter = body.center();
                for (index, player) in players.iter_mut().enumerate() {
                    if !player.vitals.active()
                        || player.senses.pacifies(self.hostility.player(*player.id))
                    {
                        continue;
                    }
                    let target =
                        player.player.feet + Vec2::Y * player.player.height(body.room) * 0.75;
                    let distance = emitter.distance(target) * TILE;
                    let volume = attenuation(distance, 1000.).min(*gain);
                    if index == 0 && volume > 0. {
                        events
                            .sounds
                            .write(SpatialCue(Cue("transmitter".into(), volume), body.feet));
                        if tick.is_multiple_of(15) {
                            events.noises.transmitter(
                                source,
                                body.feet + Vec2::Y * (10. / TILE),
                                volume,
                            );
                        }
                    }
                    let intensity = attenuation(distance, 400.);
                    if tick == 0 && intensity > 0. && !body.room.protects_player() {
                        let victim = player.victim();
                        let protection =
                            Protection::equipped(victim.bag, &events.catalog, &events.pip);
                        let raw = stats.damage * self.level.contact() * intensity;
                        let amount = protection.hit_with_impact(
                            victim.player,
                            victim.vitals,
                            raw,
                            stats.contact,
                            victim.bag,
                            victim.focus,
                        );
                        if amount > 0. {
                            events.commands.write_message(CombatNumber {
                                kind: NumberKind::Player(victim.id),
                                center: victim.player.center(body.room),
                                amount,
                                time: events.time.elapsed_secs_f64(),
                            });
                        }
                    }
                }
            }
            _ => {}
        }
        self.decision = (tick + 1) % 30;
    }
}

#[test]
#[ignore = "requires the compiled spectre and psychic effects"]
fn spectre_keeps_pursuing_but_cannot_refresh_horror_through_walls() {
    let pip = &crate::content::PIP;
    let data = &crate::content::CREATURES;
    let stats = &data.entries["spectre"].stats;
    let mut room = super::tests::arena();
    let mut target = Victim {
        id: PlayerId::HOST,
        player: &mut Player::new(vec2(6., 1.)),
        vitals: &mut Vitals::new(pip.physiology),
        bag: &mut Inventory::default(),
        focus: &mut default(),
        senses: &mut default(),
    };
    let mut brain = Brain {
        facing: 1.,
        walk: stats.walk,
        ..default()
    };
    for blocked in [false, true, false] {
        room.tiles[2 * 8 + 4].solid = blocked;
        let body = Body::dry(&room, vec2(1., 1.), Vec2::splat(2.));
        brain.spectre_step(&body, stats, &mut target, pip);
        assert!(brain.mode == Mode::Pursue);
        assert_eq!(brain.tracking, !blocked);
        let fear = &mut target.vitals.effects[0];
        assert_eq!(fear.id, "horror");
        assert_eq!(fear.seconds, if blocked { 2. } else { 3. });
        fear.seconds = 2.;
    }
}
