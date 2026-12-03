//! The one EXIF fact a picture needs to show the same way: how it is turned.

const ORIENTATION: u16 = 0x0112;
const SHORT: u16 = 3;
const LONG: u16 = 4;

/// The prefix of an EXIF block inside a JPEG segment; some WebP writers keep it too.
pub(crate) const PREFIX: &[u8] = b"Exif\0\0";

/// A TIFF block holding only an orientation.
pub(crate) type Turned = [u8; 26];

/// How the TIFF block `tiff` says the picture is turned (1 to 8), when it says so.
fn orientation(tiff: &[u8]) -> Option<u16> {
    let little = match tiff.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let short = |at: usize| {
        let b: [u8; 2] = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(match little {
            true => u16::from_le_bytes(b),
            false => u16::from_be_bytes(b),
        })
    };
    let long = |at: usize| {
        let b: [u8; 4] = tiff.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(match little {
            true => u32::from_le_bytes(b),
            false => u32::from_be_bytes(b),
        })
    };
    let directory = usize::try_from(long(4)?).ok()?;
    let entries = usize::from(short(directory)?);
    (0..entries)
        .map(|i| directory.saturating_add(2 + i * 12))
        .find(|&entry| short(entry) == Some(ORIENTATION))
        .and_then(|entry| match short(entry.saturating_add(2))? {
            SHORT => short(entry.saturating_add(8)),
            LONG => u16::try_from(long(entry.saturating_add(8))?).ok(),
            _ => None,
        })
        .filter(|turn| (1..=8).contains(turn))
}

/// What stays of the EXIF block `tiff` (with or without its `Exif` prefix): a block holding only
/// its orientation, when it turns the picture.
pub(crate) fn turned(tiff: &[u8]) -> Option<Turned> {
    let turn = orientation(tiff.strip_prefix(PREFIX).unwrap_or(tiff)).filter(|&turn| turn != 1)?;
    let mut out = [0u8; 26];
    out[..4].copy_from_slice(b"MM\0*");
    out[4..8].copy_from_slice(&8u32.to_be_bytes());
    out[8..10].copy_from_slice(&1u16.to_be_bytes());
    out[10..12].copy_from_slice(&ORIENTATION.to_be_bytes());
    out[12..14].copy_from_slice(&SHORT.to_be_bytes());
    out[14..18].copy_from_slice(&1u32.to_be_bytes());
    out[18..20].copy_from_slice(&turn.to_be_bytes());
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// An EXIF block as a camera writes it: a maker, the orientation `turn` and a GPS directory.
    pub(crate) fn camera(turn: u16, little: bool) -> Vec<u8> {
        let short = |v: u16| match little {
            true => v.to_le_bytes(),
            false => v.to_be_bytes(),
        };
        let long = |v: u32| match little {
            true => v.to_le_bytes(),
            false => v.to_be_bytes(),
        };
        let maker = b"SecretCam 9000\0\0";
        let mut out = match little {
            true => b"II*\0".to_vec(),
            false => b"MM\0*".to_vec(),
        };
        out.extend(long(8));
        out.extend(short(3));
        let after = 8 + 2 + 3 * 12 + 4;
        // Make, ASCII, at `after`.
        out.extend(short(0x010F));
        out.extend(short(2));
        out.extend(long(maker.len() as u32));
        out.extend(long(after as u32));
        out.extend(short(ORIENTATION));
        out.extend(short(SHORT));
        out.extend(long(1));
        out.extend(short(turn));
        out.extend(short(0));
        // The GPS directory, after the maker.
        out.extend(short(0x8825));
        out.extend(short(LONG));
        out.extend(long(1));
        out.extend(long((after + maker.len()) as u32));
        out.extend(long(0));
        out.extend(maker);
        out.extend(short(1));
        out.extend(short(1));
        out.extend(short(2));
        out.extend(long(2));
        out.extend(b"N\0\0\0");
        out.extend(long(0));
        out.extend(b"GPS 59.3293 18.0686");
        out
    }

    #[test]
    fn a_turned_picture_keeps_only_its_orientation() {
        for little in [true, false] {
            for turn in 2..=8 {
                let kept = turned(&camera(turn, little)).unwrap();
                assert_eq!(orientation(&kept), Some(turn));
                assert_eq!(turned(&kept), Some(kept));
                assert!(!kept.windows(6).any(|w| w == b"Secret"));
            }
            assert_eq!(turned(&camera(1, little)), None);
            assert_eq!(turned(&camera(9, little)), None);
        }
    }

    #[test]
    fn the_prefix_of_a_jpeg_segment_is_read_through() {
        let mut block = PREFIX.to_vec();
        block.extend(camera(6, true));
        assert_eq!(turned(&block).map(|t| orientation(&t)), Some(Some(6)));
    }

    #[test]
    fn blocks_that_do_not_read_keep_nothing() {
        let good = camera(6, false);
        for cut in 0..good.len().min(40) {
            let _ = turned(&good[..cut]);
        }
        assert_eq!(turned(b""), None);
        assert_eq!(turned(b"MM\0*\xFF\xFF\xFF\xFF"), None);
        assert_eq!(turned(b"II*\0\x08\0\0\0\xFF\xFF"), None);
        assert_eq!(turned(b"XX*\0\x08\0\0\0"), None);
    }
}
