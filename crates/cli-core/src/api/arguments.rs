//! Bind flags to the fields of one operation. Values from stdin or an
//! environment variable are never used in diagnostics or help.
use super::{Entry, Field, Location, Result, nullable, resolve, ty};
use crate::Exit;
use crate::output::Fields;
use clap::ArgMatches;
use rchat_client::{Client, RawBody, Secret};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use zeroize::Zeroizing;

const LIMIT: usize = 8 * 1024 * 1024;

fn read(mut input: impl Read) -> Result<Zeroizing<String>> {
    let mut raw = Zeroizing::new(String::new());
    (&mut input)
        .take(LIMIT as u64 + 1)
        .read_to_string(&mut raw)
        .map_err(|_| Exit::Usage)?;
    if raw.len() > LIMIT {
        return Err(Exit::Limit);
    }
    Ok(raw)
}

fn invalid(field: &str) -> Exit {
    eprintln!("Invalid or missing value for {field}.");
    Exit::Usage
}

fn value_for(schema: &Value, raw: &str) -> Option<Value> {
    let v: Value = match ty(schema) {
        "string" => Value::String(raw.to_owned()),
        "integer" => Value::from(raw.parse::<i64>().ok()?),
        "boolean" => Value::Bool(raw.parse::<bool>().ok()?),
        "number" | "object" | "array" => serde_json::from_str(raw).ok()?,
        _ => serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.into())),
    };
    valid(schema, &v).then_some(v)
}

fn valid(schema: &Value, value: &Value) -> bool {
    let schema = resolve(schema);
    if value.is_null() {
        return nullable(schema);
    }
    if let Some(options) = schema["enum"].as_array()
        && !options.contains(value)
    {
        return false;
    }
    match ty(schema) {
        "string" => value.as_str().is_some_and(|s| {
            let n = s.chars().count() as u64;
            schema["minLength"].as_u64().is_none_or(|min| n >= min)
                && schema["maxLength"].as_u64().is_none_or(|max| n <= max)
        }),
        "boolean" => value.is_boolean(),
        "integer" | "number" => value.as_f64().is_some_and(|n| {
            (ty(schema) != "integer" || value.is_i64() || value.is_u64())
                && schema["minimum"].as_f64().is_none_or(|min| n >= min)
                && schema["maximum"].as_f64().is_none_or(|max| n <= max)
        }),
        "object" => value.is_object(),
        "array" => value
            .as_array()
            .is_some_and(|a| a.iter().all(|v| valid(&schema["items"], v))),
        _ => true,
    }
}

fn public(name: &str, value: &Value) -> bool {
    Fields::default().allow_argument(name, &value.to_string())
}

struct Input<R>(Option<R>);
impl<R: Read> Input<R> {
    fn next(&mut self) -> Result<Zeroizing<String>> {
        let input = self.0.take().ok_or(Exit::Usage)?;
        read(input)
    }
    fn field(&mut self, field: &Field, args: &ArgMatches) -> Result<Option<Value>> {
        let key = field.flag();
        let schema = field.schema;
        if field.private() {
            let stdin = args.get_flag(&format!("{key}-stdin"));
            let var = args.get_one::<String>(&format!("{key}-env"));
            let raw = match (stdin, var) {
                (false, None) => return Ok(None),
                (true, None) => self.next()?,
                (false, Some(k))
                    if !k.is_empty()
                        && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') =>
                {
                    Zeroizing::new(std::env::var(k).map_err(|_| invalid(field.name))?)
                }
                _ => return Err(invalid(field.name)),
            };
            let raw = raw.trim_end_matches(['\r', '\n']);
            if raw.is_empty() {
                return Err(invalid(field.name));
            }
            return value_for(schema, raw)
                .map(Some)
                .ok_or_else(|| invalid(field.name));
        }
        if field.location == Location::Body
            && nullable(schema)
            && args.get_flag(&format!("clear-{key}"))
        {
            return Ok(Some(Value::Null));
        }
        let Some(mut values) = args.get_many::<String>(&key) else {
            return Ok(None);
        };
        let value = if ty(schema) == "array" {
            Value::Array(
                values
                    .map(|raw| value_for(&schema["items"], raw).ok_or_else(|| invalid(field.name)))
                    .collect::<Result<_>>()?,
            )
        } else {
            value_for(schema, values.next().ok_or(Exit::Usage)?)
                .ok_or_else(|| invalid(field.name))?
        };
        if !public(field.name, &value) {
            return Err(invalid(field.name));
        }
        Ok(Some(value))
    }
}

