//! teddyCloud's freshness check, as the box asks it.
//!
//! Each test needs the local teddyCloud: run them with `just teddycloud-test`.

use pollster::block_on;
use teddiebox_cloud::freshness::{build_request, read_answer, Settings, MAX_REQUEST};
use teddiebox_cloud::{begin_prepared, Begun, Body};
use teddycloud_probe::{fixture_taf, Harness, FIXTURE_UID};

/// The fixture's reversed UID, as its content path names it.
fn ruid() -> u64 {
    let mut ruid = FIXTURE_UID;
    ruid.reverse();
    u64::from_be_bytes(ruid)
}

/// The audio id of the server's copy of the fixture.
fn servers_audio_id() -> u32 {
    let story = std::fs::read(fixture_taf()).expect("the fixture story");
    teddiebox_taf::audio_id(&story).expect("an audio id")
}

/// Asks about the fixture with `audio_id` and returns the marked reversed
/// UIDs and the settings.
fn ask(audio_id: u32) -> (Vec<u64>, Settings) {
    let harness = Harness::from_env().expect("a prepared teddyCloud");
    let mut connection = harness.connect().expect("a connection");
    let mut request = [0u8; MAX_REQUEST];
    let n =
        build_request(harness.address(), &[(ruid(), audio_id)], &mut request).expect("a request");
    let mut buf = [0u8; 4096];
    let begun =
        block_on(begin_prepared(&mut connection, &request[..n], &mut buf)).expect("an answer");
    let Begun::Content {
        body_length,
        prefix,
        ..
    } = begun
    else {
        panic!("no body: {begun:?}");
    };
    let mut bytes = buf[prefix].to_vec();
    let mut body = Body::new(body_length, bytes.len() as u32);
    while !body.is_complete() {
        let n = block_on(body.read(&mut connection, &mut buf)).expect("the body");
        bytes.extend_from_slice(&buf[..n]);
    }
    let mut marked = Vec::new();
    let settings = read_answer(&bytes, |ruid| marked.push(ruid)).expect("a readable answer");
    (marked, settings)
}

#[test]
#[ignore = "needs the local teddyCloud: just teddycloud-test"]
fn a_story_older_than_the_server_s_is_marked() {
    // Given
    let older = servers_audio_id() - 1;

    // When
    let (marked, _) = ask(older);

    // Then
    assert_eq!(marked, [ruid()]);
}

#[test]
#[ignore = "needs the local teddyCloud: just teddycloud-test"]
fn a_story_as_new_as_the_server_s_is_not_marked() {
    // Given
    let same = servers_audio_id();

    // When
    let (marked, _) = ask(same);

    // Then
    assert!(marked.is_empty(), "{marked:X?}");
}

/// teddyCloud's defaults for a box it has no settings for: every field set.
#[test]
#[ignore = "needs the local teddyCloud: just teddycloud-test"]
fn the_answer_carries_the_box_s_settings() {
    // Given
    let same = servers_audio_id();

    // When
    let (_, settings) = ask(same);

    // Then
    assert!(
        settings.speaker_limit.is_some()
            && settings.headphone_limit.is_some()
            && settings.slap_enabled.is_some()
            && settings.slap_back_left.is_some()
            && settings.led.is_some(),
        "{settings:?}"
    );
}
