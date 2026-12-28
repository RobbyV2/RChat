//! Offline search over the same routes and aliases used for dispatch.
use super::{Exit, Result, actions};
use rchat_cli_core::{
    api,
    clean::{Mode, text},
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    io::{self, Write},
};

#[derive(clap::Args)]
#[command(
    after_help = "Try rchat-cli catalog feed or rchat-cli catalog 'post create'. Run a listed command with --help to see its arguments."
)]
pub(super) struct Args {
    /// Group, command, operation ID, method, path or words from the description.
    query: Option<String>,
    /// Search only site administrator operations.
    #[arg(long)]
    admin: bool,
    /// Print a JSON array with descriptions and reasons for unavailable operations.
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct Item {
    id: &'static str,
    tag: &'static str,
    group: &'static str,
    command: Option<String>,
    aliases: Vec<String>,
    method: &'static str,
    path: &'static str,
    summary: &'static str,
    description: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_requirement: Option<&'static str>,
    skipped: Option<&'static str>,
}

impl Item {
    fn matches(&self, query: &str, needle: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        if matches!(
            query,
            "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
        ) {
            return self.method == query;
        }
        let has = |field: &str| field.to_ascii_lowercase().contains(needle);
        [self.id, self.group, self.tag, self.summary]
            .into_iter()
            .any(has)
            || self.id.replace('_', "-").contains(needle)
            || self.command.as_deref().is_some_and(has)
            || self.aliases.iter().any(|alias| has(alias))
            || self.session_requirement.is_some_and(has)
            || self.skipped.is_some_and(has)
            || has(&format!("{} {}", self.method, self.path))
            || has(&format!("{} /api/v1{}", self.method, self.path))
            || has(&self
                .description
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "))
    }
}

fn rows(admin: bool, query: &str) -> Result<Vec<Item>> {
    let mut aliases = BTreeMap::<_, Vec<String>>::new();
    if !admin {
        for (noun, verbs) in actions::catalog()? {
            for (verb, entry) in verbs {
                aliases
                    .entry(entry.op.id)
                    .or_default()
                    .push(format!("{noun} {verb}"));
            }
        }
    }
    let query = query.trim();
    let needle = query.to_ascii_lowercase();
    // A bare noun lists its actions, including aliases for other groups.
    // In particular, `post` searches profile posts and `POST` searches by method.
    let group_only = !admin && actions::GROUPS.contains(&query);
    let mut rows = Vec::new();
    for entry in api::entries(admin) {
        let id = entry.op.id;
        let skipped = entry.skipped();
        let mut names = aliases.remove(id).unwrap_or_default();
        let group = if admin {
            "admin"
        } else {
            let (noun, verb) = actions::primary(entry.tag, id);
            if names.len() > 1 {
                let preferred = format!("{noun} {}", verb.replace('_', "-"));
                names.sort_by_key(|name| name != &preferred);
            }
            noun
        };
        if group_only
            && query != group
            && !names
                .iter()
                .any(|n| n.split_once(' ').is_some_and(|(g, _)| g == query))
        {
            continue;
        }
        let item = Item {
            id,
            tag: entry.tag,
            group,
            command: skipped.is_none().then(|| {
                let prefix = if admin { "admin" } else { "api" };
                format!("{prefix} {}", entry.name())
            }),
            aliases: names,
            method: entry.op.method.as_str(),
            path: entry.op.path,
            summary: entry.summary,
            description: entry.description(),
            session_requirement: entry.session_requirement(),
            skipped,
        };
        if group_only || item.matches(query, &needle) {
            rows.push(item);
        }
    }
    rows.sort_unstable_by_key(|row| (row.group, row.id));
    Ok(rows)
}

fn print(out: &mut impl Write, items: &[Item], json: bool) -> io::Result<()> {
    if json {
        serde_json::to_writer(&mut *out, items)?;
        return writeln!(out);
    }
    if items.is_empty() {
        return writeln!(out, "No matching operations.");
    }
    for item in items {
        let commands = match &item.command {
            Some(command) => item
                .aliases
                .iter()
                .chain([command])
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", "),
            None => format!("{} (unavailable)", item.id),
        };
        write!(
            out,
            "{} ({})\t{commands}\t{} {}\t{}",
            item.group,
            item.tag,
            item.method,
            item.path,
            text(item.summary, Mode::Plain)
        )?;
        if let Some(reason) = item.skipped {
            write!(out, "\t{reason}")?;
        }
        if let Some(requirement) = item.session_requirement {
            write!(out, "\t{requirement}")?;
        }
        writeln!(out)?;
    }
    if let [item] = items
        && item.description != item.summary
    {
        writeln!(out, "\n{}", text(item.description, Mode::Message))?;
    }
    Ok(())
}

pub(super) fn run(args: Args) -> Result<()> {
    let rows = rows(args.admin, args.query.as_deref().unwrap_or_default())?;
    match print(&mut io::stdout().lock(), &rows, args.json) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(_) => Err(Exit::Error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_cover_aliases_ids_tags_routes_and_explanations() {
        for (query, id) in [
            ("feed", "social_feed"),
            ("profile posts", "profile_posts_list"),
            ("post list", "profile_posts_list"),
            ("PROFILE_POSTS_LIST", "profile_posts_list"),
            ("api profile-posts-list", "profile_posts_list"),
            ("GET /users/{username}/posts", "profile_posts_list"),
            ("/api/v1/remote/{host}/channels", "remote_messages"),
            ("Scheduled messages", "create_scheduled"),
            ("a visible membership alone", "profile_posts_list"),
            ("group-handler", "group_handler"),
            ("HTTP 101", "relay_socket"),
        ] {
            let results = rows(false, query).unwrap();
            assert!(results.iter().any(|r| r.id == id), "{query}");
        }
        assert!(rows(false, "admin-overview").unwrap().is_empty());
        assert!(
            rows(true, "admin-overview")
                .unwrap()
                .iter()
                .any(|r| r.id == "admin_overview")
        );
        assert!(
            rows(false, "post")
                .unwrap()
                .iter()
                .all(|r| r.group == "post")
        );
        assert!(
            rows(false, "POST")
                .unwrap()
                .iter()
                .all(|r| r.method == "POST")
        );
    }

    #[test]
    fn text_offers_the_actual_commands_and_labels_skipped_operations() {
        let rendered = |query| {
            let mut out = Vec::new();
            print(&mut out, &rows(false, query).unwrap(), false).unwrap();
            String::from_utf8(out).unwrap()
        };
        let post = rendered("api profile-posts-list");
        for part in [
            "post list",
            "profile posts",
            "api profile-posts-list",
            "GET /users/{username}/posts",
            "Read profile posts",
        ] {
            assert!(post.contains(part), "{part}");
        }
        let stream = rendered("group-handler");
        assert!(stream.contains("unavailable"));
        assert!(stream.contains("WebSocket"));
        assert!(!stream.contains("api group-handler"));
    }
}
