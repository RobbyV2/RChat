pub use rchat_content::spoilers::*;

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "../web/app/lib/__tests__/fixtures/spoilers.json";

    fn fixture() -> serde_json::Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
        serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("json")
    }

    #[test]
    fn reads_spoilers_like_the_client() {
        let doc = fixture();
        let cases = doc["spoilers"].as_array().expect("spoilers");
        assert!(cases.len() > 20);
        for case in cases {
            let text = case["text"].as_str().expect("text");
            let cut = case["cut"].as_bool().unwrap_or(false);
            let want: Vec<(String, bool)> = case["parts"]
                .as_array()
                .expect("parts")
                .iter()
                .map(|p| {
                    (
                        p[0].as_str().expect("part").to_string(),
                        p[1].as_bool().expect("flag"),
                    )
                })
                .collect();
            let got: Vec<(String, bool)> = parts(text, cut)
                .into_iter()
                .map(|(t, s)| (t.to_string(), s))
                .collect();
            assert_eq!(got, want, "{text:?}");
        }
    }

    #[test]
    fn previews_skip_spoilered_links() {
        let doc = fixture();
        let cases = doc["links"].as_array().expect("links");
        assert!(cases.len() > 10);
        for case in cases {
            let text = case["text"].as_str().expect("text");
            let want: Vec<&str> = case["urls"]
                .as_array()
                .expect("urls")
                .iter()
                .map(|u| u.as_str().expect("url"))
                .collect();
            assert_eq!(crate::api::embeds::extract_urls(text), want, "{text:?}");
        }
    }

    #[test]
    fn marked_keeps_literal_pipes() {
        assert_eq!(marked("a ||b|| \\|| c"), "a \u{E000}b\u{E001} \\|| c");
        assert_eq!(marked("`||` ||x"), "`||` ||x");
    }

    #[test]
    fn typed_marker_characters_mark_nothing() {
        assert_eq!(
            marked("||secret\u{E001} more secret||"),
            "\u{E000}secret\u{FFFD} more secret\u{E001}"
        );
        assert_eq!(marked("a \u{E000}b\u{E001} c"), "a \u{FFFD}b\u{FFFD} c");
    }
}
