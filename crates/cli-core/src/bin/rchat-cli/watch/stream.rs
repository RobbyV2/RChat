//! Store only the last public value. Filtering just the patch could leak a
//! secret by moving its field name into a JSON Pointer, or reveal an echo.
use super::{Exit, Result, Topic, Watch, catalog};
use rchat_cli_core::{
    command::{Operation, Request},
    output,
};
use serde_json::{Value, json};

pub(super) struct Output {
    topic: Topic,
    guard: Operation,
    previous: Option<Value>,
}

impl Output {
    pub(super) fn new(watch: &Watch) -> Result<Self> {
        let entry = catalog::entry(false, watch.operation()?).ok_or(Exit::Error)?;
        Ok(Self {
            topic: watch.args.topic,
            guard: entry.guard()?,
            previous: None,
        })
    }

    pub(super) fn publish(
        &mut self,
        value: Value,
        emit: &mut impl FnMut(&Value) -> Result<bool>,
    ) -> Result<bool> {
        let authorized = self
            .guard
            .authorize(&Request::default())
            .map_err(|stop| stop.exit())?;
        let bytes = serde_json::to_vec(&value).map_err(|_| Exit::Error)?;
        let shown = authorized.render(bytes).map_err(|stop| stop.exit())?;
        let value = match shown {
            output::Output::Public(_) => value,
            output::Output::Withheld => json!({"value":null,"withheld":true}),
            _ => return Err(Exit::Refused),
        };
        let record = match &self.previous {
            None => json!({"topic":self.topic, "type":"snapshot", "value":value}),
            Some(previous) if previous == &value => return Ok(true),
            Some(previous) => {
                json!({"topic":self.topic, "type":"patch", "patch":patch(previous, &value)})
            }
        };
        if !emit(&record)? {
            return Ok(false);
        }
        self.previous = Some(value);
        Ok(true)
    }
}

// RFC 6902, relative to the topic value. Keep the usual append, edit and
// sliding conversation window small. Replace other changed lists atomically.
fn patch(old: &Value, new: &Value) -> Vec<Value> {
    match (old, new) {
        (Value::Object(a), Value::Object(b)) => {
            let path = |key: &str| format!("/{}", key.replace('~', "~0").replace('/', "~1"));
            let mut ops = Vec::new();
            for key in a.keys().filter(|key| !b.contains_key(*key)) {
                ops.push(json!({"op":"remove", "path":path(key)}));
            }
            for (key, value) in b {
                if a.get(key) != Some(value) {
                    ops.push(json!({"op":"add", "path":path(key), "value":value}));
                }
            }
            ops
        }
        (Value::Array(a), Value::Array(b)) if b.starts_with(a) => b[a.len()..]
            .iter()
            .map(|v| json!({"op":"add", "path":"/-", "value":v}))
            .collect(),
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() && !a.is_empty() => {
            if a[1..] == b[..b.len() - 1] && a.len() > 1 {
                return vec![
                    json!({"op":"remove", "path":"/0"}),
                    json!({"op":"add", "path":"/-", "value":b.last()}),
                ];
            }
            a.iter()
                .zip(b)
                .enumerate()
                .filter(|(_, (before, after))| before != after)
                .map(|(i, (_, v))| json!({"op":"replace", "path":format!("/{i}"), "value":v}))
                .collect()
        }
        _ => vec![json!({"op":"replace", "path":"", "value":new})],
    }
}
