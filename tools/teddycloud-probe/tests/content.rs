//! Downloading a story from teddyCloud, as the box does.
//!
//! Each test needs the local teddyCloud: run them with `just teddycloud-test`.

use pollster::block_on;
use teddiebox_cloud::{
    begin, begin_prepared, probe_length, Begun, Body, CloudError, ContentRequest, Probed,
};
use teddycloud_probe::{fixture_taf, Connection, Harness, FIXTURE_UID};

fn fixture() -> Vec<u8> {
    std::fs::read(fixture_taf()).expect("the fixture story")
}

/// A figure's token: its 32 bytes of memory. teddyCloud passes a token on only
/// to the Tonies cloud, so any value serves for a story it has.
const TOKEN: [u8; 32] = [0x7E; 32];

fn request<'a>(
    harness: &'a Harness,
    auth: Option<&'a [u8; 32]>,
    from: Option<u32>,
) -> ContentRequest<'a> {
    ContentRequest {
        uid: FIXTURE_UID,
        etag: None,
        server: harness.address(),
        from,
        auth,
    }
}

/// Sends `request` and returns what began and every body byte, the prefix
/// that came with the head included.
fn download(
    connection: &mut Connection,
    request: &ContentRequest<'_>,
) -> Result<(Begun, Vec<u8>), CloudError> {
    let mut buf = [0u8; 4096];
    let begun = block_on(begin(connection, request, &mut buf))?;
    let Begun::Content {
        body_length,
        ref prefix,
        ..
    } = begun
    else {
        return Ok((begun, Vec::new()));
    };
    let mut bytes = buf[prefix.clone()].to_vec();
    let mut body = Body::new(body_length, bytes.len() as u32);
    while !body.is_complete() {
        let n = block_on(body.read(connection, &mut buf))?;
        bytes.extend_from_slice(&buf[..n]);
    }
    Ok((begun, bytes))
}

fn whole_story(auth: Option<&[u8; 32]>) {
    // Given
    let harness = Harness::from_env().expect("a prepared teddyCloud");
    let mut connection = harness.connect().expect("a connection");
    let story = fixture();

    // When
    let (begun, bytes) =
        download(&mut connection, &request(&harness, auth, None)).expect("an answer");

    // Then
    assert!(
        matches!(begun, Begun::Content { offset: 0, total: Some(total), .. } if total as usize == story.len()),
        "{begun:?}"
    );
    assert!(bytes == story, "the body is not the story on the server");
}

#[test]
#[ignore = "needs the local teddyCloud: just teddycloud-test"]
fn without_a_token_the_whole_story_downloads_over_v1() {
    whole_story(None);
}

#[test]
#[ignore = "needs the local teddyCloud: just teddycloud-test"]
fn with_the_figures_token_the_whole_story_downloads_over_v2() {
    whole_story(Some(&TOKEN));
}

/// Why a request without a token goes to `/v1`: teddyCloud's `/v2` handler
/// writes nothing at all for a request without an `Authorization` header. On
/// a connection kept alive, that is a request that never gets an answer.
#[test]
#[ignore = "needs the local teddyCloud: just teddycloud-test"]
fn v2_without_a_token_closes_without_an_answer() {
    // Given
    let harness = Harness::from_env().expect("a prepared teddyCloud");
    let mut connection = harness.connect().expect("a connection");
    let ruid: String = FIXTURE_UID
        .iter()
        .rev()
        .map(|b| format!("{b:02x}"))
        .collect();
    let request = format!(
        "GET /v2/content/{ruid} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        harness.address()
    );
    let mut buf = [0u8; 4096];

    // When
    let answer = block_on(begin_prepared(
        &mut connection,
        request.as_bytes(),
        &mut buf,
    ));

    // Then
    assert_eq!(answer, Err(CloudError::MalformedResponse));
}

#[test]
#[ignore = "needs the local teddyCloud: just teddycloud-test"]
fn a_resumed_download_gets_the_rest_of_the_story_from_where_it_stopped() {
    // Given
    let harness = Harness::from_env().expect("a prepared teddyCloud");
    let mut connection = harness.connect().expect("a connection");
    let story = fixture();
    let from = 4096;

    // When
    let (begun, bytes) = download(
        &mut connection,
        &request(&harness, Some(&TOKEN), Some(from)),
    )
    .expect("an answer");

    // Then
    assert!(
        matches!(begun, Begun::Content { offset, total: Some(total), .. } if offset == from && total as usize == story.len()),
        "{begun:?}"
    );
    assert!(
        bytes == story[from as usize..],
        "the body is not the rest of the story"
    );
}

#[test]
#[ignore = "needs the local teddyCloud: just teddycloud-test"]
fn a_length_probe_reports_the_length_of_the_story() {
    // Given
    let harness = Harness::from_env().expect("a prepared teddyCloud");
    let mut connection = harness.connect().expect("a connection");
    let mut buf = [0u8; 4096];

    // When
    let probed = block_on(probe_length(
        &mut connection,
        &request(&harness, Some(&TOKEN), None),
        &mut buf,
    ));

    // Then
    assert_eq!(probed, Ok(Probed::Length(fixture().len() as u32)));
}
