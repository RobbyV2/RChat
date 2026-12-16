//! The channel list's layout as hosted servers and P2P rooms both draw it: how category headers
//! and separators may look.

/// How a category header may look; anything else reads as `default`.
pub const CATEGORY_STYLES: [&str; 3] = ["default", "dots", "line"];
/// How a separator may look; anything else reads as `dots`.
pub const SEPARATOR_STYLES: [&str; 3] = ["dots", "line", "plain"];
/// The most characters a separator label takes.
pub const SEPARATOR_LABEL_MAX: usize = 100;
