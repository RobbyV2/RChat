//! GIF: the blocks after the screen descriptor.

const EXTENSION: u8 = 0x21;
const IMAGE: u8 = 0x2C;
const TRAILER: u8 = 0x3B;
const PLAIN_TEXT: u8 = 0x01;
const GRAPHIC_CONTROL: u8 = 0xF9;
const APPLICATION: u8 = 0xFF;
/// The application blocks that say how often the animation plays.
const LOOPING: [&[u8; 11]; 2] = [b"NETSCAPE2.0", b"ANIMEXTS1.0"];

fn table(flags: u8) -> usize {
    match flags & 0x80 {
        0 => 0,
        _ => 3 << ((flags & 0x07) + 1),
    }
}

/// The end of the run of data blocks that starts at `at`; none when the file ends inside it.
fn blocks_end(data: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let size = usize::from(*data.get(at)?);
        at += 1 + size;
        if size == 0 {
            return Some(at);
        }
    }
}

fn stays(data: &[u8], at: usize) -> bool {
    match data.get(at + 1) {
        Some(&GRAPHIC_CONTROL | &PLAIN_TEXT) => true,
        Some(&APPLICATION) => {
            data.get(at + 2) == Some(&11)
                && data
                    .get(at + 3..at + 14)
                    .is_some_and(|name| LOOPING.iter().any(|kept| kept[..] == *name))
        }
        _ => false,
    }
}

/// A picture cut short keeps the frame it ends in as far as it goes.
pub(crate) fn strip(data: &[u8]) -> Option<Vec<u8>> {
    if !(data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")) {
        return None;
    }
    let screen_end = 13 + table(*data.get(10)?);
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(data.get(..screen_end)?);
    let mut at = screen_end;
    loop {
        match data.get(at).copied() {
            None | Some(TRAILER) => break,
            Some(EXTENSION) => {
                let Some(end) = blocks_end(data, at + 2) else {
                    break;
                };
                if stays(data, at) {
                    out.extend_from_slice(&data[at..end]);
                }
                at = end;
            }
            Some(IMAGE) => {
                let frame_end = data
                    .get(at + 9)
                    .and_then(|&flags| blocks_end(data, at + 10 + table(flags) + 1));
                let Some(end) = frame_end else {
                    out.extend_from_slice(&data[at..]);
                    return Some(out);
                };
                out.extend_from_slice(&data[at..end]);
                at = end;
            }
            Some(_) => return None,
        }
    }
    out.push(TRAILER);
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn blocks(body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for part in body.chunks(255) {
            out.push(part.len() as u8);
            out.extend(part);
        }
        out.push(0);
        out
    }

    pub(crate) fn extension(label: u8, body: &[u8]) -> Vec<u8> {
        [vec![EXTENSION, label], blocks(body)].concat()
    }

    fn application(name: &[u8; 11], body: &[u8]) -> Vec<u8> {
        [
            vec![EXTENSION, APPLICATION, 11],
            name.to_vec(),
            blocks(body),
        ]
        .concat()
    }

    fn frame(pixels: &[u8]) -> Vec<u8> {
        [
            vec![IMAGE, 0, 0, 0, 0, 1, 0, 1, 0, 0x80],
            vec![0; 6],
            vec![2],
            blocks(pixels),
        ]
        .concat()
    }

    fn screen() -> Vec<u8> {
        [b"GIF89a".to_vec(), vec![1, 0, 1, 0, 0x80, 0, 0], vec![0; 6]].concat()
    }

    #[test]
    fn comments_and_application_data_go_and_looping_stays() {
        let control = extension(GRAPHIC_CONTROL, &[4, 10, 0, 0]);
        let looping = application(b"NETSCAPE2.0", &[1, 0, 0]);
        let data = [
            screen(),
            looping.clone(),
            extension(0xFE, b"made by Owner Name"),
            application(b"XMP DataXMP", b"<x:xmpmeta/>"),
            control.clone(),
            frame(b"one"),
            extension(0xFE, &[b'c'; 300]),
            control.clone(),
            frame(b"two"),
            vec![TRAILER],
            b"after the end".to_vec(),
        ]
        .concat();
        let expected = [
            screen(),
            looping,
            control.clone(),
            frame(b"one"),
            control,
            frame(b"two"),
            vec![TRAILER],
        ]
        .concat();
        let clean = strip(&data).unwrap();
        assert_eq!(clean, expected);
        assert_eq!(strip(&clean).unwrap(), clean);
    }

    #[test]
    fn a_picture_cut_short_keeps_its_frames() {
        let whole = [screen(), frame(b"one"), frame(b"two and more")].concat();
        let cut = &whole[..whole.len() - 4];
        assert_eq!(strip(cut).unwrap(), cut);
        let in_comment = [screen(), frame(b"one"), vec![EXTENSION, 0xFE, 40, b'x']].concat();
        assert_eq!(
            strip(&in_comment).unwrap(),
            [screen(), frame(b"one"), vec![TRAILER]].concat()
        );
        assert_eq!(strip(&[screen(), vec![0x99]].concat()), None);
        assert_eq!(strip(b"GIF89a"), None);
    }
}
