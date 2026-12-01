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
