use std::path::{Path, PathBuf};

use socketchat_core::client::Event;
use socketchat_core::CoreError;
use socketchat_proto::msg::GroupId;
use socketchat_testkit::{settle, TestClient, TestServer};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

async fn pair(s: &TestServer) -> (GroupId, TestClient, TestClient) {
    let mut a = TestClient::new(s, "Ada").await;
    let g = a.create_group("Photos").await.unwrap();
    let mut b = TestClient::new(s, "Bo").await;
    b.join(&a.invite(Some(g), false).await.unwrap().0)
        .await
        .unwrap();
    settle(&mut [&mut a, &mut b]).await;
    (g, a, b)
}

/// Sends `path` from Ada and saves it on Bo's side.
async fn send_and_save(
    a: &mut TestClient,
    b: &mut TestClient,
    g: GroupId,
    path: &Path,
    video_ok: bool,
) -> Vec<u8> {
    a.send_file(g, path, video_ok).await.unwrap();
    settle(&mut [a, b]).await;
    let offer = b.files(g).pop().expect("Bo sees the file");
    let out = tempfile::tempdir().unwrap();
    let saved = b.save_file(g, offer.id, out.path()).await.unwrap();
    std::fs::read(saved).unwrap()
}

fn has(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// The only EXIF block a cleaned JPEG may hold: Orientation `o`, nothing
/// else.
fn orientation_only(o: u8) -> Vec<u8> {
    let mut v = vec![0xFF, 0xE1, 0, 34];
    v.extend_from_slice(b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0");
    v.extend_from_slice(&[o, 0, 0, 0, 0, 0, 0]);
    v
}

/// Every EXIF block in `got` is exactly an orientation-only block.
fn exif_is_orientation_only(got: &[u8]) -> bool {
    let n = got.windows(6).filter(|w| *w == b"Exif\0\0").count();
    n == 0 || (n == 1 && (1..=8).any(|o| has(got, &orientation_only(o))))
}

fn server_chunk_files(s: &TestServer) -> usize {
    let dir = s.dir.path().join("files");
    walk(&dir)
}

fn walk(p: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(p) else {
        return 0;
    };
    rd.map(|e| e.unwrap().path())
        .map(|p| if p.is_dir() { walk(&p) } else { 1 })
        .sum()
}

#[tokio::test]
async fn file_transfer_hash_checked() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("notes.bin");
    let data: Vec<u8> = (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect();
    std::fs::write(&p, &data).unwrap();
    assert_eq!(send_and_save(&mut a, &mut b, g, &p, false).await, data);
    let offer = b.files(g).pop().unwrap();
    assert_eq!(offer.name, "notes.bin");
    assert_eq!(offer.size, 300_000);
    let line = b
        .messages(g, 10)
        .into_iter()
        .find(|l| l.text.contains("notes.bin"))
        .unwrap();
    assert!(line.notice, "file lines read as notices: {line:?}");
    assert_eq!(line.text, "Ada sent notes.bin (300 KB)");
}

#[tokio::test]
async fn exif_removed_from_jpeg_png_webp() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    for (f, header) in [
        ("gps.jpg", &b"\xff\xd8\xff"[..]),
        ("sideways.jpg", &b"\xff\xd8\xff"[..]),
        ("gps.png", &b"\x89PNG"[..]),
        ("gps.webp", &b"RIFF"[..]),
        ("comment.gif", &b"GIF89a"[..]),
    ] {
        let original = std::fs::read(fixture(f)).unwrap();
        assert!(
            has(&original, b"SecretPhoneModel"),
            "fixture {f} carries metadata"
        );
        let got = send_and_save(&mut a, &mut b, g, &fixture(f), false).await;
        assert!(got.starts_with(header), "{f} is still that kind of image");
        assert!(
            !has(&got, b"SecretPhoneModel"),
            "{f} lost its device and location data"
        );
        assert!(
            exif_is_orientation_only(&got),
            "{f}: any EXIF block holds only Orientation"
        );
    }
}

/// A photo taken with the phone on its side keeps the tag that turns it
/// upright, and nothing else from its EXIF data.
#[tokio::test]
async fn a_sideways_photo_stays_upright() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    let got = send_and_save(&mut a, &mut b, g, &fixture("sideways.jpg"), false).await;
    assert!(has(&got, &orientation_only(6)), "orientation 6 kept");
    for gone in [&b"SecretPhoneModel"[..], b"SecretPhoneMaker", b"GPS"] {
        assert!(!has(&got, gone));
    }
    assert!(exif_is_orientation_only(&got));
}

