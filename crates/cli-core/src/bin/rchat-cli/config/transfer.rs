//! The portable rc1 document is shared with the web app. Only preferences
//! with the same meaning on this client are carried across the boundary.
use super::{Exit, LocalBook, Preferences, Result};
use crate::{Client, Origin, api, input, interactive, qr, requests};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use rchat_cli_core::output::Sink;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const TEXT_MAX: usize = 2 * 1024 * 1024;
const JSON_MAX: usize = 4 * 1024 * 1024;

#[derive(clap::Args)]
pub(crate) struct Export {
    /// Print a portable rc1 string with theme and streamer mode.
    #[arg(long,conflicts_with_all=["file","link","qr"])]
    string: bool,
    /// Write a portable .rchat file with theme and streamer mode.
    #[arg(long,conflicts_with_all=["link","qr"])]
    file: Option<PathBuf>,
    /// Create a one-hour link on the selected account's instance after confirmation.
    #[arg(long)]
    link: bool,
    /// Display the portable string or --link as a QR code.
    #[arg(long)]
    qr: bool,
}

#[derive(clap::Args)]
pub(crate) struct Import {
    /// A portable rc1 string or a share link from the explicitly selected instance.
    #[arg(conflicts_with_all=["file","qr_image"])]
    source: Option<String>,
    /// Read a portable .rchat file containing preferences only.
    #[arg(long, conflicts_with = "qr_image")]
    file: Option<PathBuf>,
    /// Read a portable config or share link from a local image.
    #[arg(long)]
    qr_image: Option<PathBuf>,
}

fn portable(prefs: &Preferences) -> Result<String> {
    let mut data = json!({"v":1,"streamer":prefs.get("tui.streamer")?=="true"});
    let theme = prefs.get("tui.theme")?;
    if theme != "auto" {
        data["theme"] = theme.into();
    }
    let mut zip = DeflateEncoder::new(Vec::new(), Compression::fast());
    serde_json::to_writer(&mut zip, &data).map_err(|_| Exit::Error)?;
    let bytes = zip.finish().map_err(|_| Exit::Error)?;
    Ok(format!("rc1.{}", URL_SAFE_NO_PAD.encode(bytes)))
}

fn unpack(text: &str) -> Result<String> {
    if text.len() > TEXT_MAX {
        return Err(Exit::Limit);
    }
    let raw = text.trim().strip_prefix("rc1.").ok_or(Exit::Usage)?;
    let compressed = Zeroizing::new(URL_SAFE_NO_PAD.decode(raw).map_err(|_| Exit::Usage)?);
    let mut decoder = DeflateDecoder::new(compressed.as_slice());
    let mut bytes = Zeroizing::new(Vec::new());
    decoder
        .by_ref()
        .take(JSON_MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Exit::Usage)?;
    if bytes.len() > JSON_MAX || decoder.total_in() != compressed.len() as u64 {
        return Err(Exit::Limit);
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| Exit::Usage)?;
    if value["v"] != 1 {
        return Err(Exit::Disabled);
    }
    let mut changes = String::new();
    if let Some(theme) = value.get("theme") {
        changes.push_str(match theme.as_str() {
            Some("dark" | "black") => "tui.theme = \"dark\"\n",
            Some("light") => "tui.theme = \"light\"\n",
            _ => return Err(Exit::Usage),
        });
    }
    if let Some(streamer) = value.get("streamer") {
        changes.push_str(if streamer.as_bool().ok_or(Exit::Usage)? {
            "tui.streamer = true\n"
        } else {
            "tui.streamer = false\n"
        });
    }
    if changes.is_empty() {
        return Err(Exit::Disabled);
    }
    Ok(changes)
}

fn valid_id(id: &str) -> bool {
    id.len() == 12 && id.bytes().all(|c| c.is_ascii_alphanumeric())
}

fn link_id<'a>(text: &'a str, site: &Origin) -> Result<&'a str> {
    let suffix = text
        .strip_prefix(site.as_str())
        .and_then(|s| s.strip_prefix("/config/"))
        .ok_or(Exit::Refused)?;
    let id = suffix.strip_suffix('/').unwrap_or(suffix);
    valid_id(id).then_some(id).ok_or(Exit::Usage)
}

fn confirm(prompt: &str) -> Result<()> {
    if !interactive() || !input(prompt)?.eq_ignore_ascii_case("y") {
        return Err(Exit::Cancelled);
    }
    Ok(())
}

