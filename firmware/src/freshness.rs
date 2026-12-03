//! teddyCloud's freshness check (see `teddiebox_cloud::freshness`): the media
//! task lists the downloaded stories with their audio ids, the net task asks
//! about them once it has primed the connection, and the media task marks
//! the ones the server has a newer copy of, which their next placement
//! fetches again.

use core::cell::RefCell;

use critical_section::Mutex as CsMutex;
use embassy_net::Stack;
use teddiebox_cloud::freshness::{self, BATCH};
use teddiebox_config::BoxSettings;
use teddiebox_core::heapless::Vec;
use teddiebox_download::ContentPath;

use crate::storage::Mounted;
use crate::tls;

/// A story asked about: its reversed UID, the audio id of the copy on the
/// card, and whether the server marked it.
#[derive(Clone, Copy)]
struct Story {
    ruid: u64,
    audio_id: u32,
    marked: bool,
}

/// The stories to ask about, then the answer for each. One list for both,
/// so the answer costs no memory of its own.
static STORIES: CsMutex<RefCell<Vec<Story, BATCH>>> = CsMutex::new(RefCell::new(Vec::new()));

/// The settings in the last answer, until the media task takes them.
static SETTINGS: CsMutex<RefCell<Option<BoxSettings>>> = CsMutex::new(RefCell::new(None));

/// Lists up to [`BATCH`] downloaded stories with the audio ids of their
/// copies, for [`check`]. Media task, card in hand.
pub(crate) fn list(card: &Mounted) {
    let mut stories = Vec::new();
    card.for_each_download(|path, _| {
        let Some(audio_id) = card.read_audio_id(path.directory, path.file) else {
            return;
        };
        let _ = stories.push(Story {
            ruid: u64::from(path.directory) << 32 | u64::from(path.file),
            audio_id,
            marked: false,
        });
    });
    esp_println::println!(
        "teddiebox: freshness {} stories to ask about",
        stories.len()
    );
    critical_section::with(|cs| *STORIES.borrow_ref_mut(cs) = stories);
}

/// Asks teddyCloud about the listed stories, and keeps what it says for
/// [`mark`]. Net task, connection up.
pub(crate) async fn check(client: &tls::Client, stack: &Stack<'_>, server: &str) {
    let asked: Vec<(u64, u32), BATCH> = critical_section::with(|cs| {
        STORIES
            .borrow_ref(cs)
            .iter()
            .map(|story| (story.ruid, story.audio_id))
            .collect()
    });
    if asked.is_empty() {
        return;
    }
    let mut request = [0u8; freshness::MAX_REQUEST];
    let Ok(length) = freshness::build_request(server, &asked, &mut request) else {
        esp_println::println!("teddiebox: freshness request would not fit");
        return;
    };
    let mut answer = [0u8; ANSWER];
    let mut received = 0;
    let sent = tls::exchange(client, stack, server, &request[..length], &mut |bytes| {
        let Some(room) = answer.get_mut(received..received + bytes.len()) else {
            return false;
        };
        room.copy_from_slice(bytes);
        received += bytes.len();
        true
    })
    .await;
    if let Err(e) = sent {
        esp_println::println!("teddiebox: freshness check failed — {e:?}");
        return;
    }
    let marked = critical_section::with(|cs| {
        let mut stories = STORIES.borrow_ref_mut(cs);
        let mut marked = 0;
        let read = freshness::read_answer(&answer[..received], |ruid| {
            if let Some(story) = stories.iter_mut().find(|story| story.ruid == ruid) {
                story.marked = true;
                marked += 1;
            }
        });
        read.map(|settings| {
            *SETTINGS.borrow_ref_mut(cs) = Some(BoxSettings::from_teddycloud(
                settings.speaker_limit,
                settings.headphone_limit,
                settings.slap_enabled,
                settings.slap_back_left,
                settings.led,
            ));
            marked
        })
    });
    match marked {
        Ok(marked) => {
            esp_println::println!("teddiebox: freshness {marked} stories are newer there")
        }
        Err(e) => esp_println::println!("teddiebox: freshness answer unreadable — {e:?}"),
    }
}

/// The longest answer: every story marked, at nine bytes each, and the
/// seven settings fields.
const ANSWER: usize = BATCH * 9 + 64;

/// Marks on the card the stories the server has newer copies of, forgets
/// the list, and takes the settings the answer carried. Media task, card in
/// hand.
pub(crate) fn mark(card: &Mounted) {
    if let Some(settings) = critical_section::with(|cs| SETTINGS.borrow_ref_mut(cs).take()) {
        crate::take_server_settings(card, settings);
    }
    let marked: Vec<ContentPath, BATCH> = critical_section::with(|cs| {
        let mut stories = STORIES.borrow_ref_mut(cs);
        if !stories.iter().any(|story| story.marked) {
            return Vec::new();
        }
        let marked = stories
            .iter()
            .filter(|story| story.marked)
            .map(|story| ContentPath {
                directory: (story.ruid >> 32) as u32,
                file: story.ruid as u32,
            })
            .collect();
        stories.clear();
        marked
    });
    for path in marked {
        if let Err(reason) = card.mark_stale(path.directory, path.file) {
            esp_println::println!("teddiebox: freshness mark not kept — {reason}");
        }
    }
}
