//! The watched tasks reporting in, and the hardware watchdog fed while they all
//! do, as stock firmware feeds its own from the same heartbeat. Which task has
//! stopped is decided in `teddiebox_core::supervisor`.

use core::cell::RefCell;

use critical_section::Mutex as CsMutex;
use embassy_time::Instant;
use esp_hal::peripherals::TIMG1;
use esp_hal::time::Duration;
use esp_hal::timer::timg::{MwdtStage, MwdtStageAction, TimerGroup, Wdt};
use teddiebox_core::supervisor::{Supervisor, Task};

static SUPERVISOR: CsMutex<RefCell<Supervisor>> = CsMutex::new(RefCell::new(Supervisor::new()));

/// `task` is still running. Called from each watched task's loop.
pub(crate) fn beat(task: Task) {
    let now = Instant::now().as_millis();
    critical_section::with(|cs| SUPERVISOR.borrow_ref_mut(cs).beat(task, now));
}

/// How long the hardware watchdog waits for a feed before it resets the box.
///
/// It catches what the supervisor cannot: the whole executor stuck, so that
/// not even the console loop runs to check. Longer than anything the box
/// does in one go without yielding.
const HARDWARE_TIMEOUT: Duration = Duration::from_secs(60);

/// The second timer group's watchdog, which nothing else uses.
pub(crate) struct Watchdog {
    wdt: Wdt<TIMG1<'static>>,
}

impl Watchdog {
    pub(crate) fn start(timg1: TIMG1<'static>) -> Self {
        let mut wdt = TimerGroup::new(timg1).wdt;
        wdt.set_timeout(MwdtStage::Stage0, HARDWARE_TIMEOUT);
        wdt.set_stage_action(MwdtStage::Stage0, MwdtStageAction::ResetSystem);
        wdt.enable();
        Self { wdt }
    }

    /// Called from the console loop on every pass: reports it in, ends the
    /// run if any watched task has stopped, and feeds the hardware watchdog
    /// otherwise.
    pub(crate) fn check(&mut self) {
        beat(Task::Console);
        let now = Instant::now().as_millis();
        if let Some(task) = critical_section::with(|cs| SUPERVISOR.borrow_ref(cs).stalled(now)) {
            crate::crash::stalled(task);
        }
        self.wdt.feed();
    }

    /// Stops watching, before the box parks: its tasks stop on purpose.
    pub(crate) fn stop(&mut self) {
        self.wdt.disable();
    }
}
