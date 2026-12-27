use super::{Metadata, inspect};

fn reject_prefixes(bytes: &[u8]) {
    for end in 0..bytes.len() {
        assert_eq!(inspect(&bytes[..end]), None, "accepted {end} bytes");
    }
}

fn frame(format: u8, size: usize) -> Vec<u8> {
    let mut frame = vec![0xff, 0xfb, format, 0];
    frame.resize(size, 0);
    frame
}

#[test]
fn mp3_requires_consecutive_complete_layer_three_frames() {
    let mut bytes = frame(0x90, 417).repeat(3);
    assert_eq!(inspect(&bytes), Some(Metadata::audio("audio/mpeg", 78)));
    reject_prefixes(&bytes);
    bytes[417] = 0;
    assert_eq!(inspect(&bytes), None);
    for format in [0, 0xf0, 0x9c] {
        assert_eq!(inspect(&frame(format, 417).repeat(3)), None);
    }
}

#[test]
fn mp3_uses_samples_across_tags_padding_and_bitrate_changes() {
    let mut bytes = b"ID3\x04\0\0\0\0\0\x04\0\0\0\0".to_vec();
    bytes.extend(frame(0x90, 417).repeat(3));
    bytes.extend(frame(0xa2, 523));
    bytes.extend(b"TAG");
    bytes.extend([0; 125]);
    assert_eq!(inspect(&bytes), Some(Metadata::audio("audio/mpeg", 104)));
    bytes[6] = 0x80;
    assert_eq!(inspect(&bytes), None);
}

