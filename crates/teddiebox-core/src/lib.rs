#![no_std]

pub mod battery;
pub mod checksum;
pub mod crash;
pub mod cue;
pub mod cushion;
pub mod gesture;
pub mod i2c;
pub mod input;
pub mod known_figures;
mod led;
pub mod networks;
pub mod pipe;
pub mod place;
pub mod plate;
mod playback;
pub mod position;
pub mod power;
pub mod scan;
pub mod setup_request;
pub mod sounds;
pub mod status;
pub mod supervisor;
pub mod tone;
mod types;
mod volume;
pub mod walk;
pub mod wav;

pub use battery::{BatteryConfig, BatteryLevel, BatteryModel, BatterySampler};
pub use led::{brightness, colour_for, led_for, LedBrightness, PlaybackKind, FULL_BRIGHTNESS};
pub use playback::{ContentIndex, Freshness, Playback, Unavailable};
pub use types::*;
pub use volume::{db_for, VolumeLimit, VolumeModel, START as START_VOLUME};

/// The `heapless` whose `String` and `Vec` this workspace's crates take and
/// return. The firmware and the fuzz targets are workspaces of their own that
/// pass these types in, so they use this one rather than declaring their own:
/// a second declaration can name another major version, which the compiler
/// treats as different types.
pub use heapless;

use gesture::{Gesture, Holds};
use heapless::Vec;
use teddiebox_config::{Config, TapForward};

/// Upper bound on the actions one event may produce.
pub const MAX_ACTIONS: usize = 8;

pub type Actions = Vec<Action, MAX_ACTIONS>;

/// Everything that can happen to the box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Periodic tick. Drives timeouts; the only way time advances.
    Tick(Millis),
    EarDown(Ear, Millis),
    /// The ear has been down long enough to count as a hold, not a tap.
    ///
    /// Sent by the task that reads the ear's pin. The reducer only sees
    /// events and ticks at most once a second, so it cannot notice the moment
    /// a press becomes a hold. This lets a chapter change while the ear is
    /// still held down.
    EarHeld(Ear, Millis),
    EarUp(Ear, Millis),
    TagPresent(TagUid),
    TagAbsent,
    /// The pack voltage to judge, in millivolts, from [`BatterySampler`]:
    /// every two minutes.
    Battery(u32),
    Charger(bool),
    /// The story played to its end. Sent by the playback task.
    PlaybackEnded,
    /// Content for this tag is now available locally.
    ContentReady(TagUid),
    /// What the server said about a cached story, in answer to
    /// [`Action::Revalidate`].
    Revalidated(TagUid, Freshness),
    /// Content for this tag could not be obtained, and why.
    ContentMissing(TagUid, Unavailable),
    /// The box was slapped on one side, at the time given. The accelerometer
    /// detects and latches it, so this arrives once per slap, however late it
    /// is read.
    Slap(Side, Millis),
    /// The box leans to one side, at the time given. Sent about once a
    /// second for as long as it leans.
    Tilt(Side, Millis),
    /// The parental volume limit for each output: from the card, or from the
    /// server.
    VolumeLimits {
        speaker: VolumeLimit,
        headphones: VolumeLimit,
    },
    /// A plug went into the headphone socket, or came out of it, at the time
    /// given.
    ///
    /// Sent by the task that polls the codec's headset-detect register. The
    /// socket has no switch the ESP32 can read, and no codec interrupt pin for
    /// it is known to work on this board.
    Headphones(bool, Millis),
    /// The box turned upside down, or back. From the accelerometer, as stock
    /// firmware decides it.
    UpsideDown(bool),
    /// Whether offline mode is on, as the card records it at boot.
    Offline(bool),
}

/// Everything the firmware may be asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Play {
        tag: TagUid,
        from: Position,
    },
    Pause,
    Stop,
    SeekTo(Position),
    NextTrack,
    PrevTrack,
    /// Play the chapter playing from its start.
    RestartChapter,
    /// Move the story back a little; see `teddiebox_audio::SEEK_PAGES`.
    Rewind,
    /// Move the story on a little, if it is long enough.
    FastForward,
    /// Where the sound should go. The firmware only mutes or unmutes the
    /// speaker. It does not change its own record of what is plugged in; only
    /// the headphone-detect code writes that.
    SetOutput(Output),
    /// The level to play at, as both the volume step and the codec's dB.
    ///
    /// The dB value is included so the firmware does not need to know which
    /// output is active to convert the step; that would be a second copy of
    /// state that could disagree with the reducer. The step is included for
    /// the console output and for tests.
    SetVolume {
        step: Volume,
        db: i8,
    },
    SetLed(LedState),
    SavePosition {
        tag: TagUid,
        pos: Position,
    },
    RequestContent(TagUid),
    /// Ask the server whether the story cached for this figure is still
    /// current.
    ///
    /// Answered by [`Event::Revalidated`]. Nothing plays until then: replacing
    /// a file while it plays would need two open handles on one file and a
    /// rename, and the SD card library supports neither.
    Revalidate(TagUid),
    /// Stop a download that is no longer needed.
    AbortFetch,
    PlayPrompt(Prompt),
    /// Play a short sound about a press, over whatever is playing.
    PlayCue(cue::Cue),
    PowerOff(PowerOffReason),
    /// Restart into the setup portal.
    EnterSetup,
    /// Turn offline mode off.
    GoOnline,
    /// Join the network now and check for what is new.
    ConnectNow,
    /// Put the box's own settings back to their defaults.
    ResetSettings,
    /// Forget everything about the network and start setup afresh.
    FactoryReset,
}

