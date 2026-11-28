/// Whether `color` is a color a server shows: `#` and six hex digits.
pub fn valid(color: &str) -> bool {
    color.len() == 7 && color.starts_with('#') && color[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// `color` as a server keeps it: lowercase, or `None` when it is not a valid color.
pub fn clean(color: &str) -> Option<String> {
    valid(color).then(|| color.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::{clean, valid};

    const CASES: &str = include_str!("../../../assets/color_cases.json");

    #[test]
    fn the_cases_hold() {
        let cases: serde_json::Value = serde_json::from_str(CASES).expect("cases");
        let cases = cases.as_array().expect("a list");
        assert!(cases.len() >= 8);
        for case in cases {
            let given = case["in"].as_str().expect("in");
            let want = case["out"].as_str().map(str::to_string);
            assert_eq!(clean(given), want, "{given}");
            assert_eq!(valid(given), want.is_some(), "{given}");
        }
    }
}
