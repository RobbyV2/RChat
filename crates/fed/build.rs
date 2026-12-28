use std::path::PathBuf;

use protox::prost_reflect::prost_types::{
    DescriptorProto,
    field_descriptor_proto::{Label, Type},
};

const SECRETS: [&str; 6] = [
    "PreviewRequest",
    "SealedKey",
    "ShareKey",
    "SealedFile",
    "DeliverResponse",
    "PutObjectsRequest",
];

// Map the existing, already projected client view to the generated types.
// Unknown JSON fields must fail closed to the original text frame, never
// silently drop data when the API grows ahead of this schema.
fn client_view(config: &mut prost_build::Config, package: &str, message: &DescriptorProto) {
    let name = message.name();
    if name == "ExtensionObject" {
        return;
    }
    let path = format!(".{package}.{name}");
    let derive = "#[derive(serde::Serialize, serde::Deserialize)]";
    config.message_attribute(&path, derive);
    let tagged = match name {
        "ServerFrame" => Some(("event", "type")),
        "ClientFrame" => Some(("command", "type")),
        "VoiceStageAction" => Some(("action", "action")),
        "RefusedRequest" => Some(("request", "type")),
        "BridgeServerControl" | "BridgeClientControl" => Some(("body", "op")),
        _ => None,
    };
    if let Some((field, tag)) = tagged {
        config
            .message_attribute(&path, "#[serde(transparent)]")
            .enum_attribute(
                format!("{path}.{field}"),
                format!(r#"{derive} #[serde(tag = "{tag}", rename_all = "snake_case")]"#),
            );
        return;
    }
    if name.ends_with("List") || name == "NullableNumber" {
        config.message_attribute(&path, "#[serde(transparent)]");
        return;
    }
    config.message_attribute(&path, "#[serde(deny_unknown_fields)]");
    for field in &message.field {
        let field_path = format!("{path}.{}", field.name());
        if package == "rchat.p2p.v1" && field.type_name() == ".rchat.api.v1.Document" {
            config.field_attribute(
                &field_path,
                r#"#[serde(default, with = "crate::pb::bridge")]"#,
            );
        }
        if field.label() == Label::Repeated {
            // An omitted list must never become an instruction to unpublish every room.
            if name != "BridgeRooms" {
                config.field_attribute(field_path, "#[serde(default)]");
            }
        } else if (field.proto3_optional() || field.r#type() == Type::Message)
            && !matches!(
                (name, field.name()),
                ("JoinPause", "until") | ("PlacementChangedEvent", "group")
            )
        {
            config.field_attribute(
                field_path,
                r#"#[serde(skip_serializing_if = "Option::is_none")]"#,
            );
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?).join("../../proto");
    let packages = root.join("rchat");
    println!("cargo:rerun-if-changed={}", packages.display());
    let mut files = Vec::new();
    for package in std::fs::read_dir(&packages)? {
        let v1 = package?.path().join("v1");
        if v1.is_dir() {
            for entry in std::fs::read_dir(v1)? {
                let path = entry?.path();
                if path.extension().is_some_and(|ext| ext == "proto") {
                    files.push(path);
                }
            }
        }
    }
    files.sort();
    let schema = protox::compile(&files, [&root])?;
    let mut config = prost_build::Config::new();
    config
        .include_file("packages.rs")
        // Keep the optional denial details out of every SFU frame.
        .boxed(".rchat.sfu.v1.Error.reason")
        .btree_map([".rchat.realtime.v1"]);
    let mut private: Vec<_> = SECRETS
        .iter()
        .map(|name| format!(".rchat.fed.v1.{name}"))
        .collect();
    for file in &schema.file {
        for message in &file.message_type {
            if file.package() == "rchat.realtime.v1"
                || file.name() == "rchat/p2p/v1/bridge.proto"
                || (file.package() == "rchat.p2p.v1"
                    && matches!(message.name(), "Room" | "WidgetLink"))
            {
                client_view(&mut config, file.package(), message);
            }
        }
        if file.name() == "rchat/fed/v1/app_data.proto" {
            for message in &file.message_type {
                if !matches!(
                    message.name(),
                    "AppCall" | "AppResult" | "AppWrite" | "AppValue"
                ) {
                    config.message_attribute(
                        format!(".rchat.fed.v1.{}", message.name()),
                        "#[derive(serde::Serialize, serde::Deserialize)] #[serde(deny_unknown_fields)]",
                    );
                }
            }
        }
        // New transports and the federation relay carry private messages and
        // credentials. Keep even newly added payload types out of debug output.
        if file.package() != "rchat.fed.v1" {
            private.push(format!(".{}", file.package()));
        } else if !matches!(
            file.name().rsplit('/').next(),
            Some(
                "call.proto"
                    | "directory.proto"
                    | "instance.proto"
                    | "invites.proto"
                    | "letters.proto"
                    | "posts.proto"
                    | "profiles.proto"
                    | "reports.proto"
            )
        ) {
            private.extend(
                file.message_type
                    .iter()
                    .map(|m| format!(".rchat.fed.v1.{}", m.name())),
            );
        }
    }
    config.skip_debug(private).compile_fds(schema)?;
    Ok(())
}