pub struct Invocation {
    pub path: BTreeMap<String, String>,
    pub query: Value,
    pub body: Option<Value>,
    pub headers: BTreeMap<String, String>,
    pub target: Option<String>,
    pub max_pages: Option<u32>,
    upload: Option<RawBody>,
}

fn upload(file: &str, ty: &str) -> Result<RawBody> {
    const MAX_UPLOAD: u64 = 32 * 1024 * 1024;
    let path = std::path::Path::new(file);
    let meta = path.symlink_metadata().map_err(|_| Exit::Usage)?;
    if !meta.is_file() {
        return Err(Exit::Usage);
    }
    if meta.len() > MAX_UPLOAD {
        return Err(Exit::Limit);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|_| Exit::Usage)?
        .take(MAX_UPLOAD + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Exit::Error)?;
    if bytes.len() as u64 > MAX_UPLOAD {
        return Err(Exit::Limit);
    }
    match ty {
        "application/octet-stream" => Ok(RawBody::Bytes(bytes)),
        "image/png" if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => Ok(RawBody::Png(bytes)),
        "multipart/form-data" => {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or(Exit::Usage)?;
            let part = rchat_client::multipart::Part::bytes(bytes)
                .file_name(crate::files::Name::received(name).as_str().to_owned());
            Ok(RawBody::Multipart(
                rchat_client::multipart::Form::new().part("file", part),
            ))
        }
        _ => Err(Exit::Usage),
    }
}