impl Export {
    pub(super) async fn run(
        self,
        root: &Path,
        instance: Option<&str>,
        account: Option<&str>,
        guest: bool,
    ) -> Result<()> {
        let prefs = Preferences::load(root)?;
        if !self.qr && !self.link && !self.string && self.file.is_none() {
            return std::io::stdout()
                .lock()
                .write_all(prefs.export()?.as_bytes())
                .map_err(|_| Exit::Error);
        }
        let mut text = portable(&prefs)?;
        if let Some(path) = self.file {
            return Sink::new(false, Some(&path))?.write_bytes(text.as_bytes());
        }
        if self.link {
            if guest
                || !interactive()
                || std::env::var_os("RCHAT_TOKEN").is_some()
                || std::env::var_os("RCHAT_TOKEN_FILE").is_some()
            {
                return Err(Exit::Refused);
            }
            let book = LocalBook::open(root)?;
            let local = requests::local_account(&book, instance, account, true, None)?;
            let client = crate::restored(&book, &local).await?;
            drop(book);
            confirm(&format!(
                "Share theme and streamer mode on {} for one hour with anyone who has the link? [y/N]",
                client.origin()
            ))?;
            let share = client
                .api()
                .create_share(&api::NewConfigShare {
                    blob: text,
                    expires_in: 3600,
                })
                .send()
                .await
                .map_err(requests::failure)?
                .value;
            if !valid_id(&share.id) {
                return Err(Exit::Refused);
            }
            text = format!("{}/config/{}/", client.origin(), share.id);
        }
        if self.qr {
            return qr::display(text);
        }
        println!("{text}");
        Ok(())
    }
}

impl Import {
    pub(super) fn is_stdin(&self) -> bool {
        self.source.is_none() && self.file.is_none() && self.qr_image.is_none()
    }

    pub(super) async fn run(self, root: &Path, instance: Option<&str>) -> Result<()> {
        let mut text = if let Some(path) = self.qr_image {
            qr::read(&path)?
        } else if let Some(path) = self.file {
            let bytes = rchat_cli_core::files::read_regular(&path, TEXT_MAX as u64)?;
            Zeroizing::new(
                std::str::from_utf8(&bytes)
                    .map_err(|_| Exit::Usage)?
                    .to_owned(),
            )
        } else {
            Zeroizing::new(self.source.ok_or(Exit::Usage)?)
        };
        if !text.trim_start().starts_with("rc1.") {
            let site = instance.and_then(Origin::parse).ok_or_else(|| {
                eprintln!("Use --instance HOST for a share link from that instance.");
                Exit::Usage
            })?;
            let id = link_id(text.trim(), &site)?;
            confirm(&format!(
                "Fetch the shared preferences from {}? [y/N]",
                site.as_str()
            ))?;
            let client = Client::builder(site.as_str())
                .build()
                .map_err(requests::failure)?;
            let share = client
                .api()
                .get_share(id)
                .send()
                .await
                .map_err(requests::failure)?
                .value;
            text = Zeroizing::new(share.blob);
        }
        let settings = unpack(&text).inspect_err(|_| {
            eprintln!("Choose a version 1 config with a theme or streamer setting.")
        })?;
        eprintln!(
            "Only these preferences will be applied. Other app sections are skipped.\n{settings}"
        );
        confirm("Apply the displayed preferences? [y/N]")?;
        LocalBook::open(root)?.import_preferences(settings.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_and_import_only_the_two_portable_settings() {
        let temp = tempfile::tempdir().unwrap();
        let book = LocalBook::open(temp.path()).unwrap();
        book.set_preference("tui.theme", Some("light")).unwrap();
        book.set_preference("tui.streamer", Some("true")).unwrap();
        book.set_preference("sso.port", Some("8765")).unwrap();
        let text = portable(&book.preferences().unwrap()).unwrap();
        let settings = unpack(&text).unwrap();
        assert_eq!(settings, "tui.theme = \"light\"\ntui.streamer = true\n");
        assert!(unpack("rc1.invalid").is_err());
    }
    #[test]
    fn an_image_or_pasted_link_cannot_choose_another_origin() {
        let site = Origin::parse("chat.example").unwrap();
        assert_eq!(
            link_id("https://chat.example/config/ABC012xyz456/", &site),
            Ok("ABC012xyz456")
        );
        for other in [
            "https://chat.example.attacker/config/ABC012xyz456",
            "https://chat.example/config/../../accounts",
            "https://chat.example/config/ABC012xyz456?x",
        ] {
            assert!(link_id(other, &site).is_err());
        }
    }
}
