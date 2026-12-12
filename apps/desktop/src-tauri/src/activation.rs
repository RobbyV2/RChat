// Only the OS can supply a path. The page gets an expiring number and can ask the user
// for a preview of that one file. Nothing in a URL can select a local file.
use crate::{MAIN, Prompt, Shell, lock, push_links, show_main};
use rchat_desktop_core::launch::Launch;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State, ipc::Response};
use url::Url;

const LIMIT: u64 = 256 * 1024 * 1024;
const CHUNK: u64 = 1024 * 1024;
const EXPIRED: &str = "Open the file again to preview it.";
const INVALID: &str = "Choose a local .rchat export.";
const FAILED: &str = "Couldn’t read the settings file.";

#[derive(Default)]
pub struct Documents {
    next: u64,
    current: Option<Document>,
}

struct Document {
    id: u64,
    since: Instant,
    stage: Stage,
}

enum Stage {
    Waiting(PathBuf),
    Busy,
    Reading { file: File, left: u64 },
}

impl Documents {
    fn queue(&mut self, path: PathBuf) -> u64 {
        self.next += 1;
        self.current = Some(Document {
            id: self.next,
            since: Instant::now(),
            stage: Stage::Waiting(path),
        });
        self.next
    }

    fn active(&mut self) -> Option<&mut Document> {
        if self
            .current
            .as_ref()
            .is_some_and(|doc| doc.since.elapsed() > Duration::from_secs(600))
        {
            self.current = None;
        }
        self.current.as_mut()
    }

    fn stage(&mut self, id: u64) -> Result<&mut Stage, &'static str> {
        self.active()
            .filter(|doc| doc.id == id)
            .map(|doc| &mut doc.stage)
            .ok_or(EXPIRED)
    }

    fn discard(&mut self, id: u64) {
        if self.current.as_ref().is_some_and(|doc| doc.id == id) {
            self.current = None;
        }
    }

    // A queued activation can predate the first page load. A read grant cannot cross
    // a page change or a return to the tray.
    pub fn revoke_read(&mut self) {
        if !matches!(
            self.current.as_ref().map(|doc| &doc.stage),
            Some(Stage::Waiting(_))
        ) {
            self.current = None;
        }
    }
}

fn local_export(path: &Path) -> bool {
    if !path.is_absolute()
        || !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("rchat"))
        || path.components().any(|p| p == Component::ParentDir)
        || path.as_os_str().len() > 4096
    {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        // No UNC shares, NT devices, verbatim prefixes or alternate data streams.
        let mut components = path.components();
        if !matches!(components.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            || components.any(|part| part.as_os_str().to_string_lossy().contains(':'))
        {
            return false;
        }
    }
    true
}

fn export_path(arg: &str) -> Option<PathBuf> {
    let path = if Path::new(arg).is_absolute() {
        PathBuf::from(arg)
    } else {
        let url = Url::parse(arg).ok()?;
        if url.scheme() != "file"
            || url.host_str().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        url.to_file_path().ok()?
    };
    local_export(&path).then_some(path)
}

pub fn open(app: &AppHandle, arg: &str) {
    if arg.len() > 4096 {
        return;
    }
    if let Some(path) = export_path(arg) {
        let id = lock(&app.state::<Shell>().documents).queue(path);
        show_main(app);
        let _ = app.emit_to(MAIN, "config-file", id);
    } else {
        push_links(app, [arg.to_owned()]);
    }
}

pub fn arguments(app: &AppHandle, args: &[String], again: bool) {
    let Some((_, tail)) = args.split_first() else {
        return;
    };
    if let [argument] = tail {
        open(app, argument);
    }
    if again && Launch::from_args(tail).reopens() {
        show_main(app);
    }
}

fn open_export(path: &Path) -> Result<(File, u64), &'static str> {
    if !local_export(path) || !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(INVALID);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT avoids following a link swapped in after the lookup.
        options.custom_flags(0x0020_0000);
    }
    let mut file = options.open(path).map_err(|_| FAILED)?;
    let metadata = file.metadata().map_err(|_| FAILED)?;
    if !metadata.is_file() || metadata.len() < 5 {
        return Err(INVALID);
    }
    if metadata.len() > LIMIT {
        return Err("Use Import file to open exports larger than 256 MB.");
    }
    let mut header = [0; 4];
    file.read_exact(&mut header).map_err(|_| FAILED)?;
    if &header != b"rc1." {
        return Err(INVALID);
    }
    file.rewind().map_err(|_| FAILED)?;
    Ok((file, metadata.len()))
}

