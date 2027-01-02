//! The scene timeline keeps moving while a dialogue waits for input.
//! Only an explicit frame stop or the next scene selection changes it.
use super::{
    Running, StoryState,
    data::{Scene, SceneClip, Texts},
};
use bevy::prelude::MouseButton;

#[derive(Clone)]
pub(super) struct Playback {
    pub clip: SceneClip,
    pub held_ticks: usize,
    pub ending: &'static str,
    pub page: usize,
    pub reading: bool,
    restore_hud: bool,
    restore_control: bool,
}

impl Playback {
    pub fn advance(&mut self) {
        if self.clip.frame < self.clip.stop {
            self.clip.frame += 1;
        } else {
            self.held_ticks = self.held_ticks.wrapping_add(1);
        }
    }

    pub fn read_page(&mut self, click: Option<MouseButton>, texts: &Texts) -> bool {
        match click {
            None => return false,
            Some(MouseButton::Left) if self.page + 1 < texts.lines[self.ending].len() => {
                self.page += 1;
                return false;
            }
            Some(_) => self.reading = false,
        }
        true
    }
}

impl StoryState {
    // World.ggDieStep hands the whole screen to this script at the blackout.
    // Discard any pending dialogue and clicks from before the fatal hit.
    pub(crate) fn fail_finale(&mut self) {
        *self = Self {
            control: false,
            hud: false,
            black: 1.,
            running: Some(Running {
                origin: None,
                script: "gameover".into(),
                owner: String::new(),
                next: 0,
                delay: 0,
            }),
            revision: self.revision.wrapping_add(1),
            ..Self::default()
        };
    }

    pub(crate) fn game_over(&self) -> bool {
        self.cinema
            .as_ref()
            .is_some_and(|scene| scene.clip.scene == Scene::GameOver)
            || self
                .running
                .as_ref()
                .is_some_and(|r| r.script == "gameover")
    }

    #[cfg(feature = "client")]
    pub(crate) fn can_reopen_load(&self) -> bool {
        self.running.is_none() && self.game_over()
    }

    // The last page can transfer directly to another land without a
    // scene-clear instruction. Only the scene hides the HUD in that case.
    #[cfg(any(feature = "client", test))]
    pub(crate) fn hud_after_scene(&self) -> bool {
        self.cinema
            .as_ref()
            .map_or(self.hud, |scene| scene.restore_hud)
    }

    pub(super) fn show_scene(&mut self, clip: Option<SceneClip>) {
        if let Some(old) = self.cinema.take() {
            self.hud = old.restore_hud;
            self.control = old.restore_control && self.departure.is_none();
        }
        if let Some(clip) = clip {
            self.cinema = Some(Playback {
                clip,
                held_ticks: 0,
                ending: if clip.scene == Scene::GameOver {
                    "end_bad"
                } else if self.good_ending {
                    "end_good"
                } else {
                    "end_norm"
                },
                page: 0,
                reading: false,
                restore_hud: self.hud,
                restore_control: self.control,
            });
            self.control = false;
            self.hud = false;
        }
    }
}

#[test]
fn epilogue_transfer_preserves_the_hud_before_the_scene() {
    for hud in [true, false] {
        let mut state = StoryState {
            hud,
            running: Some(Running {
                origin: None,
                script: "endgame".into(),
                owner: String::new(),
                next: 0,
                delay: 0,
            }),
            ..Default::default()
        };
        state.show_scene(Some(SceneClip {
            scene: Scene::Endgame,
            frame: 1,
            stop: 1,
        }));
        assert!(!state.can_travel());
        state.depart_in_blackout();
        assert!(state.departed() && !state.hud);
        assert_eq!(state.hud_after_scene(), hud);
    }
}
