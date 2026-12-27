//! Reserve the destination before asking the instance for a one-time value.

use std::fs::{self, File};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use console::Term;

use super::{Exit, Output, Reveal, Secret};

pub struct Sink {
    reveal: Reveal,
    file: Option<Reservation>,
}

impl Sink {
    pub fn new(show_secret: bool, path: Option<&Path>) -> Result<Self, Exit> {
        let reveal = Reveal::choose(show_secret, path.is_some(), io::stdout().is_terminal());
        if reveal == Reveal::AlternateScreen
            && (!io::stdin().is_terminal()
                || std::env::var_os("TERM").is_some_and(|term| term == "dumb"))
        {
            return Err(Exit::Usage);
        }
        let file = path.map(Reservation::new).transpose()?;
        Ok(Self { reveal, file })
    }

    pub fn reveal(&self) -> Reveal {
        self.reveal
    }

    /// The path must be chosen locally before dispatch. Received bytes are never
    /// interpreted or printed to the terminal, and cannot overwrite a file.
    pub fn write_bytes(self, bytes: &[u8]) -> Result<(), Exit> {
        let mut file = self.file.ok_or(Exit::Usage)?;
        #[cfg(unix)]
        {
            let unix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let id = u128::from_be_bytes(rchat_crypto::random::array().map_err(|_| Exit::Error)?);
            if !crate::files::mark(&file.file, unix, id) {
                eprintln!(
                    "The file system could not mark this download. Check the file before opening it."
                );
            }
        }
        #[cfg(not(unix))]
        eprintln!("Check this downloaded file before opening it.");
        file.file
            .write_all(bytes)
            .and_then(|()| file.file.sync_all())
            .map_err(|_| Exit::Error)?;
        file.saved = true;
        Ok(())
    }

    /// A private answer can only leave through the destination selected before dispatch.
    pub fn write(self, answer: Output) -> Result<(), Exit> {
        let result = match (self.reveal, answer) {
            (Reveal::PrivateFile, Output::PrivateFile(secret)) => {
                self.file.ok_or(Exit::Error)?.finish(secret.expose())
            }
            (Reveal::PrivateFile, _) => return Err(Exit::Error),
            (Reveal::AlternateScreen, Output::AlternateScreen(secret)) => {
                let term = Term::stdout();
                alternate(&mut io::stdout().lock(), &secret, || {
                    term.read_key_raw().map(|_| ())
                })
            }
            (Reveal::Pipe, Output::Pipe(secret)) => {
                write_line(&mut io::stdout().lock(), secret.expose())
            }
            (_, output) => write_line(
                &mut io::stdout().lock(),
                output.public_json().ok_or(Exit::Error)?,
            ),
        };
        result.map_err(|_| Exit::Error)
    }
}

fn write_line(out: &mut impl Write, text: &str) -> io::Result<()> {
    // The JSON renderer already escapes these. Reject a raw value from any other caller.
    if text.chars().any(crate::clean::odd) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    writeln!(out, "{text}")?;
    out.flush()
}

fn alternate<W: Write>(
    output: &mut W,
    secret: &Secret,
    wait: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    struct Screen<'a, W: Write>(&'a mut W);

    impl<W: Write> Drop for Screen<'_, W> {
        fn drop(&mut self) {
            let _ = self.0.write_all(b"\x1b[2J\x1b[H\x1b[?1049l");
            let _ = self.0.flush();
        }
    }

    let screen = Screen(output);
    screen.0.write_all(b"\x1b[?1049h\x1b[2J\x1b[H")?;
    write_line(screen.0, secret.expose())?;
    write_line(screen.0, "Press any key to clear this value.")?;
    wait()
}

struct Reservation {
    file: File,
    path: PathBuf,
    saved: bool,
}

impl Reservation {
    fn new(path: &Path) -> Result<Self, Exit> {
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path).map_err(|_| Exit::Usage)?;
        Ok(Self {
            file,
            path: path.to_owned(),
            saved: false,
        })
    }

    fn finish(mut self, text: &str) -> io::Result<()> {
        write_line(&mut self.file, text)?;
        self.file.sync_all()?;
        self.saved = true;
        Ok(())
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.saved {
            return;
        }
        // Do not remove another file if the output path has changed since reservation.
        let Ok(at_path) = self.path.symlink_metadata() else {
            return;
        };
        if !at_path.is_file() {
            return;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let Ok(opened) = self.file.metadata() else {
                return;
            };
            if (opened.dev(), opened.ino()) != (at_path.dev(), at_path.ino()) {
                return;
            }
        }
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::Fields;

    #[test]
    fn private_output_is_exclusive_and_aborted_requests_do_not_leave_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("answer");
        let sink = Sink::new(false, Some(&path)).unwrap();
        assert!(Sink::new(true, Some(&path)).is_err());
        drop(sink);
        assert!(!path.exists());
        let sink = Sink::new(false, Some(&path)).unwrap();
        let rendered = Fields::secret()
            .render(br#"{"token":"private"}"#, sink.reveal())
            .unwrap();
        sink.write(rendered).unwrap();
        assert!(Sink::new(false, Some(&path)).is_err());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{\"token\":\"private\"}\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[cfg(unix)]
    #[test]
    fn reserving_does_not_follow_a_link_or_remove_a_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("secret");
        let target = dir.path().join("keep");
        std::os::unix::fs::symlink(&target, &file).unwrap();
        assert!(Sink::new(false, Some(&file)).is_err());
        assert!(!target.exists());
        fs::remove_file(&file).unwrap();
        let sink = Sink::new(false, Some(&file)).unwrap();
        fs::remove_file(&file).unwrap();
        fs::write(&file, b"keep").unwrap();
        drop(sink);
        assert_eq!(fs::read(&file).unwrap(), b"keep");
    }

    #[test]
    fn terminal_secrets_are_framed_and_cleared_even_on_cancellation() {
        let mut bytes = vec![];
        let secret = Secret::new("private".into());
        assert!(
            alternate(&mut bytes, &secret, || Err(
                io::ErrorKind::Interrupted.into()
            ))
            .is_err()
        );
        assert!(bytes.starts_with(b"\x1b[?1049h\x1b[2J\x1b[Hprivate\n"));
        assert!(bytes.ends_with(b"\x1b[2J\x1b[H\x1b[?1049l"));
        let mut bytes = vec![];
        let bad = Secret::new("\x1b[?1049lprivate".into());
        assert!(alternate(&mut bytes, &bad, || Ok(())).is_err());
        assert!(!String::from_utf8(bytes).unwrap().contains("private"));
    }
}
