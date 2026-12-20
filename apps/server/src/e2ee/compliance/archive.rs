//! The compliance archive: one file of JSON lines a day, named `<YYYY-MM-DD>.jsonl`.

use std::io::Write as _;
use std::path::PathBuf;

use serde_json::Value;
use time::{Date, OffsetDateTime};

/// The most days one export covers.
pub const EXPORT_DAYS_MAX: i64 = 366;

/// The archive's folder.
pub struct Archive {
    dir: PathBuf,
}

impl Archive {
    pub fn new(dir: PathBuf) -> Archive {
        Archive { dir }
    }

    fn day_file(&self, day: Date) -> PathBuf {
        self.dir.join(format!("{day}.jsonl"))
    }

    /// Appends `lines`, each with the unix second it is filed under, to their days' files.
    pub fn append(&self, lines: &[(i64, Value)]) -> std::io::Result<()> {
        let mut open: Option<(Date, std::fs::File)> = None;
        for (at, line) in lines {
            let day = OffsetDateTime::from_unix_timestamp(*at)
                .unwrap_or(OffsetDateTime::UNIX_EPOCH)
                .date();
            let file = match &mut open {
                Some((d, file)) if *d == day => file,
                _ => {
                    if let Some((_, file)) = open.take() {
                        file.sync_data()?;
                    }
                    &mut open.insert((day, self.open_day(day)?)).1
                }
            };
            let mut text = line.to_string();
            text.push('\n');
            file.write_all(text.as_bytes())?;
        }
        if let Some((_, file)) = open {
            file.sync_data()?;
        }
        Ok(())
    }

    fn open_day(&self, day: Date) -> std::io::Result<std::fs::File> {
        let mut open = std::fs::OpenOptions::new();
        open.append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        open.open(self.day_file(day))
    }

    /// The day files from `from` to `to`, both included, that exist.
    pub fn days(&self, from: Date, to: Date) -> Vec<PathBuf> {
        std::iter::successors(Some(from), |date| date.next_day())
            .take_while(|day| *day <= to)
            .map(|day| self.day_file(day))
            .filter(|path| path.is_file())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lines_go_to_their_days() {
        let dir = std::env::temp_dir().join(format!("rchat-archive-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let archive = Archive::new(dir.clone());
        let day = 86_400;
        archive
            .append(&[
                (day * 3 + 5, json!({"n": 1})),
                (day * 3 + 6, json!({"n": 2})),
                (day * 5, json!({"n": 3})),
            ])
            .expect("written");
        archive
            .append(&[(day * 3 + 7, json!({"n": 4}))])
            .expect("written");
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).expect("file");
        assert_eq!(
            read("1970-01-04.jsonl"),
            "{\"n\":1}\n{\"n\":2}\n{\"n\":4}\n"
        );
        assert_eq!(read("1970-01-06.jsonl"), "{\"n\":3}\n");
        let at = |d: i64| {
            OffsetDateTime::from_unix_timestamp(d * day)
                .expect("day")
                .date()
        };
        assert_eq!(archive.days(at(0), at(10)).len(), 2);
        assert_eq!(archive.days(at(4), at(4)).len(), 0);
        assert_eq!(
            archive.days(at(5), at(5)),
            vec![dir.join("1970-01-06.jsonl")]
        );
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}