fn atom(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let size = (data.len() as u32 + 8).to_be_bytes();
    [size.as_slice(), name, data].concat()
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

// One chunk containing one sample. Codec data below is just enough to
// exercise the container, without needing a decoder or binary test files.
fn mp4(video: bool) -> Vec<u8> {
    let brand = atom(b"ftyp", b"isom\0\0\0\0mp42");
    let offset = brand.len() as u32 + 8;
    let sample = atom(b"mdat", &[0, 0, 0, 2, 0x65, 0x80]);
    let mut clock = words(&[0, 0, 0, 1000, 500, 0]);
    let mdhd = atom(b"mdhd", &clock);
    clock.resize(100, 0);
    let mvhd = atom(b"mvhd", &clock);
    let mut header = words(&[3, 0, 0, 1, 0, 500]);
    header.resize(84, 0);
    let mut handler = [0; 24];
    let mut description = words(&[0, 1]);
    let entry = if video {
        handler[8..12].copy_from_slice(b"vide");
        header[40..76].copy_from_slice(&words(&[0, 1 << 16, 0, 0xffff0000, 0, 0, 0, 0, 1 << 30]));
        header[76..].copy_from_slice(&words(&[640 << 16, 360 << 16]));
        description.resize(78, 0);
        description[24..28].copy_from_slice(&words(&[640 << 16 | 360]));
        description.extend(atom(
            b"avcC",
            &[
                1, 66, 0, 30, 255, 225, 0, 4, 103, 66, 0, 30, 1, 0, 2, 104, 128,
            ],
        ));
        atom(b"avc1", &description)
    } else {
        handler[8..12].copy_from_slice(b"soun");
        description.extend(words(&[0, 0, 2 << 16 | 16, 0, 44100 << 16]));
        description.extend(atom(
            b"esds",
            &[
                0, 0, 0, 0, 3, 25, 0, 1, 0, 4, 17, 64, 21, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 2,
                18, 16, 6, 1, 2,
            ],
        ));
        atom(b"mp4a", &description)
    };
    let tables = [
        atom(b"stsd", &[words(&[0, 1]), entry].concat()),
        atom(b"stts", &words(&[0, 1, 1, 500])),
        atom(b"stsc", &words(&[0, 1, 1, 1, 1])),
        atom(b"stsz", &words(&[0, 6, 1])),
        atom(b"stco", &words(&[0, 1, offset])),
    ]
    .concat();
    let reference = atom(b"url ", &words(&[1]));
    let dref = atom(b"dref", &[words(&[0, 1]), reference].concat());
    let minf = atom(
        b"minf",
        &[atom(b"dinf", &dref), atom(b"stbl", &tables)].concat(),
    );
    let mdia = atom(b"mdia", &[mdhd, atom(b"hdlr", &handler), minf].concat());
    let track = atom(b"trak", &[atom(b"tkhd", &header), mdia].concat());
    [brand, sample, atom(b"moov", &[mvhd, track].concat())].concat()
}

#[test]
fn mp4_uses_track_type_and_display_rotation() {
    let bytes = mp4(true);
    assert_eq!(
        inspect(&bytes),
        Some(Metadata::video("video/mp4", (360, 640), 500))
    );
    reject_prefixes(&bytes);
    assert_eq!(
        inspect(&mp4(false)),
        Some(Metadata::audio("audio/mp4", 500))
    );
}

#[test]
fn mp4_rejects_external_missing_or_inconsistent_samples() {
    for (name, offset, value) in [
        (b"url ", 0, 0),
        (b"stco", 8, 4),
        (b"stsz", 4, 7),
        (b"stsz", 8, u32::MAX),
        (b"stsc", 12, 0),
        (b"stts", 12, 499),
        (b"mdhd", 12, 0),
        (b"tkhd", 20, 900),
        (b"mvhd", 12, 0),
        (b"mvhd", 16, u32::MAX),
        (b"avc1", 24, u32::MAX),
    ] {
        let mut bytes = mp4(true);
        let at = bytes.windows(4).position(|s| s == name).unwrap() + 4 + offset;
        bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
        assert_eq!(inspect(&bytes), None, "{name:?} at {offset}");
    }
    assert_eq!(inspect(b"\0\0\0\x10ftypmp42\0\0\0\0"), None);
    assert_eq!(
        inspect(b"\0\0\0\x01ftyp\xff\xff\xff\xff\xff\xff\xff\xff"),
        None
    );
}

fn ebml(id: &[u8], data: &[u8]) -> Vec<u8> {
    assert!(data.len() < 127);
    [id, &[0x80 | data.len() as u8], data].concat()
}

fn webm(video: bool, duration: Option<f64>, block_track: u8) -> Vec<u8> {
    let mut bytes = ebml(b"\x1a\x45\xdf\xa3", &ebml(b"\x42\x82", b"webm"));
    bytes.extend(b"\x18\x53\x80\x67\xff");
    let mut info = ebml(b"\x2a\xd7\xb1", &1_000_000u32.to_be_bytes());
    if let Some(ticks) = duration {
        info.extend(ebml(b"\x44\x89", &ticks.to_be_bytes()));
    }
    bytes.extend(ebml(b"\x15\x49\xa9\x66", &info));
    let mut track = ebml(&[0xd7], &[1]);
    track.extend(ebml(&[0x73, 0xc5], &[1]));
    track.extend(ebml(&[0x83], &[if video { 1 } else { 2 }]));
    track.extend(ebml(b"\x23\xe3\x83", &20_000_000u32.to_be_bytes()));
    if video {
        track.extend(ebml(&[0x86], b"V_VP8"));
        track.extend(ebml(&[0xe0], b"\xb0\x82\x01\x40\xba\x81\xf0"));
    } else {
        track.extend(ebml(&[0x86], b"A_OPUS"));
        track.extend(ebml(
            &[0x63, 0xa2],
            b"OpusHead\x01\x01\0\0\x80\xbb\0\0\0\0\0",
        ));
        track.extend(ebml(&[0xe1], b"\x9f\x81\x01"));
    }
    bytes.extend(ebml(b"\x16\x54\xae\x6b", &ebml(&[0xae], &track)));
    for start in [0u8, 20] {
        let mut cluster = ebml(&[0xe7], &[start]);
        cluster.extend(ebml(
            &[0xa3],
            &[0x80 | block_track, 0, 0, 0x80, 0xf8, 0xff, 0xfe],
        ));
        if duration.is_some() {
            bytes.extend(ebml(b"\x1f\x43\xb6\x75", &cluster));
        } else {
            bytes.extend(b"\x1f\x43\xb6\x75\xff");
            bytes.extend(cluster);
        }
    }
    bytes
}

#[test]
fn webm_uses_declared_duration_or_recorded_block_times() {
    assert_eq!(
        inspect(&webm(true, Some(40.0), 1)),
        Some(Metadata::video("video/webm", (320, 240), 40))
    );
    assert_eq!(
        inspect(&webm(false, None, 1)),
        Some(Metadata::audio("audio/webm", 40))
    );
}

#[test]
fn webm_requires_real_tracks_finite_timing_and_complete_blocks() {
    assert_eq!(inspect(b"\x1a\x45\xdf\xa3\x87\x42\x82\x84webm"), None);
    assert_eq!(inspect(&webm(true, None, 2)), None);
    for duration in [f64::NAN, f64::INFINITY, 0.0, 10.0, -1.0, 1e15] {
        assert_eq!(inspect(&webm(false, Some(duration), 1)), None);
    }
    let mut bytes = webm(true, None, 1);
    bytes.pop();
    assert_eq!(inspect(&bytes), None);
    bytes[0] = 0;
    assert_eq!(inspect(&bytes), None);
}
