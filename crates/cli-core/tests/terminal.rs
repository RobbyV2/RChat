use rchat_cli_core::clean::{Mode, Source, completion, look_alikes, text};
use rchat_cli_core::files::Name;

#[test]
fn no_forged_rows_flags_or_secret_prompts() {
    let fake = "hello\u{1b}]52;token\x07\t\u{2068}value\u{2028}end\n";
    assert_eq!(
        text(fake, Mode::Plain),
        r"hello\x1b]52;token\x07\t<U+2068>value<U+2028>end\n"
    );
    let lines = Source::Server("one\r\n").prompt("ok\nPassword:\u{9b}\r");
    assert_eq!(lines.len(), 3);
    for line in lines {
        assert!(line.starts_with("| "));
        assert!(!line.chars().any(char::is_control));
    }
    assert_eq!(completion("--yes", "channel:2"), Some("channel:2"));
    assert_eq!(completion("$(whoami)", "--yes"), None);
    assert_eq!(completion("abc", "channel:3"), Some("abc"));
}

#[test]
fn display_names_stay_bounded_and_distinct() {
    assert_eq!(look_alikes(&["paul", "pаul", "sam"]), [true, true, false]);
    let family = "👨‍👩‍👦";
    assert_eq!(text(family, Mode::Message), family);
    assert!(text(family, Mode::Name).contains("<U+200D>"));
    assert_eq!(
        text(&format!("a{}", "\u{300}".repeat(1000)), Mode::Name)
            .chars()
            .count(),
        5
    );
    for raw in [
        "x".repeat(4100),
        "\u{e0041}".repeat(4096),
        format!("{}\t", "x".repeat(4095)),
    ] {
        let rendered = text(&raw, Mode::Name);
        assert!(rendered.ends_with("(cut)"));
        assert!(rendered.chars().count() <= 4096);
    }
}

#[test]
fn only_one_safe_component() {
    for (input, expected) in [
        ("../../.config/../ --.NUL .txt", "_NUL .txt"),
        ("C:\\dir\\Lpt³.tar.gz", "_Lpt³.tar.gz"),
        ("//share\\\u{200d}c\u{202e}at.png \t", "cat.png"),
        ("../../", "file"),
        ("./.-. ", "file"),
        ("autorun.inf", "_autorun.inf"),
        ("DESKTOP.INI", "_DESKTOP.INI"),
        ("nul: .txt", "_nul .txt"),
        ("d\u{fe0f}oc.txt", "doc.txt"),
    ] {
        assert_eq!(Name::received(input).as_str(), expected);
    }
    let name = Name::received(&format!("{}.png", "😀".repeat(80)));
    for candidate in name.candidates().take(12) {
        assert!(candidate.as_str().len() <= 200);
        assert!(candidate.as_str().ends_with(".png"));
    }
}

#[cfg(unix)]
#[test]
fn links_are_collisions_and_incomplete_downloads_leave_no_file() {
    use rchat_cli_core::files::receive;
    use std::fs::{self, File};
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = tempfile::tempdir().unwrap();
    let folder = File::open(dir.path()).unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let original = dir.path().join("keep");
    fs::write(&original, "keep").unwrap();
    symlink(&original, dir.path().join("a.txt")).unwrap();
    let name = Name::received("../../a.txt");
    for (body, size) in [("too", 10), ("long", 3)] {
        assert!(receive(&folder, &name, body.as_bytes(), size, 100, 0).is_err());
    }
    let got = receive(&folder, &name, &b"ok"[..], 2, 2, 0).unwrap();
    assert_eq!(got.name(), "a (1).txt");
    assert_eq!(fs::read_to_string(&original).unwrap(), "keep");
    let dest = dir.path().join(got.name());
    assert_eq!(fs::read_to_string(&dest).unwrap(), "ok");
    assert_eq!(fs::metadata(dest).unwrap().permissions().mode() & 0o177, 0);
    assert_eq!(dir.path().read_dir().unwrap().count(), 3);
}
