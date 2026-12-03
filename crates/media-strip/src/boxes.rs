//! The boxes HEIF, AVIF and JPEG XL files are made of: a size, a four-letter kind and a body.

pub(crate) struct Span {
    pub(crate) kind: [u8; 4],
    pub(crate) start: usize,
    pub(crate) body: usize,
    pub(crate) end: usize,
}

/// The big-endian number of `size` bytes at `at`.
pub(crate) fn uint(data: &[u8], at: usize, size: usize) -> Option<u64> {
    let bytes = data.get(at..at.checked_add(size)?)?;
    Some(
        bytes
            .iter()
            .fold(0, |value, &byte| value << 8 | u64::from(byte)),
    )
}

/// The box that starts at `start` and ends by `limit`.
fn span(data: &[u8], start: usize, limit: usize) -> Option<Span> {
    let size = usize::try_from(uint(data, start, 4)?).ok()?;
    let kind = data.get(start + 4..start + 8)?.try_into().ok()?;
    let (body, end) = match size {
        0 => (start + 8, limit),
        1 => {
            let large = usize::try_from(uint(data, start + 8, 8)?).ok()?;
            (start + 16, start.checked_add(large)?)
        }
        size => (start + 8, start.checked_add(size)?),
    };
    (body <= end && end <= limit).then_some(Span {
        kind,
        start,
        body,
        end,
    })
}

/// The boxes that fill `at..end`; none when they do not.
pub(crate) fn spans(data: &[u8], mut at: usize, end: usize) -> Option<Vec<Span>> {
    let mut out = Vec::new();
    while at < end {
        let next = span(data, at, end)?;
        at = next.end;
        out.push(next);
    }
    Some(out)
}

/// A box of `kind` around `body`.
pub(crate) fn boxed(kind: &[u8; 4], body: &[u8]) -> Option<Vec<u8>> {
    let size = u32::try_from(body.len().checked_add(8)?).ok()?;
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_are_read_in_every_size_form() {
        let plain = boxed(b"abcd", b"body").unwrap();
        let mut large = vec![0, 0, 0, 1];
        large.extend(b"wide");
        large.extend(20u64.to_be_bytes());
        large.extend(b"wide");
        let mut last = vec![0, 0, 0, 0];
        last.extend(b"rest");
        last.extend(b"to the end");
        let data = [plain, large, last].concat();
        let read = spans(&data, 0, data.len()).unwrap();
        let seen: Vec<(&[u8], &[u8])> = read
            .iter()
            .map(|s| (&s.kind[..], &data[s.body..s.end]))
            .collect();
        assert_eq!(
            seen,
            [
                (&b"abcd"[..], &b"body"[..]),
                (b"wide", b"wide"),
                (b"rest", b"to the end")
            ]
        );
    }

    #[test]
    fn boxes_that_do_not_fit_are_refused() {
        for data in [
            &b"\0\0\0\x10abcdshort"[..],
            b"\0\0\0\x04abcd",
            b"\0\0\0\x08abc",
            b"\0\0\0\x01abcd\0\0\0\0\0\0\0\x08",
        ] {
            assert!(spans(data, 0, data.len()).is_none());
        }
    }
}
