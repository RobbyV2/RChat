//! The local command catalog is the intersection of the shipped schema and
//! the client's generated operations. No user-supplied URL or command can
//! choose a request method, a different origin or an arbitrary header.

use std::sync::LazyLock;

use clap::{Arg, ArgAction, Command};
use rchat_client::{Method, Operation, api::OPS};
use serde_json::Value;

use crate::Exit;
use crate::command::{Marks, Operation as Guard, Tier};
use crate::output::{Fields, secret_name};

mod arguments;
pub use arguments::Invocation;
type Result<T> = std::result::Result<T, Exit>;

const BUNDLED: &[u8] = include_bytes!("../../../assets/openapi.json");
static DOCUMENT: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_slice(BUNDLED).expect("the bundled API document must be valid JSON")
});

pub fn document_sha256() -> [u8; 32] {
    rchat_crypto::hash::sha256(BUNDLED)
}

fn resolve(schema: &Value) -> &Value {
    schema
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|s| s.strip_prefix('#'))
        .and_then(|p| DOCUMENT.pointer(p))
        .unwrap_or(schema)
}

fn ty(schema: &Value) -> &str {
    let schema = resolve(schema);
    let kind = &schema["type"];
    kind.as_str()
        .or_else(|| {
            kind.as_array()?
                .iter()
                .find_map(|v| v.as_str().filter(|s| *s != "null"))
        })
        .unwrap_or("json")
}

fn nullable(schema: &Value) -> bool {
    schema["type"]
        .as_array()
        .is_some_and(|a| a.iter().any(|v| v == "null"))
        || schema["oneOf"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v["type"] == "null"))
}

fn words(raw: &str) -> String {
    raw.to_ascii_lowercase().replace('_', "-")
}

#[derive(Clone, Copy, PartialEq)]
enum Location {
    Path(&'static str),
    Query,
    Header,
    Body,
}

struct Field {
    location: Location,
    name: &'static str,
    schema: &'static Value,
    required: bool,
    help: &'static str,
}

impl Field {
    fn private(&self) -> bool {
        secret_name(self.name) || self.schema["format"] == "password"
    }

    fn flag(&self) -> String {
        let name = words(self.name);
        if matches!(self.location, Location::Path(_)) && !self.private() {
            return format!("path-{name}");
        }
        // A request body can have its own "body", "all", or "instance".
        if matches!(
            name.as_str(),
            "help"
                | "version"
                | "body"
                | "out"
                | "instance"
                | "data-dir"
                | "confirm"
                | "account"
                | "guest"
                | "yes"
                | "show-secret"
                | "verbose"
                | "all"
                | "max-pages"
                | "json"
                | "output"
        ) || name.starts_with("confirm-")
        {
            format!("field-{name}")
        } else {
            name
        }
    }
}

pub struct Entry {
    pub op: &'static Operation,
    spec: &'static Value,
    pub tag: &'static str,
    pub summary: &'static str,
}

pub const READ_STATE_HELP: &str =
    "Use a saved account in a terminal. Personal tokens cannot check or change read status.";

pub fn entries(admin: bool) -> impl Iterator<Item = Entry> {
    OPS.iter().filter_map(move |op| {
        if op.path.starts_with("/admin/") != admin {
            return None;
        }
        let spec = &DOCUMENT["paths"][format!("/api/v1{}", op.path)]
            [op.method.as_str().to_ascii_lowercase()];
        (spec["operationId"] == op.id).then(|| Entry {
            op,
            spec,
            tag: spec["tags"][0].as_str().unwrap_or("Other"),
            // Each operation occupies one line in both command lists. Some
            // generated summaries include a second paragraph of documentation.
            summary: spec["summary"]
                .as_str()
                .and_then(|summary| summary.lines().next())
                .unwrap_or(op.id),
        })
    })
}

pub fn entry(admin: bool, id: &str) -> Option<Entry> {
    let id = id.replace('-', "_");
    entries(admin).find(|e| e.op.id == id)
}

impl Entry {
    pub fn name(&self) -> String {
        words(self.op.id)
    }

    pub fn description(&self) -> &'static str {
        self.spec["description"].as_str().unwrap_or(self.summary)
    }

