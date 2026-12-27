//! Validate references and bound the view tree before it reaches a renderer.
use super::{ApiError, Result, Scope, entries, named};
use serde_json::Value;
use std::collections::HashSet;

pub(super) fn asset(s: &str) -> bool {
    s.strip_prefix("assets/").is_some_and(|path| {
        path.len() <= 200
            && path.split('/').all(|part| {
                !matches!(part, "" | "." | "..")
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            })
    })
}

fn route(s: &str) -> bool {
    s == "/"
        || s.strip_prefix('/').is_some_and(|path| {
            path.split('/').all(|p| match p.strip_prefix(':') {
                Some(param) => {
                    !param.is_empty() && param.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                }
                None => {
                    !p.is_empty()
                        && p.bytes().all(|b| {
                            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-')
                        })
                }
            })
        })
}

fn invalid() -> ApiError {
    ApiError::invalid("Invalid or unsupported app view.", "pages")
}

pub(super) fn validate(def: &Value) -> Result<()> {
    let mut pages = Pages {
        def,
        dialogs: HashSet::new(),
        opens: Vec::new(),
        nodes: 0,
    };
    let mut routes = HashSet::new();
    for page in entries(def, "pages", 64)? {
        let path = page["route"].as_str().ok_or_else(invalid)?;
        if !route(path)
            || !routes.insert(path)
            || !page["title"].as_str().is_some_and(|s| !s.trim().is_empty())
        {
            return Err(ApiError::invalid(
                "Use a unique route and a page title.",
                "pages",
            ));
        }
        let view = &page["view"];
        if serde_json::to_string(view)
            .map_err(ApiError::internal)?
            .chars()
            .count()
            > 100_000
        {
            return Err(ApiError::invalid(
                "A page can have at most 100000 characters.",
                "pages",
            ));
        }
        pages.nodes = 0;
        pages.walk(view, None, 1)?;
    }
    if pages.opens.iter().any(|name| !pages.dialogs.contains(name)) {
        return Err(ApiError::invalid("Unknown dialog.", "pages"));
    }
    Ok(())
}

struct Pages<'a> {
    def: &'a Value,
    dialogs: HashSet<&'a str>,
    opens: Vec<&'a str>,
    nodes: usize,
}

impl<'a> Pages<'a> {
    fn walk(&mut self, node: &'a Value, parent: Option<&'a Value>, depth: usize) -> Result<()> {
        self.nodes += 1;
        if self.nodes > 2000 || depth > 32 {
            return Err(ApiError::invalid(
                "Use at most 2000 components and 32 levels per page.",
                "pages",
            ));
        }
        let c = node["c"].as_str().ok_or_else(invalid)?;
        match c {
            "plugin" if super::plugin::surface(node, self.def) => (),
            "dialog" => {
                let name = node["name"].as_str().ok_or_else(invalid)?;
                if name.is_empty() || !self.dialogs.insert(name) {
                    return Err(invalid());
                }
            }
            // File bindings are disabled along with file fields.
            "image" => {
                if !node["src"].as_str().is_some_and(asset) || node.get("bind").is_some() {
                    return Err(ApiError::invalid("Use an image in assets/.", "pages"));
                }
            }
            "stack" | "row" | "section" | "tabs" | "card" | "split" | "toolbar" | "scope"
            | "banner" | "empty" | "text" | "markdown" | "value" | "icon" | "badge" | "stat"
            | "progress" | "avatars" | "member" | "code" | "timer" | "list" | "table" | "tree"
            | "board" | "calendar" | "gallery" | "chart" | "sheet" | "form" | "input"
            | "button" | "search" | "doc" | "slides" | "scene" | "vote" | "poll" | "presence" => (),
            _ => return Err(invalid()),
        }
        if node.get("src").is_some() && c != "image" {
            return Err(invalid());
        }
        let query = node["bind"]
            .get("query")
            .map(|q| {
                q.as_str()
                    .and_then(|name| named(&self.def["queries"], name))
                    .ok_or_else(invalid)
            })
            .transpose()?;
        let coll = match node
            .get("collection")
            .or_else(|| query.map(|q| &q["collection"]))
        {
            Some(name) => Some(
                named(&self.def["collections"], name.as_str().ok_or_else(invalid)?)
                    .ok_or_else(invalid)?,
            ),
            None => parent,
        };
        if let Some(when) = node.get("when") {
            Scope::schema(self.def, coll.unwrap_or(&Value::Null)).test(when, "pages.when")?;
        }
        if let Some(coll) = coll {
            let check = |v: &Value| {
                let key = v.as_str().ok_or_else(invalid)?;
                if named(&coll["fields"], key).is_none()
                    && !matches!(key, "id" | "author" | "created" | "updated" | "version")
                {
                    return Err(ApiError::invalid("Unknown field in view.", "pages"));
                }
                Ok(())
            };
            if let Some(field) = node["bind"].get("field") {
                check(field)?;
            }
            for key in ["column_field", "start", "end", "x"] {
                if let Some(field) = node.get(key) {
                    check(field)?;
                }
            }
            for column in entries(node, "columns", 128)? {
                check(&column["field"])?;
            }
            for key in ["y", "fields"] {
                for field in entries(node, key, 128)? {
                    check(field)?;
                }
            }
        }
        if !entries(node, "menu", 128)?.is_empty() {
            return Err(invalid());
        }
        for key in ["on", "on_done", "on_row"] {
            if let Some(event) = node.get(key) {
                if event.get("action").is_some() {
                    return Err(invalid());
                }
                match event["op"].as_str() {
                    Some("open") => self
                        .opens
                        .push(event["dialog"].as_str().ok_or_else(invalid)?),
                    Some("navigate" | "close" | "create" | "update" | "delete") => (),
                    _ => return Err(invalid()),
                }
            }
        }
        if matches!(
            c,
            "stack" | "row" | "section" | "card" | "toolbar" | "dialog" | "scope"
        ) && !node["children"].is_array()
        {
            return Err(invalid());
        }
        for child in entries(node, "children", 2000)? {
            self.walk(child, coll, depth + 1)?;
        }
        if c == "tabs" && !node["tabs"].is_array() {
            return Err(invalid());
        }
        for tab in entries(node, "tabs", 2000)? {
            self.walk(&tab["view"], coll, depth + 1)?;
        }
        if c == "split" {
            self.walk(&node["a"], coll, depth + 1)?;
            self.walk(&node["b"], coll, depth + 1)?;
        }
        for key in ["item", "empty"] {
            if let Some(child) = node.get(key) {
                self.walk(child, coll, depth + 1)?;
            }
        }
        Ok(())
    }
}
