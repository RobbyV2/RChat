//! Local QR input and output. Scanning never opens a link or runs a command.
//! Decoded text is private even when it does not look like a known RChat code.
use super::{Exit, Result, input, interactive, secret};
use image::{GrayImage, ImageFormat, ImageReader, Limits, Luma};
use qrcode::{Color, QrCode};
use rchat_cli_core::output::{Fields, Sink};
use std::{
    io::{self, Cursor, IsTerminal, Read, Write},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const IMAGE_LIMIT: u64 = 8 * 1024 * 1024;
const TEXT_LIMIT: usize = 4096;
const MARGIN: usize = 4;
const SCALE: usize = 6;

#[derive(clap::Args)]
pub(super) struct Args {
    /// Public text to encode. Use - for private input or standard input.
    #[arg(required_unless_present = "read", conflicts_with = "read")]
    text: Option<String>,
    /// Decode one QR code from a local PNG or JPEG. No links are opened.
    #[arg(long, value_name = "IMAGE")]
    read: Option<PathBuf>,
    /// Write the PNG, or the decoded JSON string, to a new private file.
    #[arg(long, conflicts_with = "show_secret", value_name = "FILE")]
    out: Option<PathBuf>,
    /// Reveal decoded text once, or allow private input to be rendered as QR.
    #[arg(long)]
    show_secret: bool,
}

fn dark(code: &QrCode, x: usize, y: usize) -> bool {
    let interior = MARGIN..MARGIN + code.width();
    interior.contains(&x) && interior.contains(&y) && code[(x - MARGIN, y - MARGIN)] == Color::Dark
}

fn png(code: &QrCode) -> Result<Zeroizing<Vec<u8>>> {
    let size = ((code.width() + MARGIN * 2) * SCALE) as u32;
    let mut image = GrayImage::from_fn(size, size, |x, y| {
        Luma([if dark(code, x as usize / SCALE, y as usize / SCALE) {
            0
        } else {
            255
        }])
    });
    let mut bytes = Zeroizing::new(Vec::new());
    let result = image.write_to(&mut Cursor::new(&mut *bytes), ImageFormat::Png);
    image.fill(0);
    result.map_err(|_| Exit::Error)?;
    Ok(bytes)
}

fn render(code: &QrCode, out: &mut impl Write, terminal: bool) -> io::Result<()> {
    let size = code.width() + MARGIN * 2;
    for y in (0..size).step_by(2) {
        if terminal {
            write!(out, "\x1b[30;47m")?;
        }
        for x in 0..size {
            let pixel = match (dark(code, x, y), dark(code, x, y + 1)) {
                (false, false) => ' ',
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
            };
            write!(out, "{pixel}")?;
        }
        if terminal {
            write!(out, "\x1b[0m")?;
        }
        writeln!(out)?;
    }
    out.flush()
}

fn decode(bytes: &[u8]) -> Result<Zeroizing<String>> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| Exit::Usage)?;
    if !matches!(reader.format(), Some(ImageFormat::Png | ImageFormat::Jpeg)) {
        return Err(Exit::Usage);
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| Exit::Refused)?.into_luma8();
    if image.width() < 21 || image.height() < 21 || image.as_raw().len() > 8 * 1024 * 1024 {
        return Err(Exit::Limit);
    }
    let mut prepared = rqrr::PreparedImage::prepare(image);
    let grids = prepared.detect_grids();
    let [grid] = grids.as_slice() else {
        return Err(Exit::Usage);
    };
    let mut raw = Zeroizing::new(Vec::new());
    grid.decode_to(&mut *raw).map_err(|_| Exit::Usage)?;
    if raw.is_empty() || raw.len() > TEXT_LIMIT {
        return Err(Exit::Limit);
    }
    let text = std::str::from_utf8(&raw).map_err(|_| Exit::Usage)?;
    Ok(Zeroizing::new(text.to_owned()))
}

pub(super) fn display(text: String) -> Result<()> {
    run(Args {
        text: Some(text),
        read: None,
        out: None,
        show_secret: false,
    })
}

pub(super) fn read(path: &Path) -> Result<Zeroizing<String>> {
    let bytes = rchat_cli_core::files::read_regular(path, IMAGE_LIMIT)?;
    decode(&bytes)
        .inspect_err(|_| eprintln!("Choose a PNG or JPEG with a single readable text QR code."))
}

pub(super) fn prompt(path: Option<&Path>, label: &str) -> Result<super::Secret<String>> {
    match path {
        Some(path) => {
            let mut value = read(path)?;
            Ok(super::Secret::new(std::mem::take(&mut *value)))
        }
        None => secret(label),
    }
}