#[tauri::command]
pub fn config_pending(shell: State<'_, Shell>) -> Option<u64> {
    lock(&shell.documents)
        .active()
        .and_then(|doc| matches!(doc.stage, Stage::Waiting(_)).then_some(doc.id))
}

#[tauri::command]
pub fn config_dismiss(shell: State<'_, Shell>, id: u64) {
    lock(&shell.documents).discard(id);
}

#[tauri::command]
pub async fn config_preview(app: AppHandle, id: u64) -> Result<Option<u64>, &'static str> {
    let prompt = Prompt::page(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let shell = app.state::<Shell>();
        let path = {
            let mut docs = lock(&shell.documents);
            let stage = docs.stage(id)?;
            let Stage::Waiting(path) = stage else {
                return Err(EXPIRED);
            };
            let path = path.clone();
            *stage = Stage::Busy;
            path
        };
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| {
                name.len() <= 96
                    && name
                        .chars()
                        .all(|c| c.is_alphanumeric() || " ._-".contains(c))
            })
            .unwrap_or("this .rchat file");
        let question = format!("Read {name} to preview its settings? You’ll choose what to apply.");
        if !prompt.ask(&app, &question, "Preview", "Cancel") {
            lock(&shell.documents).discard(id);
            return Ok(None);
        }
        // Reload, dismissal or a newer activation can revoke the grant during any blocking step.
        lock(&shell.documents).stage(id)?;
        let opened = open_export(&path);
        let mut docs = lock(&shell.documents);
        let stage = docs.stage(id)?;
        match opened {
            Ok((file, left)) => {
                *stage = Stage::Reading { file, left };
                Ok(Some(left))
            }
            Err(error) => {
                docs.discard(id);
                Err(error)
            }
        }
    })
    .await
    .map_err(|_| FAILED)?
}

#[tauri::command]
pub async fn config_chunk(app: AppHandle, id: u64) -> Result<Response, &'static str> {
    tauri::async_runtime::spawn_blocking(move || {
        let shell = app.state::<Shell>();
        let (mut file, left) = {
            let mut docs = lock(&shell.documents);
            let stage = docs.stage(id)?;
            if !matches!(stage, Stage::Reading { .. }) {
                return Err(EXPIRED);
            }
            let Stage::Reading { file, left } = std::mem::replace(stage, Stage::Busy) else {
                return Err(EXPIRED);
            };
            (file, left)
        };
        let mut chunk = vec![0; left.min(CHUNK) as usize];
        let read = file.read_exact(&mut chunk);
        let mut docs = lock(&shell.documents);
        let stage = docs.stage(id)?;
        if read.is_err() {
            docs.discard(id);
            return Err(FAILED);
        }
        let left = left - chunk.len() as u64;
        if left == 0 {
            docs.discard(id);
        } else {
            *stage = Stage::Reading { file, left };
        }
        Ok(Response::new(chunk))
    })
    .await
    .map_err(|_| FAILED)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_external_url_cannot_be_an_export() {
        for arg in [
            "./local.rchat",
            "rchat://example.com/file.rchat",
            "https://example.com/u.rchat",
            "file://elsewhere/a.rchat",
            "file:///a.rchat?download",
            "file:///a.rchat#section",
            "file:///a.json",
            "--hidden",
        ] {
            assert_eq!(export_path(arg), None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_local_absolute_paths_and_file_urls() {
        assert_eq!(
            export_path("file:///tmp/My%20settings.rchat"),
            Some("/tmp/My settings.rchat".into())
        );
        assert!(export_path("/tmp/Export.RCHAT").is_some());
        assert!(export_path("/tmp/../x.rchat").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn reject_device_paths_shares_and_alternate_streams() {
        for path in [
            r"\\server\share\config.rchat",
            r"\\?\C:\t.rchat",
            r"C:\a.txt:file.rchat",
        ] {
            assert!(export_path(path).is_none());
        }
        assert!(export_path(r"C:\User\backup.rchat").is_some());
    }

    #[test]
    fn stale_tokens_and_revoked_prompts_cannot_authorize_file_reads() {
        let mut docs = Documents::default();
        let old = docs.queue("old.rchat".into());
        let new = docs.queue("new.rchat".into());
        docs.discard(old);
        docs.revoke_read();
        assert!(docs.stage(old).is_err());
        *docs.stage(new).unwrap() = Stage::Busy;
        docs.revoke_read();
        assert!(docs.stage(new).is_err());
    }
}
