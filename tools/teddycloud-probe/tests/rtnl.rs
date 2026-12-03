//! The box's telemetry, as it sends it to teddyCloud.
//!
//! Each test needs the local teddyCloud: run them with `just teddycloud-test`.

use embedded_io_async::Write;
use pollster::block_on;
use teddiebox_cloud::freshness::checked_uid;
use teddiebox_cloud::rtnl::{event, frame, Entry, MAX_FRAME};
use teddycloud_probe::{Harness, FIXTURE_UID};

/// teddyCloud answers nothing to telemetry, so a refused frame shows only as
/// a closed connection: this sends a batch of every kind of entry and checks
/// the connection takes all of it.
#[test]
#[ignore = "needs the local teddyCloud: just teddycloud-test"]
fn teddycloud_takes_a_batch_of_every_entry() {
    // Given
    let harness = Harness::from_env().expect("a prepared teddyCloud");
    let mut connection = harness.connect().expect("a connection");
    let mut ruid = FIXTURE_UID;
    ruid.reverse();
    let uid = checked_uid(u64::from_be_bytes(ruid));
    let entries = [
        Entry::SessionStart,
        Entry::Event(event::FIGURE_PLACED),
        Entry::TagPlaced(uid),
        Entry::AudioId(0x5F1C_7D42),
        Entry::Event(event::AUDIO_STARTED),
        Entry::Volume {
            output: 0,
            db: -37,
            step: 8,
        },
        Entry::Event(event::EAR_BIG),
        Entry::Event(event::FIGURE_LIFTED),
        Entry::TagLifted(uid),
        Entry::CrashCause {
            cause: 1,
            detail: 412,
        },
        Entry::CrashTrace {
            part: 0,
            addresses: [0x4200_1234, 0x4037_8000, 0x4200_5678, 0x4201_9abc],
        },
        Entry::CrashTrace {
            part: 1,
            addresses: [0x4202_0000, 0, 0, 0],
        },
        Entry::CrashFile {
            tail: *b"mware/src/net.rs",
            len: 16,
        },
    ];
    let mut batch = Vec::new();
    for (sequence, entry) in entries.into_iter().enumerate() {
        let mut out = [0u8; MAX_FRAME];
        let n = frame(entry, 61_000, sequence as u32, &mut out).expect("a frame");
        batch.extend_from_slice(&out[..n]);
    }

    // When
    let sent = block_on(async {
        connection.write_all(&batch).await?;
        connection.flush().await
    });
    // As the box does, the connection stays up while teddyCloud reads; a
    // reset at once could drop what it has not read yet.
    std::thread::sleep(std::time::Duration::from_millis(500));

    // Then
    assert!(sent.is_ok(), "{sent:?}");
}