#[tokio::test]
async fn gifs_are_cleaned_like_other_photos() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    let offer = a
        .send_file(g, &fixture("comment.gif"), false)
        .await
        .unwrap();
    assert!(offer.metadata_removed());
    assert_eq!(offer.mime, "image/gif");
    settle(&mut [&mut a, &mut b]).await;
    let got = b.files(g).pop().unwrap();
    let out = tempfile::tempdir().unwrap();
    let saved = b.save_file(g, got.id, out.path()).await.unwrap();
    let bytes = std::fs::read(saved).unwrap();
    assert!(bytes.starts_with(b"GIF89a") && bytes.ends_with(b";"));
    assert!(!has(&bytes, b"SecretPhoneModel"));
}

#[tokio::test]
async fn send_file_says_which_files_were_cleaned() {
    let s = TestServer::start().await;
    let (g, mut a, _b) = pair(&s).await;
    for f in ["gps.jpg", "gps.png", "gps.webp"] {
        let offer = a.send_file(g, &fixture(f), false).await.unwrap();
        assert_eq!(offer.name, f);
        assert!(offer.metadata_removed(), "{f}");
    }
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("notes.txt");
    std::fs::write(&p, b"plain text").unwrap();
    let offer = a.send_file(g, &p, false).await.unwrap();
    assert!(!offer.metadata_removed(), "other files go as they are");
    let offer = a.send_file(g, &fixture("clip.mp4"), true).await.unwrap();
    assert!(!offer.metadata_removed(), "a video keeps its own data");
}

#[tokio::test]
async fn video_needs_confirm_then_sends() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    let err = a
        .send_file(g, &fixture("clip.mp4"), false)
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::VideoNeedsConfirm), "{err:?}");
    settle(&mut [&mut a, &mut b]).await;
    assert!(b.files(g).is_empty());
    let got = send_and_save(&mut a, &mut b, g, &fixture("clip.mp4"), true).await;
    assert_eq!(got, std::fs::read(fixture("clip.mp4")).unwrap());
}

#[tokio::test]
async fn tampered_chunk_detected() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("doc.txt");
    std::fs::write(&p, vec![b'a'; 100_000]).unwrap();
    a.send_file(g, &p, false).await.unwrap();
    settle(&mut [&mut a, &mut b]).await;
    // Someone with the server's disk flips one byte of the first chunk.
    let chunk = std::fs::read_dir(s.dir.path().join("files"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("0");
    let mut bytes = std::fs::read(&chunk).unwrap();
    bytes[10] ^= 1;
    std::fs::write(&chunk, bytes).unwrap();
    let offer = b.files(g).pop().unwrap();
    let out = tempfile::tempdir().unwrap();
    assert!(b.save_file(g, offer.id, out.path()).await.is_err());
    assert_eq!(
        std::fs::read_dir(out.path()).unwrap().count(),
        0,
        "nothing half-written is left"
    );
}

#[tokio::test]
async fn saved_names_never_overwrite_or_escape() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("report.txt");
    std::fs::write(&p, b"v1").unwrap();
    a.send_file(g, &p, false).await.unwrap();
    std::fs::write(&p, b"v2").unwrap();
    a.send_file(g, &p, false).await.unwrap();
    std::fs::write(&p, b"v3").unwrap();
    a.send_file(g, &p, false).await.unwrap();
    settle(&mut [&mut a, &mut b]).await;
    let out = tempfile::tempdir().unwrap();
    let mut saved = vec![];
    for f in b.files(g) {
        saved.push(b.save_file(g, f.id, out.path()).await.unwrap());
    }
    let names: Vec<String> = saved
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into())
        .collect();
    assert_eq!(
        names,
        vec!["report.txt", "report (1).txt", "report (2).txt"]
    );
    let read: Vec<Vec<u8>> = saved.iter().map(|p| std::fs::read(p).unwrap()).collect();
    assert_eq!(read, [b"v1".to_vec(), b"v2".to_vec(), b"v3".to_vec()]);
    assert!(saved.iter().all(|p| p.parent() == Some(out.path())));
}

