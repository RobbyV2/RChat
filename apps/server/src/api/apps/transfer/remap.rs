//! Source ids are client ids, never destination primary keys. Only a declared
//! ref may refer to a source row. Other strings and document content stay intact.

use super::{ApiError, AppImportRow, Value, records::Write};
use crate::api::access::not_found;
use std::collections::{BTreeSet, HashMap};

type Sources = HashMap<String, (usize, String)>;

fn reference(
    value: &mut Value,
    sources: &Sources,
    dependencies: &mut BTreeSet<usize>,
) -> Result<(), ApiError> {
    let invalid = || ApiError::invalid("Invalid import reference.", "rows");
    let (cid, specified) = match &*value {
        Value::String(id) => match id.strip_prefix("cid:") {
            Some(path) => {
                let (collection, cid) = path.split_once(':').ok_or_else(invalid)?;
                (cid, Some(collection))
            }
            None => (id.as_str(), None),
        },
        Value::Object(obj) => {
            if obj
                .keys()
                .any(|key| !matches!(key.as_str(), "cid" | "coll"))
            {
                return Err(invalid());
            }
            let cid = obj.get("cid").and_then(Value::as_str).ok_or_else(invalid)?;
            let coll = obj
                .get("coll")
                .map(|v| v.as_str().ok_or_else(invalid))
                .transpose()?;
            (cid, coll)
        }
        _ => return Ok(()),
    };
    let Some((target, collection)) = sources.get(cid) else {
        // An existing destination record must still pass the normal visibility
        // and target collection checks in records::write.
        return Ok(());
    };
    if specified.is_some_and(|name| name != collection) {
        return Err(invalid());
    }
    dependencies.insert(*target);
    *value = Value::String(format!("cid:{collection}:{cid}"));
    Ok(())
}

fn field(
    schema: &Value,
    values: &mut Value,
    sources: &Sources,
    dependencies: &mut BTreeSet<usize>,
) -> Result<(), ApiError> {
    match schema["type"].as_str() {
        Some("ref") => reference(values, sources, dependencies)?,
        Some("list") => {
            for item in values.as_array_mut().into_iter().flatten() {
                field(&schema["of"], item, sources, dependencies)?;
            }
        }
        Some("object") => fields(schema, values, sources, dependencies)?,
        _ => {}
    }
    Ok(())
}

fn fields(
    schema: &Value,
    values: &mut Value,
    sources: &Sources,
    dependencies: &mut BTreeSet<usize>,
) -> Result<(), ApiError> {
    for item in schema["fields"].as_array().into_iter().flatten() {
        if let Some(name) = item["name"].as_str()
            && let Some(value) = values.get_mut(name)
        {
            field(item, value, sources, dependencies)?;
        }
    }
    Ok(())
}

pub(super) fn writes(def: &Value, rows: Vec<AppImportRow>) -> Result<Vec<Write>, ApiError> {
    let mut sources = Sources::new();
    let mut schemas = Vec::with_capacity(rows.len());
    // A forward reference can repeat its target's name many times. Resolve
    // every collection against the bounded definition before expanding any.
    for (i, row) in rows.iter().enumerate() {
        let coll = def["collections"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|coll| coll["name"] == row.collection)
            .ok_or_else(not_found)?;
        schemas.push(coll);
        if let Some(cid) = &row.cid {
            if !(1..=64).contains(&cid.len()) {
                return Err(ApiError::invalid("Invalid client id.", "cid"));
            }
            if sources
                .insert(cid.clone(), (i, row.collection.clone()))
                .is_some()
            {
                return Err(ApiError::invalid(
                    "Use each import client id only once.",
                    "cid",
                ));
            }
        }
    }

    // An export is newest first, so children can precede their parents. Keep
    // original input order among rows whose references have all been staged.
    let mut ready = BTreeSet::new();
    let mut pending = Vec::with_capacity(rows.len());
    let mut dependents = vec![Vec::new(); rows.len()];
    for (i, (coll, mut row)) in schemas.into_iter().zip(rows).enumerate() {
        let mut dependencies = BTreeSet::new();
        fields(coll, &mut row.values, &sources, &mut dependencies)?;
        if dependencies.is_empty() {
            ready.insert(i);
        }
        let op = Write::Create {
            collection: row.collection,
            values: row.values,
            cid: row.cid,
        };
        pending.push((dependencies.len(), Some(op)));
        for target in dependencies {
            dependents[target].push(i);
        }
    }
    let mut writes = Vec::with_capacity(pending.len());
    while let Some(i) = ready.pop_first() {
        writes.push(pending[i].1.take().expect("a row is ready only once"));
        for &child in &dependents[i] {
            pending[child].0 -= 1;
            if pending[child].0 == 0 {
                ready.insert(child);
            }
        }
    }
    if writes.len() != pending.len() {
        return Err(ApiError::invalid(
            "Import rows cannot refer to each other in a cycle.",
            "rows",
        ));
    }
    Ok(writes)
}
