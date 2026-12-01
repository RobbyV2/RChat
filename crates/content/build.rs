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
    let mut spellings = BTreeMap::new();
    for emoji in full {
        spellings.insert(emoji.as_bytes().to_vec(), 0);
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
                let selectors = missing_selectors(&form, emoji);
                spellings.insert(form.into_bytes(), selectors as usize);
            }
        }
    }
    let trie =
        zerotrie::ZeroTriePerfectHash::try_from(&spellings).expect("emoji spellings fit the trie");
    std::fs::write(dir.join("emoji_spellings.trie"), trie.as_bytes())
}

// Each set bit adds a variation selector after that character of the accepted spelling.
fn missing_selectors(short: &str, full: &str) -> u32 {
    let mut input = short.chars().peekable();
    let mut count = 0u32;
    let mut mask = 0;
    for c in full.chars() {
        if input.next_if_eq(&c).is_some() {
            count += 1;
        } else {
            assert_eq!(c, '\u{fe0f}');
            mask |= 1u32
                .checked_shl(count - 1)
                .expect("emoji selector position");
        }
    }
    assert!(input.next().is_none());
    mask
}