#[tokio::test]
async fn server_deletes_file_after_all_done() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("x.bin");
    std::fs::write(&p, vec![1u8; 150_000]).unwrap();
    a.send_file(g, &p, false).await.unwrap();
    assert_eq!(server_chunk_files(&s), 3);
    settle(&mut [&mut a, &mut b]).await;
    let offer = b.files(g).pop().unwrap();
    let out = tempfile::tempdir().unwrap();
    b.save_file(g, offer.id, out.path()).await.unwrap();
    assert_eq!(server_chunk_files(&s), 0);
}

#[tokio::test]
async fn oversize_file_refused_before_upload() {
    let s = TestServer::start_with(|c| c.max_file_mb = 1).await;
    let (g, mut a, _b) = pair(&s).await;
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("big.bin");
    std::fs::write(&p, vec![0u8; 2_000_000]).unwrap();
    let err = a.send_file(g, &p, false).await.unwrap_err();
    assert!(
        matches!(err, CoreError::FileTooLarge { limit_mb: 1 }),
        "{err:?}"
    );
    assert_eq!(
        err.to_string(),
        "this file is larger than this server's limit of 1 MB"
    );
    assert_eq!(server_chunk_files(&s), 0);
}

/// Any other refusal of a new upload stays the server's refusal.
#[tokio::test]
async fn other_upload_refusals_are_not_called_too_large() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    // Ada takes Bo out, so the server no longer counts him a member.
    let bo = b.my_group_key(g).unwrap();
    a.remove_member(g, &bo).await.unwrap();
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("small.bin");
    std::fs::write(&p, vec![0u8; 1000]).unwrap();
    let err = b.send_file(g, &p, false).await.unwrap_err();
    assert!(!matches!(err, CoreError::FileTooLarge { .. }), "{err:?}");
}

/// A file the room got is reported sent even when this app cannot keep its
/// own line for it; the failed write is a warning.
#[tokio::test]
async fn a_file_the_server_took_is_sent_though_its_copy_was_not_saved() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    a.take_events();
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("notes.bin");
    std::fs::write(&p, vec![7u8; 1000]).unwrap();
    a.test_fail_next_message_write();
    let offer = a.send_file(g, &p, false).await.expect("the file went");
    let warned = a.take_events().into_iter().any(|e| {
        matches!(e, Event::Warning(ref w) if w.contains("notes.bin") && w.contains("could not save"))
    });
    assert!(warned, "no warning about the unsaved copy");
    settle(&mut [&mut a, &mut b]).await;
    assert_eq!(b.files(g).pop().map(|f| f.id), Some(offer.id));
}

/// The event for an offered file names the room line that says it was
/// sent, so a reader can mark that line read.
#[tokio::test]
async fn a_file_offer_names_its_room_line() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("notes.bin");
    std::fs::write(&p, vec![7u8; 1000]).unwrap();
    b.take_events();
    a.send_file(g, &p, false).await.unwrap();
    b.sync().await.unwrap();
    let seq = b
        .take_events()
        .into_iter()
        .find_map(|e| match e {
            Event::FileOffered { seq, .. } => Some(seq),
            _ => None,
        })
        .expect("a file event");
    let line = b.messages(g, 200).into_iter().find(|l| l.seq == seq);
    assert!(
        line.is_some_and(|l| l.text.contains("notes.bin")),
        "no line at {seq}"
    );
}

