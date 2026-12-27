//! A workspace may request an existing plugin service. An identifier and
//! version range are descriptive; they never authorize a download or grant.
use super::{ApiError, Result};
use serde_json::Value;

fn valid_number(text: &str) -> bool {
    !text.is_empty()
        && (text.len() == 1 || !text.starts_with('0'))
        && text.bytes().all(|b| b.is_ascii_digit())
        && text
            .parse::<u64>()
            .is_ok_and(|n| n <= 9_007_199_254_740_991)
}

fn components(text: &str, numeric: bool) -> bool {
    text.split('.').all(|part| {
        !part.is_empty()
            && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            && (!numeric
                || part.len() == 1
                || !part.starts_with('0')
                || !part.bytes().all(|c| c.is_ascii_digit()))
    })
}

fn valid_range(text: &str) -> bool {
    if text.len() > 256 || text.trim().is_empty() {
        return false;
    }
    if let Some(family) = text.trim().strip_suffix(".x") {
        return family.split('.').count() <= 2 && family.split('.').all(valid_number);
    }
    text.split(',').all(|part| {
        let part = part.trim();
        let part = [">=", "<=", ">", "<", "=", "~", "^"]
            .iter()
            .find_map(|op| part.strip_prefix(*op))
            .unwrap_or(part)
            .trim_start();
        if part.len() > 128 {
            return false;
        }
        let core = if let Some((version, build)) = part.split_once('+') {
            if !components(build, false) {
                return false;
            }
            version
        } else {
            part
        };
        let core = if let Some((version, pre)) = core.split_once('-') {
            if !components(pre, true) {
                return false;
            }
            version
        } else {
            core
        };
        core.split('.').count() == 3 && core.split('.').all(valid_number)
    })
}

pub(super) fn validate(def: &Value) -> Result<()> {
    let Some(requirement) = def.get("requires") else {
        return Ok(());
    };
    let invalid = || {
        ApiError::invalid(
            "Check the plugin id, version range and reason.",
            "requires.plugin",
        )
    };
    let map = requirement.as_object().ok_or_else(invalid)?;
    if map
        .keys()
        .any(|k| !matches!(k.as_str(), "plugin" | "capabilities"))
        || requirement
            .get("capabilities")
            .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
    {
        return Err(invalid());
    }
    let Some(plugin) = requirement.get("plugin") else {
        return Ok(());
    };
    if plugin.as_object().is_none_or(|obj| {
        obj.keys().any(|k| {
            !matches!(
                k.as_str(),
                "id" | "version" | "reason" | "repo" | "optional"
            )
        })
    }) || !plugin["id"].as_str().is_some_and(|id| {
        (2..=40).contains(&id.len())
            && !matches!(id, "constructor" | "prototype")
            && id.starts_with(|c: char| c.is_ascii_lowercase())
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    }) || !plugin["version"].as_str().is_some_and(valid_range)
        || !plugin["reason"].as_str().is_some_and(|s| {
            !s.trim().is_empty() && s.chars().count() <= 512 && !s.chars().any(char::is_control)
        })
        || plugin.get("optional").is_some_and(|v| !v.is_boolean())
        || plugin.get("repo").is_some_and(|v| {
            !v.as_str()
                .is_some_and(|s| s.len() <= 2048 && !s.chars().any(char::is_control))
        })
    {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn surface(node: &Value, def: &Value) -> bool {
    def["requires"].get("plugin").is_some()
        && node.as_object().is_some_and(|o| {
            o.keys()
                .all(|k| matches!(k.as_str(), "c" | "surface" | "label"))
        })
        && node["surface"].as_str().is_some_and(|s| {
            (1..=64).contains(&s.len())
                && !matches!(s, "constructor" | "prototype")
                && s.starts_with(|c: char| c.is_ascii_lowercase())
                && s.bytes().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-')
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn plugin_surface_is_a_local_service_and_cannot_select_a_remote_script() {
        let def = json!({"requires":{"plugin":{"id":"math-sheet","version":">=1.4.0, <2.0.0","reason":"Draw the grid."}}});
        assert!(validate(&def).is_ok());
        let service = json!({"c":"plugin","surface":"grid.view"});
        assert!(surface(&service, &def));
        assert!(!surface(&service, &Value::Null));
        assert!(!surface(
            &json!({"c":"plugin","surface":"constructor"}),
            &def
        ));
        assert!(!surface(
            &json!({"c":"plugin","surface":"grid.view","url":"https://site.invalid/"}),
            &def
        ));
        for text in ["1.x", "2.1.x", "^1.2.3", "~1.2.3-dev.4", "1.2.3+local"] {
            assert!(valid_range(text));
        }
        for text in ["01.x", "1.2.x.x", "<=2", ">=1.2.3,", ">=2.0.0-01"] {
            assert!(!valid_range(text));
        }
    }
}
