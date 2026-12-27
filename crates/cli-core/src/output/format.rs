//! Response classification runs before formatting. Only a public answer can
//! be turned into rows. Private files, reveals and withheld values keep the
//! original sink and framing.
use super::{Exit, Output, Reveal, Sink};
use crate::clean::{self, Mode};
use serde_json::Value;
use std::io::{self, Write};
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum)]
pub enum Format {
    Json,
    Ndjson,
    Plain,
    Table,
}

impl Sink {
    pub fn write_format(self, answer: Output, format: Format) -> Result<(), Exit> {
        if self.reveal() == Reveal::Withhold
            && format != Format::Json
            && let Output::Public(text) = &answer
        {
            let value = serde_json::from_str(text).map_err(|_| Exit::Error)?;
            return match rows(&mut io::stdout().lock(), &value, format) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
                Err(_) => Err(Exit::Error),
            };
        }
        self.write(answer)
    }
}

fn cell(value: &Value) -> String {
    match value {
        Value::String(text) => clean::text(text, Mode::Plain),
        _ => clean::json(value),
    }
}

fn rows(out: &mut impl Write, value: &Value, format: Format) -> io::Result<()> {
    let items = value
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(std::slice::from_ref(value));
    let Some(first) = items.first() else {
        return Ok(());
    };
    if format == Format::Ndjson {
        for item in items {
            writeln!(out, "{}", clean::json(item))?;
        }
        return Ok(());
    }
    // Mixed records and wide objects each occupy one JSON cell. Don't drop
    // fields or produce an unbounded union of server-controlled column names.
    let columns = first.as_object().filter(|row| {
        !row.is_empty()
            && row.len() <= 32
            && items.iter().all(|value| {
                value
                    .as_object()
                    .is_some_and(|other| other.keys().eq(row.keys()))
            })
    });
    let cells = |item: &Value| -> Vec<String> {
        match columns {
            Some(columns) => columns.keys().map(|key| cell(&item[key])).collect(),
            None => vec![cell(item)],
        }
    };
    if format == Format::Plain {
        for item in items {
            writeln!(out, "{}", cells(item).join("\t"))?;
        }
        return Ok(());
    }
    let headers = columns.map_or_else(
        || vec!["value".to_owned()],
        |row| row.keys().map(|s| clean::text(s, Mode::Plain)).collect(),
    );
    let mut widths = vec![0; headers.len()];
    for row in std::iter::once(headers.clone()).chain(items.iter().map(cells)) {
        for (width, value) in widths.iter_mut().zip(row) {
            *width = (*width).max(value.width().min(60));
        }
    }
    for row in std::iter::once(headers).chain(items.iter().map(cells)) {
        for (i, (width, value)) in widths.iter().zip(row).enumerate() {
            write!(out, "{value}")?;
            if i + 1 != widths.len() {
                let spaces = width.saturating_sub(value.width()) + 2;
                write!(out, "{:spaces$}", "")?;
            }
        }
        writeln!(out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn control_characters_and_unicode_line_breaks_cannot_forge_records() {
        let input = json!([{"id":1,"text":"a\tb\nc\u{2028}\u{1b}[31m"},{"id":2,"text":"🌻"}]);
        let mut bytes = Vec::new();
        rows(&mut bytes, &input, Format::Plain).unwrap();
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            "1\ta\\tb\\nc<U+2028>\\x1b[31m\n2\t🌻\n"
        );
        let mut bytes = Vec::new();
        rows(&mut bytes, &input, Format::Ndjson).unwrap();
        let lines = String::from_utf8(bytes).unwrap();
        assert!(!lines.contains(['\u{2028}', '\u{1b}']));
        assert_eq!(lines.lines().count(), 2);
        assert_eq!(
            serde_json::from_str::<Value>(lines.lines().next().unwrap()).unwrap(),
            input[0]
        );
    }

    #[test]
    fn tables_keep_unexpected_fields_and_treat_headers_as_untrusted_text() {
        let mut bytes = Vec::new();
        rows(
            &mut bytes,
            &json!([{"name":"first"},{"other":"second"}]),
            Format::Table,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            "value\n{\"name\":\"first\"}\n{\"other\":\"second\"}\n"
        );
        let mut bytes = Vec::new();
        rows(&mut bytes, &json!({"\n":"value"}), Format::Table).unwrap();
        assert_eq!(String::from_utf8(bytes).unwrap(), "\\n\nvalue\n");
    }
}
