//! Mark the static client as belonging to the instance serving this copy.
pub const HOSTED: &str = r#"<meta name="rchat-hosted" content="1">"#;

pub fn mark(html: &str, marker: &str) -> Option<String> {
    let start = html.find("<head>")? + "<head>".len();
    let (prefix, rest) = html.split_at(start);
    if rest.starts_with(marker) {
        return Some(html.to_owned());
    }
    Some([prefix, marker, rest].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_hosted_marker_goes_first() {
        let page = "<html><head><title>RChat</title></head></html>";
        let marked = mark(page, HOSTED).unwrap();
        assert_eq!(
            marked,
            format!("<html><head>{HOSTED}<title>RChat</title></head></html>")
        );
        assert_eq!(mark(&marked, HOSTED), Some(marked));
        assert_eq!(mark("no head", HOSTED), None);
    }
}