impl Action {
    /// Whether playback goes somewhere new: a story starts, or a skip.
    fn jumps(&self) -> bool {
        matches!(
            self,
            Self::Play { .. } | Self::NextTrack | Self::PrevTrack | Self::RestartChapter
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CoreConfig {
    pub battery: BatteryConfig,
    /// Milliseconds of inactivity after which the box powers itself off.
    pub idle_timeout_ms: Millis,
}

impl Default for CoreConfig {
    fn default() -> Self {
        Self {
            battery: BatteryConfig::default(),
            idle_timeout_ms: 5 * 60 * 1_000,
        }
    }
}

#[derive(Debug)]
pub struct Core {
    config: CoreConfig,
    /// One per [`Output`], indexed by it. Each output keeps its own volume, so
    /// turning the headphones down does not change the speaker's level.
    volumes: [VolumeModel; 2],
    output: Output,
    battery: BatteryModel,
    playback: Playback,
    charging: bool,
    /// Set by the first charger reading, which is not a change: the box may
    /// have been on the charger all along.
    charger_seen: bool,
    ear_down: [Option<Millis>; 2],
    /// Set when a hold has already skipped a chapter or given a gesture, so
    /// the release that follows does nothing.
    ear_spent: [bool; 2],
    /// The gestures this press has given; see [`gesture`].
    holds: Holds,
    upside_down: bool,
    /// Stock's offline mode: the box does not use the network.
    offline: bool,
    led: LedState,
    last_activity: Millis,
    last_tick: Millis,
    /// Set once the idle timeout has asked the box to park, so it asks once
    /// and not on every tick.
    ///
    /// Never cleared: parking cuts the power rails, and only a reset (which
    /// creates a new `Core`) brings the box back.
    asked_to_park: bool,
    /// Set by the firmware when something the reducer cannot see is keeping
    /// the box in use. See [`Core::note_in_use`].
    externally_in_use: bool,
    /// Whether a held ear skips a chapter. See [`Core::note_ears_skip`].
    ears_skip: bool,
    /// When playback last jumped: a story started, or a skip. A skip back
    /// counts from it; see [`SKIP_BACK_WINDOW_S`].
    last_jump: Option<Millis>,
    /// What slaps and tilts do. See [`Core::note_tilt_and_tap`].
    tilt_and_tap: TiltAndTap,
    /// When a plug last went in or came out; see [`HEADPHONE_SLAP_GUARD_MS`].
    headphones_changed: Option<Millis>,
}

/// How long after a headphone change a slap is ignored: plugging or pulling
/// the plug jolts the box. Stock firmware's 2 s.
const HEADPHONE_SLAP_GUARD_MS: Millis = 2_000;

/// What slaps and tilts do: stock's "Tilt and tap" settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TiltAndTap {
    /// Whether slaps and tilts do anything at all.
    pub enabled: bool,
    /// The side whose slap skips forward; the other skips back.
    pub forward: Side,
}

impl TiltAndTap {
    /// Stock firmware's defaults: on, and left skips forward,
    /// as Tonies' own instructions say.
    pub const STOCK: Self = Self {
        enabled: true,
        forward: Side::Left,
    };

    /// What the card says, and stock's default for what it does not.
    pub fn from_card(config: &Config) -> Self {
        Self {
            enabled: config.tilt_and_tap.unwrap_or(Self::STOCK.enabled),
            forward: match config.tap_forward {
                Some(TapForward::Left) => Side::Left,
                Some(TapForward::Right) => Side::Right,
                None => Self::STOCK.forward,
            },
        }
    }
}

/// A skip back up to this many whole seconds after the last jump goes to the
/// previous chapter; a later one starts the chapter playing again. Stock
/// firmware's `seconds_since(..) < 11`.
const SKIP_BACK_WINDOW_S: Millis = 10;

impl Core {
    pub fn new(config: CoreConfig) -> Self {
        Self {
            config,
            volumes: [VolumeModel::new(VolumeLimit::NONE); 2],
            output: Output::Speaker,
            battery: BatteryModel::new(config.battery),
            playback: Playback::new(),
            charging: false,
            charger_seen: false,
            ear_down: [None, None],
            ear_spent: [false, false],
            holds: Holds::new(),
            upside_down: false,
            offline: false,
            ears_skip: true,
            led: LedState::Booting,
            last_activity: 0,
            last_tick: 0,
            asked_to_park: false,
            externally_in_use: false,
            last_jump: None,
            tilt_and_tap: TiltAndTap::STOCK,
            headphones_changed: None,
        }
    }

    pub fn volume(&self) -> Volume {
        self.volumes[self.output as usize].current()
    }

    pub fn output(&self) -> Output {
        self.output
    }

    /// Records how far the story has got, so lifting the figure can save it.
    ///
    /// Not an `Event`: it makes no decision and is called once per decoded
    /// frame, far more often than anything else. It only updates RAM; the
    /// firmware writes the position to the card.
    pub fn note_position(&mut self, pos: Position) {
        self.playback.note_position(pos);
    }

    /// Records that something the reducer cannot see is keeping the box in
    /// use, so the idle timeout does not park it in the middle of a job.
    ///
    /// Not an `Event`, for the same reason as [`Core::note_position`]. The
    /// reducer only knows about figures on the box. A console `play` or
    /// `taf` runs while the reducer is `Idle`, and a `batlog` run can last
    /// hours without making a sound.
    pub fn note_in_use(&mut self, in_use: bool) {
        self.externally_in_use = in_use;
    }

    /// Steps the volume for one ear and asks for its cue, or asks for the
    /// limit cue if the volume is already at its end.
    fn step_volume(&mut self, ear: Ear, actions: &mut Actions) {
        let output = self.output;
        let model = &mut self.volumes[output as usize];
        let changed = match ear {
            Ear::Larger => model.up(),
            Ear::Smaller => model.down(),
        };
        match changed {
            Some(step) => {
                let _ = actions.push(Action::SetVolume {
                    step,
                    db: db_for(output, step),
                });
                let _ = actions.push(Action::PlayCue(match ear {
                    Ear::Larger => cue::Cue::VolumeUp,
                    Ear::Smaller => cue::Cue::VolumeDown,
                }));
            }
            None => {
                let _ = actions.push(Action::PlayCue(cue::Cue::VolumeLimit));
            }
        }
    }

    /// Sets whether holding an ear skips a chapter (a setting on the card).
    ///
    /// Either way the volume changes when the ear is released, as on a stock
    /// box.
    pub fn note_ears_skip(&mut self, skips: bool) {
        self.ears_skip = skips;
    }

    /// Sets what slaps and tilts do (settings on the card).
    pub fn note_tilt_and_tap(&mut self, settings: TiltAndTap) {
        self.tilt_and_tap = settings;
    }

    /// Whether the box is busy with anything.
    ///
    /// A download counts: a whole story takes longer to download than the
    /// idle timeout. Charging does not: the charger wakes the box, so a box
    /// on it sleeps when idle, as on stock.
    fn in_use(&self) -> bool {
        self.externally_in_use
            || matches!(
                self.playback.kind(),
                PlaybackKind::Playing | PlaybackKind::Fetching
            )
    }

    pub fn handle<I: ContentIndex>(&mut self, event: Event, index: &I) -> Actions {
        let mut actions = Actions::new();
        let at = self.time_of(event);
        self.update_clock(event, at);
        if self.dispatch(event, at, index, &mut actions) {
            self.refresh_led(&mut actions);
        }
        if actions.iter().any(Action::jumps) {
            self.last_jump = Some(at);
        }
        actions
    }

    /// Events with a timestamp happened then; the others at the last tick,
    /// the only clock the core has.
    fn time_of(&self, event: Event) -> Millis {
        match event {
            Event::Tick(at)
            | Event::EarDown(_, at)
            | Event::EarHeld(_, at)
            | Event::EarUp(_, at)
            | Event::Slap(_, at)
            | Event::Tilt(_, at)
            | Event::Headphones(_, at) => at,
            Event::TagPresent(_)
            | Event::TagAbsent
            | Event::ContentReady(_)
            | Event::Revalidated(..)
            | Event::ContentMissing(..)
            | Event::PlaybackEnded
            | Event::Battery { .. }
            | Event::Charger(_)
            | Event::VolumeLimits { .. }
            | Event::UpsideDown(_)
            | Event::Offline(_) => self.last_tick,
        }
    }

    /// Battery and charger events are not activity: the box samples its
    /// battery even when unused, and counting that would keep it awake
    /// forever.
    fn update_clock(&mut self, event: Event, at: Millis) {
        match event {
            Event::Tick(now) => self.last_tick = now,
            Event::EarDown(..)
            | Event::EarHeld(..)
            | Event::EarUp(..)
            | Event::Slap(..)
            | Event::Tilt(..)
            | Event::TagPresent(_)
            | Event::TagAbsent
            | Event::ContentReady(_)
            | Event::Revalidated(..)
            | Event::ContentMissing(..)
            | Event::PlaybackEnded
            // Somebody plugged or unplugged something, so this is activity.
            | Event::Headphones(..) => self.last_activity = at,
            // Turning the box over is not activity: it may roll in a bag.
            Event::Battery { .. }
            | Event::Charger(_)
            | Event::VolumeLimits { .. }
            | Event::UpsideDown(_)
            | Event::Offline(_) => {}
        }
    }

    /// Applies the event and returns whether the LED should be refreshed
    /// afterward — false only for an ear edge that turned out to be a
    /// no-op (already released, or already used for a skip/step).
    fn dispatch<I: ContentIndex>(
        &mut self,
        event: Event,
        at: Millis,
        index: &I,
        actions: &mut Actions,
    ) -> bool {
        match event {
            Event::Tick(now) => {
                // While the box is in use, keep moving the last-activity time
                // forward. Otherwise a job longer than the timeout would power
                // the box off the moment it ended.
                if self.in_use() {
                    self.last_activity = now;
                } else if !self.asked_to_park
                    && now.saturating_sub(self.last_activity) >= self.config.idle_timeout_ms
                {
                    self.asked_to_park = true;
                    let _ = actions.push(Action::PowerOff(PowerOffReason::Idle));
                }
                if let Some(gesture) = self.holds.check(self.ear_down, now, self.upside_down) {
                    self.handle_gesture(gesture, actions);
                }
            }

            Event::UpsideDown(upside_down) => self.upside_down = upside_down,
            Event::Offline(offline) => self.offline = offline,

            Event::EarDown(ear, at) => self.handle_ear_down(ear, at),
            // A hold skips a chapter while the ear is still down. Only one
            // skip per press, however long the ear is held.
            Event::EarHeld(ear, at) => return self.handle_ear_held(ear, at, actions),
            Event::EarUp(ear, _) => return self.handle_ear_up(ear, actions),

            Event::TagPresent(tag) => {
                extend(
                    actions,
                    self.playback.on_tag_present(tag, index, self.offline),
                );
            }
            Event::TagAbsent => extend(actions, self.playback.on_tag_absent()),
            Event::ContentReady(tag) => {
                extend(actions, self.playback.on_content_ready(tag, index));
            }
            Event::Revalidated(tag, freshness) => {
                extend(actions, self.playback.on_revalidated(tag, freshness, index));
            }
            Event::ContentMissing(tag, why) => {
                extend(actions, self.playback.on_content_missing(tag, why));
            }

            Event::Battery(pack_mv) => self.handle_battery(pack_mv, actions),

            Event::Charger(on) => self.handle_charger(on, actions),

            Event::PlaybackEnded => extend(actions, self.playback.on_playback_ended()),

            Event::Slap(side, _) => return self.handle_slap(side, at, actions),
            Event::Tilt(side, _) => return self.handle_tilt(side, actions),

            // Change the output and its volume, nothing else. The story keeps
            // playing, so a child who pulls the plug does not lose their
            // place.
            Event::Headphones(plugged, _) => self.handle_headphones(plugged, at, actions),

            Event::VolumeLimits {
                speaker,
                headphones,
            } => self.handle_volume_limits(speaker, headphones, actions),
        }
        true
    }

    fn handle_ear_down(&mut self, ear: Ear, at: Millis) {
        self.ear_down[ear as usize] = Some(at);
        self.ear_spent[ear as usize] = false;
        self.holds.pressed(ear as usize);
    }

    /// As stock firmware acts on them. Holding one ear connects now only while
    /// nothing plays, and offline says it cannot; entering setup turns offline
    /// mode off first. The ears the gesture used change no volume when let go.
    fn handle_gesture(&mut self, gesture: Gesture, actions: &mut Actions) {
        match gesture {
            Gesture::OneEar if self.playback.kind() == PlaybackKind::Playing => return,
            Gesture::OneEar if self.offline => {
                let _ = actions.push(Action::PlayPrompt(Prompt::Unavailable(
                    Unavailable::Offline,
                )));
            }
            Gesture::OneEar => {
                let _ = actions.push(Action::ConnectNow);
            }
            Gesture::BothEars => {
                if self.offline {
                    self.offline = false;
                    let _ = actions.push(Action::GoOnline);
                    let _ = actions.push(Action::PlayPrompt(Prompt::BackOnline));
                }
                let _ = actions.push(Action::EnterSetup);
            }
            Gesture::BothEarsUpsideDown if self.charging => {
                let _ = actions.push(Action::FactoryReset);
            }
            Gesture::BothEarsUpsideDown => {
                let _ = actions.push(Action::ResetSettings);
            }
        }
        for (spent, down) in self.ear_spent.iter_mut().zip(self.ear_down) {
            *spent |= down.is_some();
        }
    }

    /// Returns `false` if skipping is off, or the ear was already released or
    /// already used — nothing changed, so the caller should not refresh the
    /// LED either.
    ///
    /// Both ears held is the start of a gesture, not two skips.
    fn handle_ear_held(&mut self, ear: Ear, at: Millis, actions: &mut Actions) -> bool {
        let both = self.ear_down.iter().all(Option::is_some);
        if !self.ears_skip
            || both
            || self.ear_down[ear as usize].is_none()
            || self.ear_spent[ear as usize]
        {
            return false;
        }
        self.ear_spent[ear as usize] = true;
        let _ = actions.push(match ear {
            Ear::Larger => Action::NextTrack,
            Ear::Smaller => self.skip_back(at),
        });
        true
    }

    /// Returns `false` if slaps are off, no story is playing, or the slap
    /// came just after a headphone change: nothing changed.
    fn handle_slap(&mut self, side: Side, at: Millis, actions: &mut Actions) -> bool {
        let jolted = self
            .headphones_changed
            .is_some_and(|changed| at < changed + HEADPHONE_SLAP_GUARD_MS);
        if !self.tilt_and_tap_acts() || jolted {
            return false;
        }
        let _ = actions.push(if side == self.tilt_and_tap.forward {
            Action::NextTrack
        } else {
            self.skip_back(at)
        });
        true
    }

    /// Left rewinds and right fast-forwards, as on stock, whichever way
    /// `tap_forward` turns the slaps. Returns `false` if tilts are off or no
    /// story is playing: nothing changed.
    fn handle_tilt(&mut self, side: Side, actions: &mut Actions) -> bool {
        if !self.tilt_and_tap_acts() {
            return false;
        }
        let _ = actions.push(match side {
            Side::Left => Action::Rewind,
            Side::Right => Action::FastForward,
        });
        true
    }

    /// Whether a slap or tilt does anything now: the setting is on and a
    /// story is playing, as stock firmware requires.
    fn tilt_and_tap_acts(&self) -> bool {
        self.tilt_and_tap.enabled && self.playback.kind() == PlaybackKind::Playing
    }

    /// Back goes to the previous chapter soon after a jump, so pressing it
    /// twice goes back a chapter; otherwise it starts the chapter playing
    /// again.
    fn skip_back(&self, at: Millis) -> Action {
        let soon = self
            .last_jump
            .is_some_and(|jump| at.saturating_sub(jump) / 1_000 <= SKIP_BACK_WINDOW_S);
        if soon {
            Action::PrevTrack
        } else {
            Action::RestartChapter
        }
    }

    /// Returns `false` for a release without a matching press, or one
    /// already used for a skip or a volume step — nothing changed.
    fn handle_ear_up(&mut self, ear: Ear, actions: &mut Actions) -> bool {
        let was_down = self.ear_down[ear as usize].take().is_some();
        if !was_down {
            return false;
        }
        if self.ear_spent[ear as usize] {
            self.ear_spent[ear as usize] = false;
            return false;
        }
        self.step_volume(ear, actions);
        true
    }

    /// Lowers an output's volume to its new limit at once. Only the output
    /// playing now is told to the codec; the other plays at its own level
    /// when it is chosen.
    fn handle_volume_limits(
        &mut self,
        speaker: VolumeLimit,
        headphones: VolumeLimit,
        actions: &mut Actions,
    ) {
        for (output, limit) in [(Output::Speaker, speaker), (Output::Headphones, headphones)] {
            let lowered = self.volumes[output as usize].set_limit(limit);
            if let (Some(step), true) = (lowered, output == self.output) {
                let _ = actions.push(Action::SetVolume {
                    step,
                    db: db_for(output, step),
                });
            }
        }
    }

    fn handle_headphones(&mut self, plugged: bool, at: Millis, actions: &mut Actions) {
        self.headphones_changed = Some(at);
        self.output = if plugged {
            Output::Headphones
        } else {
            Output::Speaker
        };
        let _ = actions.push(Action::SetOutput(self.output));
        let step = self.volumes[self.output as usize].current();
        let _ = actions.push(Action::SetVolume {
            step,
            db: db_for(self.output, step),
        });
    }

    /// Warns when the battery falls low, and when it falls critical says so and
    /// powers off, as stock firmware does. Each happens once: the level only
    /// changes back up.
    fn handle_battery(&mut self, pack_mv: u32, actions: &mut Actions) {
        match self.battery.judge(pack_mv, self.charging) {
            Some(BatteryLevel::Low) => {
                let _ = actions.push(Action::PlayPrompt(Prompt::BatteryLow));
            }
            Some(BatteryLevel::Critical) => {
                let _ = actions.push(Action::PlayPrompt(Prompt::BatteryCritical));
                let _ = actions.push(Action::PowerOff(PowerOffReason::PackEmpty));
            }
            Some(BatteryLevel::Ok) | None => {}
        }
    }

    /// Plugging in clears a low battery and plays the charger tone, as stock
    /// firmware does. Unplugging is judged by the next battery reading,
    /// which [`BatterySampler`] takes at once.
    ///
    /// A change is activity, as a press is; the reading every two seconds is
    /// not.
    fn handle_charger(&mut self, on: bool, actions: &mut Actions) {
        let changed = on != self.charging && self.charger_seen;
        let plugged_in = changed && on;
        if changed {
            self.last_activity = self.last_tick;
        }
        self.charging = on;
        self.charger_seen = true;
        if plugged_in {
            self.battery.note_plugged_in();
            let _ = actions.push(Action::PlayCue(cue::Cue::ChargerIn));
        }
    }

    /// Appends a `SetLed` action when the indicator should change.
    fn refresh_led(&mut self, actions: &mut Actions) {
        let want = led_for(
            self.playback.kind(),
            self.battery.level(),
            self.charging,
            self.offline,
        );
        if want != self.led {
            self.led = want;
            let _ = actions.push(Action::SetLed(want));
        }
    }
}

/// Appends every action `new` yields, in order.
fn extend(actions: &mut Actions, new: impl IntoIterator<Item = Action>) {
    for act in new {
        let _ = actions.push(act);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cue::Cue;

    const TAG: TagUid = TagUid([1, 2, 3, 4, 5, 6, 7, 8]);

    /// The idle timeout of `CoreConfig::default()`.
    const IDLE_MS: Millis = 5 * 60 * 1_000;

    struct Index;
    impl ContentIndex for Index {
        fn is_available(&self, _tag: TagUid) -> bool {
            true
        }
        fn saved_position(&self, _tag: TagUid) -> Position {
            Position::Exact { page: 1 }
        }
        fn wants_revalidation(&self, _tag: TagUid) -> bool {
            false
        }
    }

    /// A card with nothing on it, so a test can reach `State::Fetching`.
    struct Unknown;
    impl ContentIndex for Unknown {
        fn is_available(&self, _tag: TagUid) -> bool {
            false
        }
        fn saved_position(&self, _tag: TagUid) -> Position {
            Position::Start
        }
        fn wants_revalidation(&self, _tag: TagUid) -> bool {
            false
        }
    }

    /// A core as the box starts it, with stock's battery thresholds.
    fn core() -> Core {
        Core::new(CoreConfig::default())
    }

    /// A core playing a story, placed at boot.
    fn playing() -> Core {
        let mut c = core();
        c.handle(Event::TagPresent(TAG), &Index);
        c
    }

    fn contains(actions: &Actions, wanted: Action) -> bool {
        actions.contains(&wanted)
    }

    /// A press and release of `ear` at `at`, too short to be a hold. Returns
    /// what the release asked for.
    fn tap(c: &mut Core, ear: Ear, at: Millis) -> Actions {
        c.handle(Event::EarDown(ear, at), &Index);
        c.handle(Event::EarUp(ear, at + 100), &Index)
    }

    /// A press of `ear` at `at` that the firmware reports as a hold. Returns
    /// what the hold asked for.
    fn hold(c: &mut Core, ear: Ear, at: Millis) -> Actions {
        c.handle(Event::EarDown(ear, at), &Index);
        c.handle(Event::EarHeld(ear, at + 600), &Index)
    }

    fn battery_reading(pack_mv: u32) -> Event {
        Event::Battery(pack_mv)
    }

    /// Feeds the same battery reading `times` times and counts the low-battery
    /// warnings they asked for.
    fn low_warnings(c: &mut Core, pack_mv: u32, times: usize) -> usize {
        (0..times)
            .map(|_| c.handle(battery_reading(pack_mv), &Index))
            .map(|actions| {
                actions
                    .iter()
                    .filter(|&&a| a == Action::PlayPrompt(Prompt::BatteryLow))
                    .count()
            })
            .sum()
    }

    /// Lifting a figure saves the position the story had reached, not the one
    /// it started at.
    #[test]
    fn a_lifted_figure_saves_where_the_story_had_reached() {
        // Given
        let mut c = core();
        c.handle(Event::TagPresent(TAG), &Index);
        c.note_position(Position::Exact { page: 412 });

        // When
        let actions = c.handle(Event::TagAbsent, &Index);

        // Then
        assert!(contains(
            &actions,
            Action::SavePosition {
                tag: TAG,
                pos: Position::Exact { page: 412 }
            }
        ));
    }

    /// The larger ear turns the volume up, as on a stock box.
    #[test]
    fn a_tap_on_the_larger_ear_raises_the_volume() {
        // Given
        let mut c = core();
        assert_eq!(c.volume(), Volume(8));

        // When
        let actions = tap(&mut c, Ear::Larger, 0);

        // Then
        assert_eq!(c.volume(), Volume(9));
        assert!(contains(
            &actions,
            Action::SetVolume {
                step: Volume(9),
                db: -12
            }
        ));
    }

    #[test]
    fn a_tap_on_the_smaller_ear_lowers_the_volume() {
        // Given
        let mut c = core();
        let before = c.volume();

        // When
        tap(&mut c, Ear::Smaller, 0);

        // Then
        assert!(c.volume() < before);
    }

    /// A stock box changes the volume when the ear is released, not when it
    /// is pressed.
    #[test]
    fn with_skipping_off_a_press_leaves_the_volume() {
        // Given
        let mut c = core();
        c.note_ears_skip(false);
        let before = c.volume();

        // When
        let actions = c.handle(Event::EarDown(Ear::Larger, 0), &Index);

        // Then
        assert_eq!(c.volume(), before);
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::SetVolume { .. })),
            "{actions:?}"
        );
    }

