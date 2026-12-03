//! Crashes: the panic handler that keeps a record of one, a stalled task
//! ending in one, and the boot that reports it, on the console, in
//! `CRASH.TXT` on the card and to teddyCloud. The record itself is
//! `teddiebox_core::crash`.

use core::panic::PanicInfo;

use esp_hal::rtc_cntl::{reset_reason, SocResetReason};
use esp_hal::system::Cpu;
use portable_atomic::{AtomicU32, Ordering};
use teddiebox_core::crash::{CrashRecord, BACKTRACE, FAULT_LATCHED, WORDS};
use teddiebox_core::heapless::String;
use teddiebox_core::supervisor::Task;

use crate::storage::Mounted;

/// The record, kept through the reset that follows a crash.
/// `portable_atomic`'s, which esp-hal can keep in persistent memory.
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static RECORD: [AtomicU32; WORDS] = [const { AtomicU32::new(0) }; WORDS];

/// Set by a release image's panic and read by the next boot, which rests
/// instead of starting: see [`take_fault`]. Kept through the reset and deep
/// sleep, like the record.
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static FAULTED: AtomicU32 = AtomicU32::new(0);

/// Whether the last run ended on a release image's panic. Clears it, so only
/// the next boot rests and the one after starts.
pub(crate) fn take_fault() -> bool {
    FAULTED.swap(0, Ordering::Relaxed) == FAULT_LATCHED
}

fn save(record: &CrashRecord) {
    for (slot, word) in RECORD.iter().zip(record.to_words()) {
        slot.store(word, Ordering::Relaxed);
    }
}

/// The record kept in [`RECORD`], if there is one.
fn kept() -> Option<CrashRecord> {
    CrashRecord::from_words(&core::array::from_fn(|i| RECORD[i].load(Ordering::Relaxed)))
}

/// Prints the record the last run left, making one first if a watchdog reset
/// the box. The record stays kept until [`write_pending`] has written it to
/// the card: until then, in memory that is not needed for anything else.
pub(crate) fn report_at_boot() {
    if kept().is_none() && watchdog_reset() {
        save(&CrashRecord::watchdog());
    }
    if let Some(record) = kept() {
        esp_println::println!(
            "teddiebox: the last run crashed — {}",
            text(&record).trim_end()
        );
    }
}

/// Writes the kept record to `CRASH.TXT` on the card, replacing the last one
/// there, and to the telemetry batch, then forgets it, so only this boot
/// reports it.
pub(crate) fn write_pending(card: &Mounted) {
    let Some(record) = kept() else {
        return;
    };
    RECORD[0].store(0, Ordering::Relaxed);
    for entry in teddiebox_core::telemetry::crash_entries(&record) {
        crate::telemetry::record(entry);
    }
    if let Err(reason) = card.write_crash_report(text(&record).as_bytes()) {
        esp_println::println!("teddiebox: crash report not written — {reason}");
    }
}

fn text(record: &CrashRecord) -> String<256> {
    let mut text = String::new();
    // The longest record is under 256 bytes; a cut one is still worth having.
    let _ = record.write_text(&mut text);
    text
}

fn watchdog_reset() -> bool {
    matches!(
        reset_reason(Cpu::ProCpu),
        Some(
            SocResetReason::CoreMwdt0
                | SocResetReason::CoreMwdt1
                | SocResetReason::CoreRtcWdt
                | SocResetReason::CpuMwdt0
                | SocResetReason::CpuMwdt1
                | SocResetReason::CpuRtcWdt
                | SocResetReason::SysRtcWdt
                | SocResetReason::SysSuperWdt
        )
    )
}

/// Ends a run whose `task` stopped reporting in: keeps a record of it, then
/// resets.
pub(crate) fn stalled(task: Task) -> ! {
    save(&CrashRecord::stall(task));
    esp_println::println!("teddiebox: the {} task stopped — resetting", task.name());
    esp_hal::system::software_reset()
}

/// Prints the panic and its backtrace, as `esp-backtrace` would, keeps a
/// record of it, and resets.
///
/// A development image asks for download mode first, so a panicked box is
/// still flashable without opening it. A release image latches the fault, so
/// the next boot blinks red and sleeps as stock firmware does after one, not
/// panicking again and again; see `rest_after_a_fault` in `main.rs`. A failed
/// allocation panics too (`handle_alloc_error`), so it ends here as well.
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    esp_println::println!("\n====================== PANIC ======================");
    esp_println::println!("{info}\n\nBacktrace:\n");
    let mut backtrace = [0u32; BACKTRACE];
    let mut frames = 0;
    for frame in esp_backtrace::Backtrace::capture().frames() {
        let pc = frame.program_counter();
        esp_println::println!("0x{pc:x}");
        if let Some(slot) = backtrace.get_mut(frames) {
            *slot = pc as u32;
            frames += 1;
        }
    }
    let (file, line) = info
        .location()
        .map_or(("", 0), |location| (location.file(), location.line()));
    save(&CrashRecord::panic(file, line, &backtrace[..frames]));
    if crate::BENCH {
        crate::request_download_mode_and_reset()
    }
    FAULTED.store(FAULT_LATCHED, Ordering::Relaxed);
    esp_hal::system::software_reset()
}