/// Clearing a room's messages also drops its files list and the keys to
/// those files.
#[tokio::test]
async fn clearing_a_room_drops_its_files_list() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    a.send_file(g, &fixture("gps.png"), false).await.unwrap();
    settle(&mut [&mut a, &mut b]).await;
    assert_eq!(b.files(g).len(), 1);
    b.clear_history(g).unwrap();
    assert!(b.files(g).is_empty());
    assert!(
        !b.test_traces(g).contains(&"files"),
        "{:?}",
        b.test_traces(g)
    );
    assert!(b.messages(g, 100).is_empty());
}

/// Links planted in the save folder under the names part files use, and
/// a stale part file from an earlier download of the same file: the stale
/// file goes, the links stay as they are and unfollowed, and the save
/// works.
#[cfg(unix)]
#[tokio::test]
async fn partial_download_never_follows_a_symlink() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("notes.txt");
    std::fs::write(&p, b"room file").unwrap();
    a.send_file(g, &p, false).await.unwrap();
    settle(&mut [&mut a, &mut b]).await;
    let offer = b.files(g).pop().unwrap();
    let out = tempfile::tempdir().unwrap();
    let canary = d.path().join("canary");
    std::fs::write(&canary, b"keep me").unwrap();
    let hex: String = offer.id.0.iter().map(|x| format!("{x:02x}")).collect();
    let mut links = vec![out.path().join(format!(".socketchat-{hex}.part"))];
    for n in ["0000000000000000", "ffffffffffffffff", "0123456789abcdef"] {
        links.push(out.path().join(format!(".socketchat-{hex}-{n}.part")));
    }
    for l in &links {
        std::os::unix::fs::symlink(&canary, l).unwrap();
    }
    let stale = out
        .path()
        .join(format!(".socketchat-{hex}-aaaaaaaaaaaaaaaa.part"));
    let f = std::fs::File::create(&stale).unwrap();
    f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7200))
        .unwrap();
    drop(f);
    let saved = b.save_file(g, offer.id, out.path()).await.unwrap();
    assert_eq!(std::fs::read(&canary).unwrap(), b"keep me");
    assert_eq!(std::fs::read(saved).unwrap(), b"room file");
    assert!(!stale.exists(), "the stale part file went");
    for l in &links {
        let kind = l.symlink_metadata().unwrap().file_type();
        assert!(kind.is_symlink(), "{l:?}");
    }
}

/// TIFF, camera raw, HEIC and other photos Socketchat cannot clean ask
/// first, like videos, and go out marked as kept as they are.
#[tokio::test]
async fn photos_that_cannot_be_cleaned_ask_first() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("scan.tif");
    let mut tiff = b"II*\0\x08\0\0\0".to_vec();
    tiff.extend_from_slice(b"GPS-IN-A-TIFF");
    std::fs::write(&p, &tiff).unwrap();
    let err = a.send_file(g, &p, false).await.unwrap_err();
    assert!(matches!(err, CoreError::PhotoNeedsConfirm), "{err:?}");
    settle(&mut [&mut a, &mut b]).await;
    assert!(b.files(g).is_empty(), "nothing went out");
    let offer = a.send_file(g, &p, true).await.unwrap();
    assert!(!offer.metadata_removed());
    assert_eq!(offer.mime, "image");
    settle(&mut [&mut a, &mut b]).await;
    let got = b.files(g).pop().unwrap();
    let out = tempfile::tempdir().unwrap();
    let saved = b.save_file(g, got.id, out.path()).await.unwrap();
    assert_eq!(std::fs::read(saved).unwrap(), tiff);
}