impl Entry {
    pub fn arguments(&self, args: &ArgMatches, stdin: impl Read) -> Result<Invocation> {
        let upload = self
            .upload()
            .map(|ty| upload(args.get_one::<String>("file").ok_or(Exit::Usage)?, ty))
            .transpose()?;
        let mut input = Input(Some(stdin));
        let mut path = BTreeMap::new();
        let mut headers = BTreeMap::new();
        let mut query = json!({});
        let mut target = None;
        let mut body = None;
        let mut from_argv = false;
        if self.body_schema().is_some()
            && let Some(raw) = args.get_one::<String>("body")
        {
            let raw = match raw.as_str() {
                "-" => input.next()?,
                s if s.starts_with('@') => {
                    read(std::fs::File::open(&s[1..]).map_err(|_| Exit::Usage)?)?
                }
                _ => {
                    from_argv = true;
                    Zeroizing::new(raw.clone())
                }
            };
            if raw.len() > LIMIT {
                return Err(Exit::Limit);
            }
            let parsed = serde_json::from_str(&raw).map_err(|_| invalid("body"))?;
            if from_argv && !public("body", &parsed) {
                return Err(invalid("body (use --body - for private fields)"));
            }
            body = Some(parsed);
        }
        for field in self.fields() {
            let name = field.name;
            if from_argv && field.private() && body.as_ref().is_some_and(|b| b.get(name).is_some())
            {
                return Err(invalid(name));
            }
            let Some(value) = input.field(&field, args)? else {
                if field.required && field.location != Location::Body {
                    return Err(invalid(name));
                }
                continue;
            };
            let scalar = || {
                value
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| value.to_string())
            };
            match field.location {
                Location::Path(key) => {
                    let val = scalar();
                    if val.is_empty()
                        || val.contains(['/', '\\', '%'])
                        || matches!(val.as_str(), "." | "..")
                        || val.chars().any(char::is_control)
                    {
                        return Err(invalid(name));
                    }
                    if !field.private() {
                        target = Some(val.clone());
                    }
                    path.insert(key.to_owned(), val);
                }
                Location::Header => {
                    headers.insert(name.into(), scalar());
                }
                Location::Query => {
                    query[name] = value;
                }
                Location::Body => {
                    let object = body
                        .get_or_insert_with(|| json!({}))
                        .as_object_mut()
                        .ok_or_else(|| invalid("body"))?;
                    object.insert(name.into(), value);
                }
            }
        }
        if let Some(schema) = self.body_schema() {
            if self.spec["requestBody"]["required"] == true && body.is_none() {
                if ty(schema) == "object" {
                    body = Some(json!({}));
                } else {
                    return Err(invalid("body"));
                }
            }
            if let Some(body) = body.as_ref() {
                if !valid(schema, body) {
                    return Err(invalid("body"));
                }
                for k in schema["required"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if body.get(k).is_none() {
                        return Err(invalid(k));
                    }
                }
                if let Some(fields) = schema["properties"].as_object() {
                    for (k, s) in fields {
                        if let Some(v) = body.get(k)
                            && !valid(s, v)
                        {
                            return Err(invalid(k));
                        }
                    }
                }
                if matches!(self.op.id, "admin_ban_user" | "grant_site_admin") {
                    target = body["username"].as_str().map(str::to_owned);
                }
                if self.op.id == "bulk_delete" {
                    target = match (body["ids"].as_array(), body["all"].as_bool()) {
                        (Some(ids), None | Some(false)) if !ids.is_empty() => {
                            Some(ids.len().to_string())
                        }
                        (None, Some(true)) => body["scope"].as_str().map(|s| format!("all/{s}")),
                        _ => return Err(Exit::Usage),
                    };
                }
            }
        }
        if matches!(self.op.id, "add_partner" | "remove_partner") {
            let server = path.get("name").ok_or(Exit::Usage)?;
            let host = if self.op.id == "add_partner" {
                body.as_ref().and_then(|body| body["host"].as_str())
            } else {
                path.get("host").map(String::as_str)
            }
            .ok_or(Exit::Usage)?;
            if host.is_empty() || host.contains('/') {
                return Err(Exit::Usage);
            }
            target = Some(format!("{server}/{host}"));
        }
        let max_pages =
            (self.op.paged && self.op.method == rchat_client::Method::GET && args.get_flag("all"))
                .then(|| args.get_one::<u32>("max-pages").copied().unwrap_or(100));
        Ok(Invocation {
            upload,
            path,
            query,
            body,
            headers,
            target,
            max_pages,
        })
    }

    /// Use only the generated client route with the submitted method's parameter set.
    /// A page limit, duplicate cursor or non-list response cannot yield a partial success.
    pub async fn send(
        &self,
        client: &Client,
        mut args: Invocation,
    ) -> rchat_client::Result<Vec<u8>> {
        let mut seen = BTreeSet::new();
        let mut rows = Vec::new();
        let mut size = 0;
        let mut left = args.max_pages.unwrap_or(1);
        loop {
            let body = match (args.upload.take(), args.body.take()) {
                (Some(upload), _) => upload,
                (_, Some(body))
                    if self.spec["requestBody"]["content"]
                        .get("application/x-www-form-urlencoded")
                        .is_some() =>
                {
                    let obj = body.as_object().ok_or(rchat_client::Error::Encode)?;
                    RawBody::Form(
                        obj.iter()
                            .map(|(k, v)| {
                                (
                                    k.clone(),
                                    v.as_str()
                                        .map(str::to_owned)
                                        .unwrap_or_else(|| v.to_string()),
                                )
                            })
                            .collect(),
                    )
                }
                (_, Some(body)) => RawBody::Json(body),
                _ => RawBody::Empty,
            };
            let mut call = client
                .api()
                .call(self.op.id, &args.path, &args.query, body)?;
            for (k, v) in &args.headers {
                call = call.header(k, Secret::new(v.clone()))?;
            }
            let response = call.send().await?;
            let mut bytes = response.value;
            if self.binary() {
                return Ok(bytes);
            }
            if bytes.is_empty() {
                bytes.extend_from_slice(b"null");
            }
            size += bytes.len();
            if size > LIMIT {
                return Err(rchat_client::Error::TooLarge);
            }
            if args.max_pages.is_none() {
                return Ok(bytes);
            }
            let items: Vec<Value> =
                serde_json::from_slice(&bytes).map_err(|_| rchat_client::Error::Decode)?;
            rows.extend(items);
            let Some(cursor) = response.next_cursor else {
                return serde_json::to_vec(&rows).map_err(|_| rchat_client::Error::Encode);
            };
            if cursor.is_empty() || !seen.insert(cursor.clone()) {
                return Err(rchat_client::Error::Decode);
            }
            left -= 1;
            if left == 0 {
                return Err(rchat_client::Error::TooLarge);
            }
            args.query["cursor"] = Value::String(cursor);
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }
}
