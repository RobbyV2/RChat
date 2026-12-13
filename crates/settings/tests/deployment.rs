use std::{fs, path::Path};

use rchat_settings::{Kind, Setting, doc, items as st};
use serde_json::{Value, json};

fn help(setting: &Setting) -> &'static str {
    let line = doc(setting).last().copied().expect("setting documentation");
    line.strip_prefix("Admin page: ").unwrap_or(line)
}

fn deployment() -> Value {
    let connections = 8;
    assert!(
        st::DATABASE_MAX_CONNECTIONS
            .setting
            .range()
            .is_some_and(|(min, max)| (min..=max).contains(&connections))
    );
    let registration = "closed";
    assert!(st::AUTH_REGISTRATION.words().contains(&registration));
    assert_eq!(st::PASSWORD_PEPPER.setting.kind, Kind::Secret);

    json!({
        "name": "RChat",
        "description": "Self-hosted chat with channels, direct messages, voice and peer-to-peer rooms. Sign-up starts closed.",
        "website": "https://github.com/RobbyV2/RChat",
        "repository": "https://github.com/RobbyV2/RChat",
        "logo": "https://raw.githubusercontent.com/RobbyV2/RChat/main/assets/rchat_r.png",
        "keywords": ["chat", "webrtc", "rust", "postgresql", "self-hosted", "dokku"],
        "stack": "container",
        "formation": { "web": { "quantity": 1, "size": "basic" } },
        "addons": [{ "plan": "heroku-postgresql:essential-0" }],
        "success_url": "/docs/",
        "scripts": {
            "dokku": {
                "predeploy": "/app/server db migrate"
            }
        },
        "healthchecks": {
            "web": [
                {
                    "type": "startup",
                    "name": "ready",
                    "description": "Verify the server, database and realtime paths are ready",
                    "path": "/api/ready",
                    "attempts": 10,
                    "wait": 5,
                    "timeout": 5
                },
                {
                    "type": "liveness",
                    "name": "health",
                    "description": "Verify the HTTP server responds",
                    "path": "/api/health",
                    "wait": 30,
                    "timeout": 5
                }
            ]
        },
        "env": {
            (st::INSTANCE_NAME.env()): {
                "description": format!("Choose {}",
                    help(&st::INSTANCE_NAME.setting)),
                "value": st::INSTANCE_NAME.default()
            },
            (st::PUBLIC_URL.env()): {
                "description": "Your public HTTPS address (for example https://chat.example.org). Leave blank if your platform assigns the address, then set it after deployment.",
                "required": false
            },
            (st::AUTH_REGISTRATION.env()): {
                "description": format!("Keep sign-up closed until you create your account. {}", help(&st::AUTH_REGISTRATION.setting)),
                "value": registration
            },
            (st::PASSWORD_PEPPER.env()): {
                "description": help(&st::PASSWORD_PEPPER.setting),
                "generator": "secret"
            },
            (st::DATABASE_MAX_CONNECTIONS.env()): {
                "description": "Maximum database connections for this web process. Leave room for maintenance and rolling restarts.",
                "value": connections.to_string()
            },
            "PGSSLMODE": {
                "description": "TLS mode for PostgreSQL connections (prefer uses TLS when available; set require for managed Postgres).",
                "value": "prefer",
                "required": false
            }
        }
    })
}

#[test]
fn app_manifest_matches_the_settings() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../app.json");
    let want = deployment();
    if std::env::var_os("UPDATE_FIXTURES").is_some() {
        fs::write(&path, serde_json::to_string_pretty(&want).unwrap() + "\n").unwrap();
    }
    let got: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(
        got, want,
        "run UPDATE_FIXTURES=1 cargo test -p rchat-settings"
    );
}
