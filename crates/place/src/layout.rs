//! The channel list's layout as hosted servers and P2P rooms both draw it: how category headers
//! and separators may look.

/// How a category header may look; anything else reads as `default`.
pub const CATEGORY_STYLES: [&str; 3] = ["default", "dots", "line"];
/// How a separator may look; anything else reads as `dots`.
pub const SEPARATOR_STYLES: [&str; 3] = ["dots", "line", "plain"];
/// The most characters a separator label takes.
pub const SEPARATOR_LABEL_MAX: usize = 100;

use serde::{Deserialize, Serialize};

/// How a category header is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum CategoryStyle {
    /// The name in small capitals.
    #[default]
    Default,
    /// The name exactly as written, followed by a dotted line.
    Dots,
    /// The name exactly as written, followed by a solid line.
    Line,
}

impl CategoryStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            CategoryStyle::Default => "default",
            CategoryStyle::Dots => "dots",
            CategoryStyle::Line => "line",
        }
    }

    /// The stored column; anything unknown reads as `default`.
    pub fn stored(value: &str) -> Self {
        match value {
            "dots" => CategoryStyle::Dots,
            "line" => CategoryStyle::Line,
            _ => CategoryStyle::Default,
        }
    }
}

/// How a separator line is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum SeparatorStyle {
    /// The label followed by a dotted line.
    #[default]
    Dots,
    /// The label followed by a solid line.
    Line,
    /// The label alone, without a line (a bare line when the label is empty).
    Plain,
}

impl SeparatorStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            SeparatorStyle::Dots => "dots",
            SeparatorStyle::Line => "line",
            SeparatorStyle::Plain => "plain",
        }
    }

    /// The stored column; anything unknown reads as `dots`.
    pub fn stored(value: &str) -> Self {
        match value {
            "line" => SeparatorStyle::Line,
            "plain" => SeparatorStyle::Plain,
            _ => SeparatorStyle::Dots,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum LabelError {
    TooLong,
    Control,
}

/// Check a trimmed label. An empty label draws a bare line.
pub fn validate_label(label: &str) -> Result<(), LabelError> {
    if label.chars().count() > SEPARATOR_LABEL_MAX {
        return Err(LabelError::TooLong);
    }
    if label.chars().any(char::is_control) {
        return Err(LabelError::Control);
    }
    Ok(())
}

/// Interleave a category's channels and separators. A separator follows the
/// given number of channels. At equal offsets, preserve the server's order.
pub fn merge<T>(channels: Vec<T>, separators: impl IntoIterator<Item = (i64, T)>) -> Vec<T> {
    let count = channels.len() as i64;
    let mut lines: Vec<_> = separators
        .into_iter()
        .map(|(at, line)| (at.clamp(0, count), line))
        .collect();
    lines.sort_by_key(|(at, _)| *at);
    let mut result = Vec::with_capacity(channels.len() + lines.len());
    let mut lines = lines.into_iter().peekable();
    for (i, channel) in channels.into_iter().enumerate() {
        while let Some((_, line)) = lines.next_if(|(at, _)| *at <= i as i64) {
            result.push(line);
        }
        result.push(channel);
    }
    result.extend(lines.map(|(_, line)| line));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn labels_allow_an_empty_line_and_measure_unicode_scalars() {
        assert_eq!(validate_label(""), Ok(()));
        assert_eq!(validate_label(&"🌿".repeat(100)), Ok(()));
        assert_eq!(validate_label(&"🌿".repeat(101)), Err(LabelError::TooLong));
        assert_eq!(validate_label("one\ntwo"), Err(LabelError::Control));
    }
    #[test]
    fn layout_preserves_the_order_of_adjacent_separators() {
        assert_eq!(
            merge(vec![1, 2], [(1, 3), (-1, 4), (1, 5), (99, 6)]),
            [4, 1, 3, 5, 2, 6]
        );
        assert_eq!(merge(vec![], [(8, 3), (0, 4)]), [3, 4]);
    }
}
