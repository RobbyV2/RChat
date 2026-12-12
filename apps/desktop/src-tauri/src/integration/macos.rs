use super::{CHOOSE, Login, entry::Entry};
use rchat_desktop_core::launch::AUTOSTART;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct Agent {
    label: String,
    associated_bundle_identifiers: Vec<String>,
    program_arguments: Vec<String>,
    run_at_load: bool,
}

pub(super) fn login(app: &AppHandle) -> Result<Login, &'static str> {
    let path = std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .map_err(|_| CHOOSE)?;
    let exec = path.to_str().ok_or(CHOOSE)?;
    if super::installation::bundle_for(&path).is_none() {
        return Err("Move the app to Applications before enabling Start on login.");
    }
    let target = app
        .path()
        .home_dir()
        .map_err(|_| CHOOSE)?
        .join("Library/LaunchAgents/RChat.plist");
    let agent = Agent {
        label: "RChat".into(),
        associated_bundle_identifiers: vec![app.config().identifier.clone()],
        program_arguments: vec![exec.into(), AUTOSTART.into()],
        run_at_load: true,
    };
    let mut content = Vec::new();
    plist::to_writer_xml(&mut content, &agent).map_err(|_| CHOOSE)?;
    Login::file(
        Entry {
            path: target,
            content,
        },
        |bytes| {
            plist::from_bytes::<Agent>(bytes).is_ok_and(|old| {
                old.label == agent.label
                    && old.run_at_load
                    && old.associated_bundle_identifiers.is_empty()
                    && old.program_arguments == [exec, "--hidden"]
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_with_xml_characters_remain_one_launch_argument() {
        let program = "/Users/A & B/Applications/RChat.app/Contents/MacOS/rchat";
        let agent = Agent {
            label: "RChat".into(),
            associated_bundle_identifiers: vec!["io.github.robbyv2.rchat".into()],
            program_arguments: vec![program.into(), AUTOSTART.into()],
            run_at_load: true,
        };
        let mut encoded = Vec::new();
        plist::to_writer_xml(&mut encoded, &agent).unwrap();
        let parsed: Agent = plist::from_bytes(&encoded).unwrap();
        assert_eq!(parsed.program_arguments, [program, AUTOSTART]);
        assert!(parsed.run_at_load);
    }
}