    #[test]
    fn with_skipping_off_the_release_changes_the_volume() {
        // Given
        let mut c = core();
        c.note_ears_skip(false);
        assert_eq!(c.volume(), Volume(8));
        c.handle(Event::EarDown(Ear::Larger, 0), &Index);

        // When
        let actions = c.handle(Event::EarUp(Ear::Larger, 100), &Index);

        // Then
        assert_eq!(c.volume(), Volume(9));
        assert!(contains(
            &actions,
            Action::SetVolume {
                step: Volume(9),
                db: -12
            }
        ));
    }

    #[test]
    fn with_skipping_off_a_hold_skips_nothing_and_its_release_changes_the_volume() {
        // Given
        let mut c = core();
        c.note_ears_skip(false);
        c.handle(Event::EarDown(Ear::Larger, 0), &Index);

        // When
        let held = c.handle(Event::EarHeld(Ear::Larger, 600), &Index);
        c.handle(Event::EarUp(Ear::Larger, 2_000), &Index);

        // Then
        assert!(!contains(&held, Action::NextTrack), "{held:?}");
        assert_eq!(c.volume(), Volume(9));
    }

    /// With skipping on, a press might become a hold, so the volume waits for
    /// the release. Otherwise every skip would also change the volume.
    #[test]
    fn with_skipping_on_a_press_still_waits_for_the_release() {
        // Given
        let mut c = core();
        let before = c.volume();

        // When
        let actions = c.handle(Event::EarDown(Ear::Larger, 0), &Index);

        // Then
        assert_eq!(c.volume(), before);
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::SetVolume { .. })),
            "{actions:?}"
        );
    }

    #[test]
    fn with_skipping_off_a_release_at_the_ceiling_plays_the_limit_cue() {
        // Given
        let mut c = core();
        c.note_ears_skip(false);
        for i in 0..10 {
            tap(&mut c, Ear::Larger, i * 200);
        }
        c.handle(Event::EarDown(Ear::Larger, 5_000), &Index);

        // When
        let actions = c.handle(Event::EarUp(Ear::Larger, 5_100), &Index);

        // Then
        assert!(contains(&actions, Action::PlayCue(Cue::VolumeLimit)));
    }

    /// The press was used for the skip, so the release must not also change
    /// the volume.
    #[test]
    fn the_release_after_a_hold_does_nothing() {
        // Given
        let mut c = core();
        let before = c.volume();
        hold(&mut c, Ear::Larger, 0);

        // When
        let actions = c.handle(Event::EarUp(Ear::Larger, 2_000), &Index);

        // Then
        assert!(actions.is_empty(), "{actions:?}");
        assert_eq!(c.volume(), before);
    }

    /// One hold skips one chapter, however long the ear is held.
    #[test]
    fn holding_on_after_the_skip_does_not_skip_again() {
        // Given
        let mut c = core();
        hold(&mut c, Ear::Larger, 0);

        // When
        let again = c.handle(Event::EarHeld(Ear::Larger, 1_200), &Index);

        // Then
        assert!(!contains(&again, Action::NextTrack), "{again:?}");
    }

    /// The firmware decides when a press becomes a hold. A release with no
    /// `EarHeld` before it is a tap, however long it took.
    #[test]
    fn a_release_with_no_hold_before_it_is_a_tap_however_long_it_took() {
        // Given
        let mut c = core();
        assert_eq!(c.volume(), Volume(8));
        c.handle(Event::EarDown(Ear::Larger, 0), &Index);

        // When
        let actions = c.handle(Event::EarUp(Ear::Larger, 10_000), &Index);

        // Then
        assert_eq!(c.volume(), Volume(9));
        assert!(contains(
            &actions,
            Action::SetVolume {
                step: Volume(9),
                db: -12
            }
        ));
        assert!(!contains(&actions, Action::NextTrack));
    }

    #[test]
    fn a_hold_without_a_press_is_ignored() {
        // Given
        let mut c = core();

        // When
        let actions = c.handle(Event::EarHeld(Ear::Larger, 600), &Index);

        // Then
        assert!(actions.is_empty());
    }

    #[test]
    fn a_tap_on_the_larger_ear_beeps_up() {
        // Given
        let mut c = core();

        // When
        let actions = tap(&mut c, Ear::Larger, 0);

        // Then
        assert!(
            contains(&actions, Action::PlayCue(Cue::VolumeUp)),
            "{actions:?}"
        );
    }

    #[test]
    fn a_tap_on_the_smaller_ear_beeps_down() {
        // Given
        let mut c = core();

        // When
        let actions = tap(&mut c, Ear::Smaller, 0);

        // Then
        assert!(
            contains(&actions, Action::PlayCue(Cue::VolumeDown)),
            "{actions:?}"
        );
    }

    /// The limit cue sounds at the bottom of the scale as well as the top:
    /// no separate sound for the bottom was observed on a stock box.
    #[test]
    fn a_tap_at_the_volume_floor_plays_the_limit_cue() {
        // Given
        let mut c = core();
        for i in 0..10 {
            tap(&mut c, Ear::Smaller, i * 200);
        }

        // When
        let actions = tap(&mut c, Ear::Smaller, 5_000);

        // Then
        assert!(
            contains(&actions, Action::PlayCue(Cue::VolumeLimit)),
            "{actions:?}"
        );
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::SetVolume { .. })),
            "{actions:?}"
        );
    }

    /// A hold is a skip; its sound comes from playback, which knows whether
    /// the skip happened. The reducer asks for no volume cue.
    #[test]
    fn a_hold_asks_for_no_volume_cue() {
        // Given
        let mut c = core();

        // When
        let actions = hold(&mut c, Ear::Larger, 0);

        // Then
        assert!(
            !actions.iter().any(|a| matches!(a, Action::PlayCue(_))),
            "{actions:?}"
        );
    }

    #[test]
    fn a_tap_at_the_volume_ceiling_plays_the_limit_cue_instead_of_changing_volume() {
        // Given
        let mut c = core();
        for i in 0..10 {
            tap(&mut c, Ear::Larger, i * 200);
        }

        // When
        let actions = tap(&mut c, Ear::Larger, 5_000);

        // Then
        assert!(contains(&actions, Action::PlayCue(Cue::VolumeLimit)));
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::SetVolume { .. })),
            "{actions:?}"
        );
    }

    /// The skip happens while the ear is still held: waiting for the release
    /// makes the box feel unresponsive.
    #[test]
    fn a_long_press_on_the_right_ear_skips_forward() {
        // Given
        let mut c = core();

        // When
        let actions = hold(&mut c, Ear::Larger, 0);

        // Then
        assert!(contains(&actions, Action::NextTrack));
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::SetVolume { .. })),
            "{actions:?}"
        );
    }

    /// Back starts the chapter playing again; see the skip-back tests for
    /// when it goes to the previous one.
    #[test]
    fn a_long_press_on_the_left_ear_skips_backward() {
        // Given
        let mut c = core();

        // When
        let actions = hold(&mut c, Ear::Smaller, 0);

        // Then
        assert!(contains(&actions, Action::RestartChapter), "{actions:?}");
    }

    /// Holds an ear from `at` and ticks at `tick`.
    fn held_until(c: &mut Core, ears: &[Ear], at: Millis, tick: Millis) -> Actions {
        for &ear in ears {
            c.handle(Event::EarDown(ear, at), &Index);
        }
        c.handle(Event::Tick(tick), &Index)
    }

    /// Stock's "connect now".
    #[test]
    fn one_ear_held_for_3_s_while_idle_connects_now() {
        // Given
        let mut c = core();

        // When
        let actions = held_until(&mut c, &[Ear::Smaller], 1_000, 4_100);

        // Then
        assert!(contains(&actions, Action::ConnectNow), "{actions:?}");
    }

    #[test]
    fn one_ear_held_while_a_story_plays_does_not_connect() {
        // Given
        let mut c = playing();

        // When
        let actions = held_until(&mut c, &[Ear::Smaller], 1_000, 4_100);

        // Then
        assert!(!contains(&actions, Action::ConnectNow), "{actions:?}");
    }

    /// Stock's LED pattern 0x1f and Koala.
    #[test]
    fn one_ear_held_offline_says_the_box_is_offline() {
        // Given
        let mut c = core();
        c.handle(Event::Offline(true), &Index);

        // When
        let actions = held_until(&mut c, &[Ear::Smaller], 1_000, 4_100);

        // Then
        assert!(!contains(&actions, Action::ConnectNow), "{actions:?}");
        assert!(
            contains(
                &actions,
                Action::PlayPrompt(Prompt::Unavailable(Unavailable::Offline))
            ),
            "{actions:?}"
        );
    }

    /// Stock's "You've put me back online", before setup.
    #[test]
    fn both_ears_held_offline_go_online_then_enter_setup() {
        // Given
        let mut c = core();
        c.handle(Event::Offline(true), &Index);

        // When
        let actions = held_until(&mut c, &[Ear::Larger, Ear::Smaller], 1_000, 6_100);

        // Then
        let wanted = [
            Action::GoOnline,
            Action::PlayPrompt(Prompt::BackOnline),
            Action::EnterSetup,
        ];
        let at = wanted.map(|action| actions.iter().position(|&a| a == action));
        assert!(at.iter().all(Option::is_some), "{actions:?}");
        assert!(at.is_sorted(), "{actions:?}");
    }

    #[test]
    fn offline_mode_shows_its_own_colour() {
        // Given
        let mut c = core();

        // When
        let actions = c.handle(Event::Offline(true), &Index);

        // Then
        assert!(
            contains(&actions, Action::SetLed(LedState::Offline)),
            "{actions:?}"
        );
    }

    #[test]
    fn both_ears_held_for_5_s_enter_setup() {
        // Given
        let mut c = core();

        // When
        let actions = held_until(&mut c, &[Ear::Larger, Ear::Smaller], 1_000, 6_100);

        // Then
        assert!(contains(&actions, Action::EnterSetup), "{actions:?}");
    }

    /// Stock: on the battery, the settings; on the charger, everything.
    #[test]
    fn both_ears_held_upside_down_for_10_s_reset() {
        // Given
        let (mut on_battery, mut on_charger) = (core(), core());
        on_charger.handle(Event::Charger(true), &Index);
        for c in [&mut on_battery, &mut on_charger] {
            c.handle(Event::UpsideDown(true), &Index);
        }

        // When
        let battery = held_until(&mut on_battery, &[Ear::Larger, Ear::Smaller], 0, 10_100);
        let charger = held_until(&mut on_charger, &[Ear::Larger, Ear::Smaller], 0, 10_100);

        // Then
        assert!(contains(&battery, Action::ResetSettings), "{battery:?}");
        assert!(contains(&charger, Action::FactoryReset), "{charger:?}");
    }

    #[test]
    fn an_ear_let_go_after_a_gesture_changes_no_volume() {
        // Given
        let mut c = core();
        held_until(&mut c, &[Ear::Larger], 1_000, 4_100);

        // When
        let actions = c.handle(Event::EarUp(Ear::Larger, 4_200), &Index);

        // Then
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::SetVolume { .. })),
            "{actions:?}"
        );
    }

    /// Holding both is the start of a gesture, not two skips.
    #[test]
    fn both_ears_held_skip_no_chapter() {
        // Given
        let mut c = playing();
        c.handle(Event::EarDown(Ear::Larger, 1_000), &Index);
        c.handle(Event::EarDown(Ear::Smaller, 1_100), &Index);

        // When
        let actions = c.handle(Event::EarHeld(Ear::Larger, 1_600), &Index);

        // Then
        assert!(!contains(&actions, Action::NextTrack), "{actions:?}");
    }

    #[test]
    fn a_release_without_a_press_is_ignored() {
        // Given
        let mut c = core();

        // When
        let actions = c.handle(Event::EarUp(Ear::Larger, 100), &Index);

        // Then
        assert!(actions.is_empty());
    }

    #[test]
    fn placing_a_figure_starts_playback() {
        // Given
        let mut c = core();

        // When
        let actions = c.handle(Event::TagPresent(TAG), &Index);

        // Then
        assert!(contains(
            &actions,
            Action::Play {
                tag: TAG,
                from: Position::Exact { page: 1 }
            }
        ));
    }

    #[test]
    fn placing_a_figure_shows_playing_on_the_indicator() {
        // Given
        let mut c = core();

        // When
        let actions = c.handle(Event::TagPresent(TAG), &Index);

        // Then
        assert!(contains(&actions, Action::SetLed(LedState::Playing)));
    }

    #[test]
    fn the_box_powers_off_after_a_long_idle() {
        // Given
        let mut c = core();

        // When
        let actions = c.handle(Event::Tick(IDLE_MS + 1), &Index);

        // Then
        assert!(contains(&actions, Action::PowerOff(PowerOffReason::Idle)));
    }

    /// The idle timeout asks to park once, not on every tick after it expires.
    #[test]
    fn the_idle_park_is_asked_for_once_not_on_every_tick() {
        // Given
        let mut c = core();
        let first = c.handle(Event::Tick(IDLE_MS + 1), &Index);
        assert!(contains(&first, Action::PowerOff(PowerOffReason::Idle)));

        // When
        let again = c.handle(Event::Tick(IDLE_MS + 2_000), &Index);

        // Then
        assert!(
            !contains(&again, Action::PowerOff(PowerOffReason::Idle)),
            "a box already told to park must not be told again on the next tick"
        );
    }

    #[test]
    fn the_box_does_not_power_off_while_playing() {
        // Given
        let mut c = core();
        c.handle(Event::TagPresent(TAG), &Index);

        // When
        let actions = c.handle(Event::Tick(IDLE_MS + 1), &Index);

        // Then
        assert!(!contains(&actions, Action::PowerOff(PowerOffReason::Idle)));
    }

    /// A child walks away and leaves the figure on the box. Once the story
    /// ends, the idle timeout must still fire.
    #[test]
    fn a_finished_story_lets_the_idle_timeout_fire_with_the_figure_still_on() {
        // Given
        let mut c = core();
        c.handle(Event::Tick(0), &Index);
        c.handle(Event::TagPresent(TAG), &Index);
        c.handle(Event::PlaybackEnded, &Index);

        // When
        let actions = c.handle(Event::Tick(IDLE_MS + 1), &Index);

        // Then
        assert!(contains(&actions, Action::PowerOff(PowerOffReason::Idle)));
    }

    /// A story longer than the idle timeout must not switch the box off the
    /// moment it ends: the countdown starts when the box becomes idle, not when
    /// the figure was placed.
    #[test]
    fn the_idle_countdown_starts_when_the_story_ends_not_when_it_began() {
        // Given: a long story, with the clock kept fresh throughout
        let mut c = core();
        c.handle(Event::Tick(0), &Index);
        c.handle(Event::TagPresent(TAG), &Index);
        c.handle(Event::Tick(30 * 60 * 1_000), &Index);
        c.handle(Event::PlaybackEnded, &Index);

        // When
        let a_second_later = c.handle(Event::Tick(30 * 60 * 1_000 + 1_000), &Index);
        let a_timeout_later = c.handle(Event::Tick(30 * 60 * 1_000 + IDLE_MS + 1), &Index);

        // Then
        assert!(
            !contains(&a_second_later, Action::PowerOff(PowerOffReason::Idle)),
            "one second after the end is not idle"
        );
        assert!(
            contains(&a_timeout_later, Action::PowerOff(PowerOffReason::Idle)),
            "five minutes after the end is"
        );
    }

    /// A child puts an unknown figure on the box. A whole story takes longer
    /// to download than the idle timeout, and `ContentReady` only arrives at
    /// the end. Parking would cut power
    /// while the card is being written.
    #[test]
    fn a_download_in_progress_holds_the_box_awake() {
        // Given
        let mut c = core();
        c.handle(Event::Tick(0), &Unknown);
        let placed = c.handle(Event::TagPresent(TAG), &Unknown);
        assert!(contains(&placed, Action::RequestContent(TAG)));

        // When
        let actions = c.handle(Event::Tick(15 * 60 * 1_000), &Unknown);

        // Then
        assert!(!contains(&actions, Action::PowerOff(PowerOffReason::Idle)));
    }

    /// A console `play` or `taf` runs while the reducer is `Idle`, and a
    /// `batlog` run can last hours without a sound. The firmware reports these
    /// so the box stays awake.
    #[test]
    fn something_only_the_firmware_can_see_holds_the_box_awake() {
        // Given
        let mut c = core();
        c.handle(Event::Tick(0), &Index);
        c.note_in_use(true);

        // When
        let actions = c.handle(Event::Tick(60 * 60 * 1_000), &Index);

        // Then
        assert!(!contains(&actions, Action::PowerOff(PowerOffReason::Idle)));
    }

    /// A job longer than the idle timeout must not switch the box off the
    /// moment it ends.
    #[test]
    fn the_idle_countdown_starts_when_the_firmware_is_done() {
        // Given: an hour of something only the firmware can see, then done
        let mut c = core();
        c.handle(Event::Tick(0), &Index);
        c.note_in_use(true);
        c.handle(Event::Tick(60 * 60 * 1_000), &Index);
        c.note_in_use(false);

        // When
        let a_second_after = c.handle(Event::Tick(60 * 60 * 1_000 + 1_000), &Index);
        let a_timeout_after = c.handle(Event::Tick(65 * 60 * 1_000 + 1), &Index);

        // Then
        assert!(!contains(
            &a_second_after,
            Action::PowerOff(PowerOffReason::Idle)
        ));
        assert!(contains(
            &a_timeout_after,
            Action::PowerOff(PowerOffReason::Idle)
        ));
    }

    /// The charger wakes the box, so a box on it sleeps when idle, as on
    /// stock.
    #[test]
    fn a_charging_box_parks_itself_when_idle_too() {
        // Given
        let mut c = core();
        c.handle(Event::Tick(0), &Index);
        c.handle(Event::Charger(true), &Index);

        // When
        let actions = c.handle(Event::Tick(IDLE_MS + 1), &Index);

        // Then
        assert!(contains(&actions, Action::PowerOff(PowerOffReason::Idle)));
    }

    /// The reading every two seconds is not activity, but a change is.
    #[test]
    fn plugging_the_charger_in_restarts_the_countdown() {
        // Given: off the charger since boot
        let mut c = core();
        c.handle(Event::Tick(0), &Index);
        c.handle(Event::Charger(false), &Index);
        c.handle(Event::Tick(4 * 60 * 1_000), &Index);
        c.handle(Event::Charger(false), &Index);

        // When: plugged in a minute before the timeout
        c.handle(Event::Charger(true), &Index);
        let actions = c.handle(Event::Tick(IDLE_MS + 1), &Index);

        // Then
        assert!(!contains(&actions, Action::PowerOff(PowerOffReason::Idle)));
    }

    #[test]
    fn activity_defers_the_power_off() {
        // Given
        let mut c = core();
        tap(&mut c, Ear::Larger, 4 * 60 * 1_000);

        // When
        let actions = c.handle(Event::Tick(IDLE_MS + 1), &Index);

        // Then
        assert!(!contains(&actions, Action::PowerOff(PowerOffReason::Idle)));
    }

    /// The box announces the shutdown, then shuts down, each exactly once and
    /// not again on later readings.
    #[test]
    fn a_pack_falling_critical_announces_it_and_stops_once() {
        // Given
        let mut c = core();

        // When: below stock's 3,601 mV, judged several times
        let batches = [(); 3].map(|_| c.handle(battery_reading(3_590), &Index));

        // Then
        let stops: Vec<&Actions, 3> = batches
            .iter()
            .filter(|actions| contains(actions, Action::PowerOff(PowerOffReason::PackEmpty)))
            .collect();
        assert_eq!(stops.len(), 1, "acted on once, not per reading");
        assert!(
            contains(stops[0], Action::PlayPrompt(Prompt::BatteryCritical)),
            "it should say so in the same breath"
        );
    }

    /// Below stock's 3,670 mV.
    #[test]
    fn a_pack_falling_low_warns_once() {
        // Given
        let mut c = core();

        // When
        let warnings = low_warnings(&mut c, 3_650, 4);

        // Then
        assert_eq!(warnings, 1);
    }

    #[test]
    fn a_low_pack_that_falls_critical_still_powers_off() {
        // Given
        let mut c = core();
        low_warnings(&mut c, 3_650, 1);

        // When
        let actions = c.handle(battery_reading(3_590), &Index);

        // Then
        assert!(contains(
            &actions,
            Action::PowerOff(PowerOffReason::PackEmpty)
        ));
    }

    /// Recovering, at stock's 3,701 mV, makes no sound, but a later drop warns
    /// again.
    #[test]
    fn recovering_is_silent_but_arms_the_warning_again() {
        // Given
        let mut c = core();
        assert_eq!(low_warnings(&mut c, 3_650, 1), 1);

        // When
        let recovering = low_warnings(&mut c, 3_701, 1);
        let falling_again = low_warnings(&mut c, 3_650, 1);

        // Then
        assert_eq!(recovering, 0, "recovering must not warn");
        assert_eq!(falling_again, 1, "falling low again warns again");
    }

    fn charger_tones(actions: &Actions) -> usize {
        actions
            .iter()
            .filter(|&&a| a == Action::PlayCue(Cue::ChargerIn))
            .count()
    }

    /// Stock's tone 8.
    #[test]
    fn plugging_the_charger_in_plays_its_tone_once() {
        // Given
        let mut c = core();
        c.handle(Event::Charger(false), &Index);

        // When: plugged in, then still in at the next reading
        let tones = [true, true].map(|on| charger_tones(&c.handle(Event::Charger(on), &Index)));

        // Then
        assert_eq!(tones, [1, 0]);
    }

    /// The first reading after boot is not a change: the box may have been
    /// on the charger all along.
    #[test]
    fn a_box_started_on_the_charger_plays_no_tone() {
        // Given
        let mut c = core();

        // When
        let actions = c.handle(Event::Charger(true), &Index);

        // Then
        assert_eq!(charger_tones(&actions), 0);
    }

    #[test]
    fn plugging_in_lets_a_low_battery_warn_again_later() {
        // Given: warned low, then charged
        let mut c = core();
        c.handle(Event::Charger(false), &Index);
        low_warnings(&mut c, 3_650, 1);
        c.handle(Event::Charger(true), &Index);
        c.handle(Event::Charger(false), &Index);

        // When
        let warnings = low_warnings(&mut c, 3_650, 1);

        // Then
        assert_eq!(warnings, 1);
    }

    #[test]
    fn a_pack_on_the_charger_is_not_judged_low_or_critical() {
        // Given
        let mut c = core();
        c.handle(Event::Charger(true), &Index);

        // When
        let actions = [3_650, 3_590].map(|mv| c.handle(battery_reading(mv), &Index));

        // Then
        assert!(actions.iter().all(|a| {
            !contains(a, Action::PlayPrompt(Prompt::BatteryLow))
                && !contains(a, Action::PowerOff(PowerOffReason::PackEmpty))
        }));
    }

    #[test]
    fn the_indicator_is_not_reset_when_nothing_changed() {
        // Given
        let mut c = core();
        c.handle(Event::TagPresent(TAG), &Index);

        // When
        let actions = c.handle(Event::Tick(1_000), &Index);

        // Then
        assert!(!actions.iter().any(|a| matches!(a, Action::SetLed(_))));
    }

    /// Stock firmware's default (`slap_dir = 1`), and what Tonies' own
    /// instructions say.
    #[test]
    fn a_slap_on_the_left_goes_to_the_next_chapter() {
        // Given
        let mut c = playing();

        // When
        let actions = c.handle(Event::Slap(Side::Left, 0), &Index);

        // Then
        assert!(contains(&actions, Action::NextTrack));
    }

    /// Stock firmware acts on a slap only while a story plays.
    #[test]
    fn a_slap_with_nothing_playing_does_nothing() {
        // Given
        let mut c = core();

        // When
        let actions = c.handle(Event::Slap(Side::Left, 0), &Index);

        // Then
        assert!(actions.is_empty(), "{actions:?}");
    }

    #[test]
    fn slaps_do_nothing_with_tilt_and_tap_off() {
        // Given
        let mut c = playing();
        c.note_tilt_and_tap(TiltAndTap {
            enabled: false,
            ..TiltAndTap::STOCK
        });

        // When
        let actions = c.handle(Event::Slap(Side::Left, 0), &Index);

        // Then
        assert!(actions.is_empty(), "{actions:?}");
    }

    #[test]
    fn slaps_can_skip_forward_on_the_right_instead() {
        // Given
        let mut c = playing();
        c.note_tilt_and_tap(TiltAndTap {
            forward: Side::Right,
            ..TiltAndTap::STOCK
        });

        // When
        let right = c.handle(Event::Slap(Side::Right, 0), &Index);
        let left = c.handle(Event::Slap(Side::Left, 60_000), &Index);

        // Then
        assert!(contains(&right, Action::NextTrack), "{right:?}");
        assert!(contains(&left, Action::RestartChapter), "{left:?}");
    }

    #[test]
    fn the_card_sets_what_slaps_do() {
        // Given
        let card =
            Config::parse("ssid = A\nserver = s:1\ntilt_and_tap = no\ntap_forward = right\n")
                .unwrap();

        // When
        let slaps = TiltAndTap::from_card(&card);

        // Then
        assert_eq!(
            slaps,
            TiltAndTap {
                enabled: false,
                forward: Side::Right
            }
        );
    }

    #[test]
    fn slaps_follow_stock_where_the_card_says_nothing() {
        // Given
        let card = Config::parse("ssid = A\nserver = s:1\n").unwrap();

        // When
        let slaps = TiltAndTap::from_card(&card);

        // Then
        assert_eq!(slaps, TiltAndTap::STOCK);
    }

    /// Plugging or pulling the headphones jolts the box. Stock firmware's
    /// guard.
    #[test]
    fn a_slap_within_two_seconds_of_a_headphone_change_is_ignored() {
        // Given
        let mut c = playing();
        c.handle(Event::Headphones(true, 10_000), &Index);

        // When
        let actions = c.handle(Event::Slap(Side::Left, 11_999), &Index);

        // Then
        assert!(actions.is_empty(), "{actions:?}");
    }

    #[test]
    fn a_slap_two_seconds_after_a_headphone_change_skips() {
        // Given
        let mut c = playing();
        c.handle(Event::Headphones(false, 10_000), &Index);

        // When
        let actions = c.handle(Event::Slap(Side::Left, 12_000), &Index);

        // Then
        assert!(contains(&actions, Action::NextTrack), "{actions:?}");
    }

    /// Stock firmware's tilt classes 1 and 2.
    #[test]
    fn leaning_the_box_to_the_left_rewinds() {
        // Given
        let mut c = playing();

        // When
        let actions = c.handle(Event::Tilt(Side::Left, 0), &Index);

        // Then
        assert!(contains(&actions, Action::Rewind), "{actions:?}");
    }

    #[test]
    fn leaning_the_box_to_the_right_fast_forwards() {
        // Given
        let mut c = playing();

        // When
        let actions = c.handle(Event::Tilt(Side::Right, 0), &Index);

        // Then
        assert!(contains(&actions, Action::FastForward), "{actions:?}");
    }

    #[test]
    fn a_tilt_with_nothing_playing_does_nothing() {
        // Given
        let mut c = core();

        // When
        let actions = c.handle(Event::Tilt(Side::Left, 0), &Index);

        // Then
        assert!(actions.is_empty(), "{actions:?}");
    }

    #[test]
    fn tilts_do_nothing_with_tilt_and_tap_off() {
        // Given
        let mut c = playing();
        c.note_tilt_and_tap(TiltAndTap {
            enabled: false,
            ..TiltAndTap::STOCK
        });

        // When
        let actions = c.handle(Event::Tilt(Side::Left, 0), &Index);

        // Then
        assert!(actions.is_empty(), "{actions:?}");
    }

    /// As on stock, `tap_forward` swaps the slaps only.
    #[test]
    fn swapping_the_slaps_leaves_the_tilts_alone() {
        // Given
        let mut c = playing();
        c.note_tilt_and_tap(TiltAndTap {
            forward: Side::Right,
            ..TiltAndTap::STOCK
        });

        // When
        let actions = c.handle(Event::Tilt(Side::Left, 0), &Index);

        // Then
        assert!(contains(&actions, Action::Rewind), "{actions:?}");
    }

    /// Stock's headphone guard is on slaps only.
    #[test]
    fn a_tilt_just_after_a_headphone_change_seeks() {
        // Given
        let mut c = playing();
        c.handle(Event::Headphones(true, 10_000), &Index);

        // When
        let actions = c.handle(Event::Tilt(Side::Right, 10_500), &Index);

        // Then
        assert!(contains(&actions, Action::FastForward), "{actions:?}");
    }

    /// A seek is not a jump, as on stock: back after one still restarts the
    /// chapter.
    #[test]
    fn a_seek_does_not_count_for_the_ten_seconds() {
        // Given
        let mut c = playing();
        c.handle(Event::Tilt(Side::Right, 60_000), &Index);

        // When
        let actions = c.handle(Event::Slap(Side::Right, 61_000), &Index);

        // Then
        assert!(contains(&actions, Action::RestartChapter), "{actions:?}");
    }

    #[test]
    fn a_slap_on_the_right_skips_backward() {
        // Given
        let mut c = playing();

        // When
        let actions = c.handle(Event::Slap(Side::Right, 60_000), &Index);

        // Then
        assert!(contains(&actions, Action::RestartChapter), "{actions:?}");
    }

    /// The headphone socket does not switch the speaker off by itself, so the
    /// box has to.
    #[test]
    fn a_jack_going_in_moves_the_sound_to_the_headphones() {
        // Given
        let mut c = core();

        // When
        let actions = c.handle(Event::Headphones(true, 0), &Index);

        // Then
        assert!(contains(&actions, Action::SetOutput(Output::Headphones)));
        assert_eq!(c.output(), Output::Headphones);
    }

    /// Like a stock box: pulling the plug does not pause, stop or seek.
    #[test]
    fn a_jack_coming_out_brings_the_speaker_back_without_touching_playback() {
        // Given
        let mut c = core();
        c.handle(Event::Headphones(true, 0), &Index);

        // When
        let actions = c.handle(Event::Headphones(false, 0), &Index);

        // Then
        assert!(contains(&actions, Action::SetOutput(Output::Speaker)));
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::Pause | Action::Stop | Action::SeekTo(_))),
            "{actions:?}"
        );
    }

    /// A parent's limit applies at once, not at the next press.
    #[test]
    fn a_lower_limit_turns_the_playing_output_down() {
        // Given
        let mut c = core();
        assert_eq!(c.volume(), Volume(8));

        // When
        let actions = c.handle(
            Event::VolumeLimits {
                speaker: VolumeLimit::from_level(0).unwrap(),
                headphones: VolumeLimit::NONE,
            },
            &Index,
        );

        // Then
        assert_eq!(c.volume(), Volume(6));
        assert!(contains(
            &actions,
            Action::SetVolume {
                step: Volume(6),
                db: -22
            }
        ));
    }

    /// The headphones' limit is their own: it leaves the speaker playing.
    #[test]
    fn a_headphone_limit_leaves_the_speaker_alone() {
        // Given
        let mut c = core();

        // When
        let actions = c.handle(
            Event::VolumeLimits {
                speaker: VolumeLimit::NONE,
                headphones: VolumeLimit::from_level(0).unwrap(),
            },
            &Index,
        );
        let speaker = c.volume();
        c.handle(Event::Headphones(true, 0), &Index);

        // Then
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::SetVolume { .. })),
            "{actions:?}"
        );
        assert_eq!(speaker, Volume(8));
        assert_eq!(c.volume(), Volume(6));
    }

    /// Stock firmware's rule: back goes to the previous chapter up to ten
    /// whole seconds after the last skip.
    #[test]
    fn skipping_back_again_within_ten_seconds_goes_to_the_previous_chapter() {
        // Given
        let mut c = core();
        hold(&mut c, Ear::Smaller, 60_000);

        // When
        let actions = hold(&mut c, Ear::Smaller, 70_999);

        // Then
        assert!(contains(&actions, Action::PrevTrack), "{actions:?}");
    }

    #[test]
    fn skipping_back_eleven_seconds_after_a_skip_restarts_the_chapter() {
        // Given
        let mut c = core();
        hold(&mut c, Ear::Smaller, 60_000);

        // When
        let actions = hold(&mut c, Ear::Smaller, 71_000);

        // Then
        assert!(contains(&actions, Action::RestartChapter), "{actions:?}");
    }

    #[test]
    fn any_skip_counts_for_the_ten_seconds() {
        // Given
        let mut c = playing();
        c.handle(Event::Slap(Side::Left, 60_000), &Index);

        // When
        let actions = c.handle(Event::Slap(Side::Right, 69_000), &Index);

        // Then
        assert!(contains(&actions, Action::PrevTrack), "{actions:?}");
    }

    /// So back, just after placing a figure, goes to the chapter before the
    /// one it resumed in.
    #[test]
    fn a_story_starting_counts_for_the_ten_seconds() {
        // Given
        let mut c = core();
        c.handle(Event::Tick(60_000), &Index);
        c.handle(Event::TagPresent(TAG), &Index);

        // When
        let actions = c.handle(Event::Slap(Side::Right, 65_000), &Index);

        // Then
        assert!(contains(&actions, Action::PrevTrack), "{actions:?}");
    }

    /// The volume changes with the output, or the headphones would start at
    /// the speaker's level.
    #[test]
    fn plugging_in_asks_for_the_headphone_ladders_level() {
        // Given
        let mut c = core();
        assert_eq!(c.volume(), Volume(8));

        // When
        let actions = c.handle(Event::Headphones(true, 0), &Index);

        // Then
        assert!(contains(
            &actions,
            Action::SetVolume {
                step: Volume(8),
                db: -18
            }
        ));
    }

    /// Each output keeps its own volume, so turning the headphones down must
    /// not make the speaker quiet.
    #[test]
    fn unplugging_brings_back_the_speakers_own_step() {
        // Given: the speaker on step 8, the headphones turned down to step 7
        let mut c = core();
        assert_eq!(c.volume(), Volume(8));
        c.handle(Event::Headphones(true, 0), &Index);
        tap(&mut c, Ear::Smaller, 0);
        assert_eq!(c.volume(), Volume(7));

        // When
        let actions = c.handle(Event::Headphones(false, 0), &Index);

        // Then
        assert_eq!(c.volume(), Volume(8));
        assert!(contains(
            &actions,
            Action::SetVolume {
                step: Volume(8),
                db: -15
            }
        ));
    }

    /// Each output keeps its own volume, so a loud speaker must not carry
    /// over to the headphones.
    #[test]
    fn plugging_in_again_brings_back_the_headphones_own_step() {
        // Given: the headphones turned down to step 7, then unplugged
        let mut c = core();
        c.handle(Event::Headphones(true, 0), &Index);
        tap(&mut c, Ear::Smaller, 0);
        assert_eq!(c.volume(), Volume(7));
        c.handle(Event::Headphones(false, 0), &Index);

        // When
        let actions = c.handle(Event::Headphones(true, 0), &Index);

        // Then
        assert_eq!(c.volume(), Volume(7));
        assert!(contains(
            &actions,
            Action::SetVolume {
                step: Volume(7),
                db: -20
            }
        ));
    }

    /// With headphones in, the ears change the headphone volume.
    #[test]
    fn an_ear_steps_the_ladder_of_whatever_is_plugged_in() {
        // Given
        let mut c = core();
        c.handle(Event::Headphones(true, 0), &Index);

        // When
        let actions = tap(&mut c, Ear::Larger, 0);

        // Then
        assert!(contains(
            &actions,
            Action::SetVolume {
                step: Volume(9),
                db: -16
            }
        ));
    }

    /// Plugging in headphones counts as activity.
    #[test]
    fn plugging_headphones_in_restarts_the_idle_countdown() {
        // Given
        let mut c = core();
        c.handle(Event::Tick(4 * 60 * 1_000), &Index);

        // When: plugged in, then a timeout after boot
        c.handle(Event::Headphones(true, 4 * 60 * 1_000), &Index);
        let actions = c.handle(Event::Tick(IDLE_MS + 1), &Index);

        // Then
        assert!(!contains(&actions, Action::PowerOff(PowerOffReason::Idle)));
    }
}