pub(super) fn run(args: Args) -> Result<()> {
    if let Some(path) = args.read {
        let text = read(&path)?;
        let mut reveal = args.show_secret;
        if args.out.is_none() && !reveal {
            if !interactive() || !io::stdout().is_terminal() {
                eprintln!(
                    "QR codes can contain private information. Choose --out FILE or --show-secret."
                );
                return Err(Exit::Usage);
            }
            if input("The QR code may contain a secret. Type reveal to display it once.")?
                != "reveal"
            {
                return Err(Exit::Cancelled);
            }
            reveal = true;
        }
        let sink = Sink::new(reveal, args.out.as_deref())?;
        let json = Zeroizing::new(serde_json::to_vec(text.as_str()).map_err(|_| Exit::Error)?);
        let output = Fields::secret().render(&json, sink.reveal())?;
        return sink.write(output);
    }
    let mut text = Zeroizing::new(args.text.ok_or(Exit::Usage)?);
    let private = text.as_str() == "-";
    if private {
        if !args.show_secret && args.out.is_none() {
            eprintln!("Use --out FILE to save the QR code or --show-secret to display it.");
            return Err(Exit::Usage);
        }
        if interactive() {
            *text = secret("Private QR text  ")?.expose().clone();
        } else {
            text.clear();
            io::stdin()
                .lock()
                .take(TEXT_LIMIT as u64 + 1)
                .read_to_string(&mut text)
                .map_err(|_| Exit::Usage)?;
            if text.ends_with('\n') {
                text.pop();
                if text.ends_with('\r') {
                    text.pop();
                }
            }
        }
    } else if rchat_identity::codes::secret_kind_of(&text).is_some() {
        eprintln!("Use - for private input. Command arguments may remain in shell history.");
        return Err(Exit::Refused);
    }
    if text.is_empty() || text.len() > TEXT_LIMIT {
        return Err(Exit::Usage);
    }
    let code = QrCode::new(text.as_bytes()).map_err(|_| {
        eprintln!("The text is too long for a single QR code.");
        Exit::Limit
    })?;
    if let Some(path) = args.out {
        return Sink::new(false, Some(&path))?.write_bytes(&png(&code)?);
    }
    let terminal = io::stdout().is_terminal();
    if terminal
        && crossterm::terminal::size()
            .is_ok_and(|(width, _)| usize::from(width) < code.width() + MARGIN * 2)
    {
        eprintln!("This QR code needs a wider terminal. Use --out FILE to save it as PNG.");
        return Err(Exit::Limit);
    }
    if terminal && private {
        if !interactive() {
            return Err(Exit::Refused);
        }
        let term = console::Term::stdout();
        term.write_str("\x1b[?1049h\x1b[2J\x1b[H")
            .map_err(|_| Exit::Error)?;
        let result = render(&code, &mut io::stdout().lock(), true)
            .and_then(|_| term.write_line("Press any key to clear this code."))
            .and_then(|_| term.read_key().map(|_| ()));
        term.write_str("\x1b[0m\x1b[2J\x1b[H\x1b[?1049l")
            .map_err(|_| Exit::Error)?;
        return result.map_err(|_| Exit::Error);
    }
    render(&code, &mut io::stdout().lock(), terminal).map_err(|_| Exit::Error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn local_qr_roundtrips_and_pipe_rendering_has_no_terminal_controls() {
        let text = "https://chat.example/#garden_42";
        let code = QrCode::new(text).unwrap();
        assert_eq!(decode(&png(&code).unwrap()).unwrap().as_str(), text);
        let mut output = Vec::new();
        render(&code, &mut output, false).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(!output.contains('\x1b'));
        assert_eq!(
            output.lines().count(),
            (code.width() + 2 * MARGIN).div_ceil(2)
        );
        assert!(
            output
                .lines()
                .all(|s| s.chars().count() == code.width() + 2 * MARGIN)
        );
        assert!(decode(b"not image data").is_err());
    }

    #[test]
    fn reading_and_writing_have_unambiguous_modes() {
        assert!(
            crate::Options::try_parse_from([
                "rchat-cli",
                "device",
                "approve",
                "--qr-image",
                "photo.png"
            ])
            .is_ok()
        );
        for argv in [
            &["qr"][..],
            &["qr", "public", "--read", "photo.png"],
            &[
                "qr",
                "--read",
                "photo.png",
                "--show-secret",
                "--out",
                "file",
            ],
        ] {
            assert!(
                crate::Options::try_parse_from(
                    std::iter::once("rchat-cli").chain(argv.iter().copied())
                )
                .is_err()
            );
        }
    }
}