    pub fn skipped(&self) -> Option<&'static str> {
        if self.tag == "Instance protocol"
            || self.spec["x-rchat-cli"] == "none"
            || DOCUMENT["tags"].as_array().is_some_and(|tags| {
                tags.iter()
                    .any(|t| t["name"] == self.tag && t["x-rchat-cli"] == "none")
            })
        {
            return Some("Reserved for the instance");
        }
        if self.guard().is_err() {
            return Some("Requires a reviewed confirmation policy");
        }
        // Generated HTTP calls neither upgrade the transport nor follow
        // redirects. Keep ordinary requests available on mixed endpoints.
        if let Some(responses) = self.spec["responses"].as_object()
            && !responses.keys().any(|code| code.starts_with('2'))
        {
            if responses.contains_key("101") {
                return Some("WebSocket stream (requires an HTTP 101 upgrade)");
            }
            if ["301", "302", "303", "307", "308"]
                .iter()
                .any(|code| responses.contains_key(*code))
            {
                return Some(match self.op.id {
                    "start" | "callback" => "Browser redirect for OpenID Connect sign-in",
                    "pow_pass" => "Browser redirect that sets a page access cookie",
                    _ => "Requires a browser redirect",
                });
            }
        }
        if self.op.id == "backchannel_logout" {
            return Some("Reserved for the OpenID Connect provider's logout notification");
        }
        if self.spec["requestBody"]["content"].is_object()
            && self.body_schema().is_none()
            && self.upload().is_none()
        {
            return Some("Unsupported upload format");
        }
        None
    }

    pub fn binary(&self) -> bool {
        self.spec["responses"].as_object().is_some_and(|responses| {
            responses.iter().any(|(k, res)| {
                // Media and preview downloads stream the file's own type,
                // with no fixed Content-Type in the API document.
                if self.op.method == Method::GET
                    && matches!(k.as_str(), "200" | "206")
                    && res.get("content").is_none()
                {
                    return true;
                }
                k.starts_with('2')
                    && res["content"].is_object()
                    && res["content"].get("application/json").is_none()
            })
        })
    }

    fn upload(&self) -> Option<&'static str> {
        let types = &self.spec["requestBody"]["content"];
        [
            "application/octet-stream",
            "image/png",
            "multipart/form-data",
        ]
        .into_iter()
        .find(|format| types.get(format).is_some())
    }

    pub fn public(&self) -> bool {
        self.spec["security"].as_array().is_some_and(|methods| {
            methods
                .iter()
                .any(|m| m.as_object().is_some_and(|o| o.is_empty()))
        })
    }

    // The scope extension describes individual uses. The server's grant gate
    // denies these mixed read-state routes before resolving a channel or DM.
    pub fn session_requirement(&self) -> Option<&'static str> {
        match self.op.id {
            "unreads" | "unread_count" | "mark_read" | "mark_read_batch" | "mark_unread" => {
                Some(READ_STATE_HELP)
            }
            _ => None,
        }
    }

    pub fn accepts_personal_token(&self) -> bool {
        self.session_requirement().is_none()
            && self.spec["x-rchat-scope"]
                .as_object()
                .is_some_and(|scopes| {
                    scopes
                        .values()
                        .any(|rule| rule.get("permissions").is_some())
                })
    }

    pub fn accepts_bearer(&self) -> bool {
        self.spec["security"]
            .as_array()
            .is_some_and(|methods| methods.iter().any(|m| m.get("bearer").is_some()))
    }

    pub fn guard(&self) -> Result<Guard> {
        let id = self.op.id;
        let tier = match self.spec["x-rchat-danger"].as_str() {
            Some("ordinary") => Tier::Ordinary,
            Some("irreversible") => {
                Tier::Irreversible(id.split('_').next().ok_or(Exit::Usage)?.to_owned())
            }
            Some(_) => return Err(Exit::Usage),
            None => Tier::None,
        };
        let once = self.spec["x-rchat-once"] == true;
        let content = matches!(
            id,
            "create_scheduled"
                | "update_scheduled"
                | "e2ee_forward_plain"
                | "remote_send"
                | "remote_reply"
                | "remote_edit"
        ) || self.spec["x-rchat-content"] == "message";
        let mut fields = Fields::default();
        if let Some(responses) = self.spec["responses"].as_object() {
            for (_, response) in responses.iter().filter(|(k, _)| k.starts_with('2')) {
                let schema = resolve(&response["content"]["application/json"]["schema"]);
                if let Some(props) = schema["properties"].as_object() {
                    for (k, v) in props {
                        if v["format"] == "password" {
                            fields.mark(k)
                        }
                    }
                }
            }
        }
        Guard::derive(
            id,
            Marks {
                tier,
                once,
                content,
                ..Marks::default()
            },
            fields,
        )
    }

    fn body_schema(&self) -> Option<&'static Value> {
        self.spec["requestBody"]["content"]
            .get("application/json")
            .or_else(|| {
                self.spec["requestBody"]["content"].get("application/x-www-form-urlencoded")
            })?
            .get("schema")
            .map(resolve)
    }

    fn fields(&self) -> Vec<Field> {
        let mut fields = Vec::new();
        let parameters = self.spec["parameters"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        for key in self
            .op
            .path
            .split('/')
            .filter_map(|p| p.strip_prefix('{')?.strip_suffix('}'))
        {
            let spec = parameters
                .iter()
                .find(|v| v["name"] == key && v["in"] == "path")
                .unwrap_or(&Value::Null);
            // PlacementGroup.key is the public group slug. Keep the wire
            // parameter named "key", but make its non-secret role explicit
            // for CLI input and exact-target confirmation.
            let name = match (self.op.path, key) {
                ("/admin/placement/groups/{key}", "key") => "group",
                _ => key,
            };
            fields.push(Field {
                location: Location::Path(key),
                name,
                schema: &spec["schema"],
                required: true,
                help: spec["description"].as_str().unwrap_or_default(),
            });
        }
        for spec in parameters {
            let Some(name) = spec["name"].as_str() else {
                continue;
            };
            let location = match spec["in"].as_str() {
                Some("query") => Location::Query,
                Some("header") if self.op.headers.iter().any(|h| h.eq_ignore_ascii_case(name)) => {
                    Location::Header
                }
                _ => continue,
            };
            fields.push(Field {
                location,
                name,
                schema: &spec["schema"],
                required: spec["required"] == true,
                help: spec["description"].as_str().unwrap_or_default(),
            });
        }
        if let Some(body) = self.body_schema()
            && let Some(props) = body["properties"].as_object()
        {
            for (name, schema) in props {
                // Fields with a colliding parameter remain available through --body.
                if fields.iter().any(|f| f.flag() == words(name)) {
                    continue;
                }
                fields.push(Field {
                    location: Location::Body,
                    name,
                    schema,
                    required: body["required"]
                        .as_array()
                        .is_some_and(|v| v.iter().any(|k| k == name)),
                    help: schema["description"].as_str().unwrap_or_default(),
                });
            }
        }
        fields
    }

    pub fn command(&self) -> Result<Command> {
        let guard = self.guard()?;
        let group = if self.op.path.starts_with("/admin/") {
            "admin"
        } else {
            "api"
        };
        let mut cmd = Command::new(self.name())
            .bin_name(format!("rchat-cli {group} {}", self.name()))
            .about(format!(
                "{}\n{} {}",
                self.summary, self.op.method, self.op.path
            ))
            .arg(
                Arg::new("verbose")
                    .long("verbose")
                    .action(ArgAction::SetTrue)
                    .help("Print method, path template, outcome and elapsed time on stderr"),
            )
            .arg(
                Arg::new("show-secret")
                    .long("show-secret")
                    .action(ArgAction::SetTrue)
                    .help("Reveal a private response in a terminal or pipe"),
            )
            .arg(
                Arg::new("out")
                    .long("out")
                    .value_name("FILE")
                    .required(self.binary())
                    .help("Save the response in a new private file"),
            )
            .arg(
                Arg::new("instance")
                    .long("instance")
                    .value_name("HOST")
                    .help("RChat instance host or origin"),
            )
            .arg(
                Arg::new("account")
                    .long("account")
                    .value_name("NAME@HOST")
                    .help("Use this saved account"),
            )
            .arg(
                Arg::new("guest")
                    .long("guest")
                    .action(ArgAction::SetTrue)
                    .help("Read public data without a saved account"),
            )
            .arg(
                Arg::new("data_dir")
                    .long("data-dir")
                    .value_parser(clap::value_parser!(std::path::PathBuf))
                    .value_name("DIR")
                    .help("Private RChat client data folder"),
            )
            .arg(
                Arg::new("output")
                    .long("output")
                    .short('o')
                    .value_parser(clap::value_parser!(crate::output::Format))
                    .help("Public output format"),
            )
            .arg(
                Arg::new("json")
                    .long("json")
                    .action(ArgAction::SetTrue)
                    .conflicts_with("output")
                    .help("Use JSON output"),
            );
        if let Some(requirement) = self.session_requirement() {
            cmd = cmd.after_help(requirement);
        }
        if self.upload().is_some() {
            cmd = cmd.arg(
                Arg::new("file")
                    .long("file")
                    .required(true)
                    .value_name("FILE")
                    .help(
                        "Upload a local file as-is. The server receives its unencrypted contents.",
                    ),
            );
        }
        if let Some(body) = self.body_schema() {
            cmd = cmd.arg(
                Arg::new("body")
                    .long("body")
                    .value_name("JSON | - | @FILE")
                    .help(
                        body["description"]
                            .as_str()
                            .unwrap_or("Entire JSON request body"),
                    ),
            );
        }
        if self.op.paged && self.op.method == Method::GET {
            cmd = cmd
                .arg(
                    Arg::new("all")
                        .long("all")
                        .action(ArgAction::SetTrue)
                        .help("Collect all pages into a single array"),
                )
                .arg(
                    Arg::new("max-pages")
                        .long("max-pages")
                        .requires("all")
                        .value_name("N")
                        .value_parser(clap::value_parser!(u32).range(1..=1000))
                        .help("Page limit (default 100)"),
                );
        }
        match guard.tier() {
            Tier::Irreversible(verb) => {
                let flag = format!("confirm-{verb}");
                cmd = cmd.arg(
                    Arg::new("confirm")
                        .long(flag)
                        .value_name("TARGET")
                        .require_equals(true)
                        .help("Confirm this irreversible operation for the named target"),
                );
            }
            Tier::None if self.op.method == Method::GET => {}
            Tier::Ordinary | Tier::None => {
                cmd = cmd.arg(
                    Arg::new("yes")
                        .long("yes")
                        .action(ArgAction::SetTrue)
                        .help("Confirm this operation"),
                )
            }
        }
        for f in self.fields() {
            let flag = f.flag();
            let help = f.help.split("\n\n").next().unwrap_or_default();
            if f.private() {
                let stdin = format!("{flag}-stdin");
                let env = format!("{flag}-env");
                cmd = cmd
                    .arg(
                        Arg::new(stdin.clone())
                            .long(stdin)
                            .action(ArgAction::SetTrue)
                            .help(format!("Read {} from standard input", f.name)),
                    )
                    .arg(
                        Arg::new(env.clone())
                            .long(env)
                            .value_name("NAME")
                            .help(format!("Read {} from this environment variable", f.name)),
                    );
                continue;
            }
            let mut arg = Arg::new(flag.clone()).value_name(f.name).help(help);
            if matches!(f.location, Location::Path(_)) {
                arg = arg.required(true);
            } else {
                arg = arg.long(flag.clone());
                if f.location == Location::Body && nullable(f.schema) {
                    let clear = format!("clear-{flag}");
                    cmd = cmd.arg(
                        Arg::new(clear.clone())
                            .long(clear)
                            .action(ArgAction::SetTrue)
                            .conflicts_with(flag.clone())
                            .help(format!("Set {} to null", f.name)),
                    );
                }
                if ty(f.schema) == "array" {
                    arg = arg.action(ArgAction::Append);
                }
            }
            cmd = cmd.arg(arg);
        }
        Ok(cmd)
    }
}
