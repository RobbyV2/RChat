//! The photos of `assets/strip_cases` against what `cases.json` says of each.

use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
use image::metadata::Orientation;
use image::{AnimationDecoder, ImageDecoder, ImageReader};
use rchat_media_strip::{Kind, strip};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::Cursor;
use std::path::PathBuf;

#[derive(Deserialize)]
struct Case {
    file: String,
    kind: String,
    /// The size and the SHA-256 of the file without its details.
    bytes: usize,
    clean: String,
    /// Texts of the details: each is in the file, and none is in what is left.
    gone: Vec<String>,
    frames: usize,
    /// Whether the file has a colour profile, which stays.
    profile: bool,
    /// The way EXIF says to turn the picture, which stays.
    turn: Option<u8>,
}

fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/strip_cases")
}

fn cases() -> Vec<(Case, Vec<u8>)> {
    let list = std::fs::read(folder().join("cases.json")).expect("the list of cases");
    let list: Vec<Case> = serde_json::from_slice(&list).expect("cases");
    list.into_iter()
        .map(|case| {
            let data = std::fs::read(folder().join(&case.file)).expect("a case");
            (case, data)
        })
        .collect()
}

fn holds(data: &[u8], text: &str) -> bool {
    data.windows(text.len()).any(|part| part == text.as_bytes())
}

/// The frames a decoder draws, each with the time it shows.
fn drawn(case: &Case, data: &[u8]) -> Vec<(Vec<u8>, (u32, u32))> {
    let read = Cursor::new(data);
    let frames = match (case.kind.as_str(), case.frames) {
        (_, 1) => {
            let still = image::load_from_memory(data).expect("a picture");
            return vec![(still.to_rgba8().into_raw(), (0, 1))];
        }
        ("gif", _) => GifDecoder::new(read).expect("gif").into_frames(),
        ("png", _) => PngDecoder::new(read)
            .expect("png")
            .apng()
            .expect("apng")
            .into_frames(),
        ("webp", _) => WebPDecoder::new(read).expect("webp").into_frames(),
        (kind, _) => panic!("no frames of {kind}"),
    };
    frames
        .collect_frames()
        .expect("frames")
        .into_iter()
        .map(|frame| {
            let shown = frame.delay().numer_denom_ms();
            (frame.into_buffer().into_raw(), shown)
        })
        .collect()
}

/// The colour profile and the turn a decoder reads.
fn shown(data: &[u8]) -> (Option<Vec<u8>>, Orientation) {
    let mut decoder = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .expect("a format")
        .into_decoder()
        .expect("a decoder");
    let profile = decoder.icc_profile().expect("profile");
    (profile, decoder.orientation().expect("orientation"))
}

#[test]
fn every_case_loses_its_details_and_keeps_its_picture() {
    let cases = cases();
    assert!(cases.len() >= 11);
    for (case, data) in &cases {
        let name = &case.file;
        let kind = Kind::of(&data[..data.len().min(rchat_media_strip::HEAD)]);
        assert_eq!(kind.map(Kind::as_str), Some(case.kind.as_str()), "{name}");
        let clean = strip(data).expect(name).expect(name);
        assert_eq!(clean.len(), case.bytes, "{name}");
        assert_eq!(hex::encode(Sha256::digest(&clean)), case.clean, "{name}");
        assert_eq!(strip(&clean), Ok(Some(clean.clone())), "{name}");
        assert!(case.gone.len() >= 2, "{name}");
        for text in &case.gone {
            assert!(holds(data, text) && !holds(&clean, text), "{name}: {text}");
        }
        if matches!(case.kind.as_str(), "heif" | "jxl") {
            continue;
        }
        let (before, after) = (drawn(case, data), drawn(case, &clean));
        assert_eq!(before.len(), case.frames, "{name}");
        assert!(before == after, "{name}: the picture changed");
        let ((profile, turn), (kept_profile, kept_turn)) = (shown(data), shown(&clean));
        assert_eq!(profile.is_some(), case.profile, "{name}");
        assert!(
            profile == kept_profile,
            "{name}: the colour profile changed"
        );
        assert_eq!(turn, kept_turn, "{name}");
        if let Some(turn) = case.turn {
            assert_eq!(Some(kept_turn), Orientation::from_exif(turn), "{name}");
        }
    }
}

#[test]
fn a_file_in_place_keeps_its_size() {
    for (case, data) in cases().iter().filter(|(case, _)| case.kind == "heif") {
        assert_eq!(case.bytes, data.len(), "{}", case.file);
    }
}

#[test]
fn cut_and_damaged_cases_are_read_to_an_answer() {
    for (case, data) in cases() {
        let mut tries: Vec<Vec<u8>> = (0..data.len()).map(|cut| data[..cut].to_vec()).collect();
        for at in 0..data.len() {
            let flips: &[u8] = if at < 512 {
                &[0x01, 0x80, 0xFF]
            } else {
                &[0xFF]
            };
            for flip in flips {
                let mut damaged = data.clone();
                damaged[at] ^= flip;
                tries.push(damaged);
            }
        }
        for damaged in tries {
            if let Ok(Some(clean)) = strip(&damaged) {
                assert!(strip(&clean) == Ok(Some(clean.clone())), "{}", case.file);
            }
        }
    }
}