/// A JPEG too big to clean asks first instead of going out uncleaned or
/// filling memory.
#[tokio::test]
async fn a_photo_too_big_to_clean_asks_first() {
    let s = TestServer::start().await;
    let (g, mut a, _b) = pair(&s).await;
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("huge.jpg");
    let f = std::fs::File::create(&p).unwrap();
    std::io::Write::write_all(&mut &f, b"\xff\xd8\xff\xe1\0\x10Exif\0\0GPS").unwrap();
    f.set_len(socketchat_core::files::MAX_PHOTO_BYTES + 1)
        .unwrap();
    drop(f);
    let err = a.send_file(g, &p, false).await.unwrap_err();
    assert!(matches!(err, CoreError::PhotoNeedsConfirm), "{err:?}");
    assert_eq!(server_chunk_files(&s), 0);
}

/// A JPEG whose second image (as phones append for depth, HDR or motion)
/// carries its own location arrives without it.
#[tokio::test]
async fn jpeg_second_images_lose_their_location() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    let mut photo = std::fs::read(fixture("gps.jpg")).unwrap();
    let second = std::fs::read(fixture("gps.jpg")).unwrap();
    photo.extend_from_slice(&second);
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("two.jpg");
    std::fs::write(&p, &photo).unwrap();
    let got = send_and_save(&mut a, &mut b, g, &p, false).await;
    assert!(got.starts_with(b"\xff\xd8\xff"));
    assert!(!has(&got, b"SecretPhoneModel"));
    assert!(!has(&got, b"Exif\0\0"));
}

/// The line that says a file was sent names that file, on both sides, so
/// a click on it can save exactly that one, and a notice written here
/// stays here.
#[tokio::test]
async fn file_lines_name_their_file_and_local_notices_stay_local() {
    let s = TestServer::start().await;
    let (g, mut a, mut b) = pair(&s).await;
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("report.pdf");
    std::fs::write(&p, b"one").unwrap();
    let first = a.send_file(g, &p, false).await.unwrap();
    std::fs::write(&p, b"two").unwrap();
    let second = a.send_file(g, &p, false).await.unwrap();
    settle(&mut [&mut a, &mut b]).await;
    let file_lines = |c: &TestClient| -> Vec<(String, Option<socketchat_proto::msg::FileId>)> {
        c.messages(g, 50)
            .into_iter()
            .filter(|l| l.file.is_some() || l.text.contains("sent report.pdf"))
            .map(|l| (l.text, l.file))
            .collect()
    };
    assert_eq!(
        file_lines(&b),
        [
            ("Ada sent report.pdf (3 bytes)".to_string(), Some(first.id)),
            ("Ada sent report.pdf (3 bytes)".to_string(), Some(second.id)),
        ]
    );
    assert_eq!(
        file_lines(&a),
        [
            ("You sent report.pdf (3 bytes)".to_string(), Some(first.id)),
            ("You sent report.pdf (3 bytes)".to_string(), Some(second.id)),
        ]
    );
    // What /save takes for each, as the line shows it.
    let files = b.shared_files(g);
    let arg = |id| socketchat_core::client::save_arg(&files, id);
    assert_eq!(arg(first.id).as_deref(), Some("report.pdf:1"));
    assert_eq!(arg(second.id).as_deref(), Some("report.pdf:2"));

    b.add_local_notice(g, "Saved report.pdf to ~/Downloads/report.pdf.")
        .unwrap();
    let last = b.messages(g, 1).pop().unwrap();
    assert_eq!(last.text, "Saved report.pdf to ~/Downloads/report.pdf.");
    assert!(last.notice);
    assert_eq!(last.file, None);
    settle(&mut [&mut a, &mut b]).await;
    assert!(
        !a.messages(g, 50)
            .iter()
            .any(|l| l.text.starts_with("Saved report.pdf")),
        "Ada never sees Bo's notice"
    );
}
