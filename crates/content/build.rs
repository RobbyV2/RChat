use regex_syntax::{
    Parser,
    hir::{Class, HirKind},
};
use std::{
    env,
    fs::File,
    io::{BufWriter, Write},
    path::PathBuf,
};

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=build.rs");
    let word = Parser::new()
        .parse(r"[\p{L}\p{N}\p{M}_]")
        .expect("word class");
    let HirKind::Class(Class::Unicode(ranges)) = word.kind() else {
        unreachable!("one Unicode class")
    };
    let dir = PathBuf::from(env::var_os("OUT_DIR").expect("cargo output"));
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        emoji_spellings(&dir)?;
    }
    let mut out = BufWriter::new(File::create(dir.join("word_ranges.rs"))?);
    writeln!(out, "&[")?;
    for range in ranges.ranges() {
        writeln!(
            out,
            "({}, {}),",
            u32::from(range.start()),
            u32::from(range.end())
        )?;
    }
    writeln!(out, "]")?;
    out.flush()
}

// Polls need only recognized Unicode spellings and their fully qualified forms. Keep emoji
// names, shortcodes and version information out of the browser artifact.
fn emoji_spellings(dir: &std::path::Path) -> std::io::Result<()> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut full = BTreeSet::new();
    for base in emojis::iter() {
        full.insert(base.as_str());
        if let Some(tones) = base.skin_tones() {
            full.extend(tones.map(emojis::Emoji::as_str));
        }
    }
    let mut aliases = BTreeMap::new();
    for (index, &emoji) in full.iter().enumerate() {
        let mut forms = vec![String::new()];
        for c in emoji.chars() {
            if c == '\u{fe0f}' {
                let short = forms.clone();
                for form in &mut forms {
                    form.push(c);
                }
                forms.extend(short);
            } else {
                for form in &mut forms {
                    form.push(c);
                }
            }
        }
        for form in forms {
            if form != emoji && emojis::get(&form).is_some_and(|e| e.as_str() == emoji) {
                aliases.insert(form, u16::try_from(index).expect("emoji index"));
            }
        }
    }
    let mut file = BufWriter::new(File::create(dir.join("emoji_spellings.rs"))?);
    writeln!(
        file,
        "const FULL: &[&str] = &{:?};",
        full.into_iter().collect::<Vec<_>>()
    )?;
    writeln!(
        file,
        "const SHORT: &[(&str,u16)] = &{:?};",
        aliases.into_iter().collect::<Vec<_>>()
    )?;
    file.flush()
}
