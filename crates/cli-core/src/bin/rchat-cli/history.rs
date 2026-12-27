//! A local history of dispatched operations from the signed-in CLI. Script
//! tokens and guest requests never open or create an account log.
use super::{Client, Exit, LocalBook, Result, directory, input, interactive, name};
use rchat_cli_core::account::history::Record;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(clap::Args)]
pub(super) struct Args {
    /// Include site administration operations in this listing or deletion.
    #[arg(long, global = true)]
    admin: bool,
    /// Export every retained record in this format.
    #[arg(long, value_enum)]
    export: Option<Export>,
    /// Show the latest N records. The normal listing shows 50.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=4096))]
    limit: Option<u32>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(clap::Subcommand)]
enum Action {
    /// Remove the selected account's history. Use --admin to include admin entries.
    Clear,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Export {
    Json,
    Csv,
}

pub(super) async fn record(root: Option<&Path>, client: &Client, record: Record) {
    let (Some(root), Some(saved)) = (root, client.data_dir()) else {
        return;
    };
    // restore_checked already populated this cache and checked the username.
    let Ok(user) = client.account().await else {
        return;
    };
    let result = (|| {
        let book = LocalBook::open(root)?;
        let local = book.login(client.origin(), &user.username)?;
        if local.data_dir != saved {
            return Err(Exit::Missing);
        }
        book.record_api(local.id.as_deref().ok_or(Exit::Missing)?, record)
    })();
    if !matches!(result, Ok(()) | Err(Exit::Missing)) {
        eprintln!("Could not save this operation to local history.");
    }
}

pub(super) fn run(
    args: Args,
    instance: Option<String>,
    account: Option<String>,
    data_dir: Option<PathBuf>,
) -> Result<()> {
    if args.action.is_some() && (args.export.is_some() || args.limit.is_some()) {
        return Err(Exit::Usage);
    }
    let book = LocalBook::open(&directory(data_dir)?)?;
    let local = super::requests::local_account(
        &book,
        instance.as_deref(),
        account.as_deref(),
        args.action.is_some(),
        None,
    )?;
    let id = local.id.ok_or(Exit::SignIn)?;
    if let Some(Action::Clear) = args.action {
        let which = if args.admin {
            "all history"
        } else {
            "non-admin history"
        };
        if !interactive()
            || input(&format!("Type clear to remove {which} for {}.", name(&id)))? != "clear"
        {
            return Err(Exit::Cancelled);
        }
        return book.clear_history(&id, args.admin);
    }
    let rows = book.history(&id, args.admin)?;
    drop(book);
    let limit = args
        .limit
        .map(|n| n as usize)
        .unwrap_or(if args.export.is_some() {
            rows.len()
        } else {
            50
        });
    let rows = &rows[rows.len().saturating_sub(limit)..];
    match print(&mut io::stdout().lock(), rows, args.export) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(_) => Err(Exit::Error),
    }
}

fn print(out: &mut impl Write, rows: &[Record], export: Option<Export>) -> io::Result<()> {
    if matches!(export, Some(Export::Json)) {
        serde_json::to_writer(&mut *out, rows)?;
        return writeln!(out);
    }
    let split = if export.is_some() { "," } else { "\t" };
    writeln!(
        out,
        "at{split}operation{split}elapsed_ms{split}exit{split}admin"
    )?;
    for row in rows {
        writeln!(
            out,
            "{}{split}{}{split}{}{split}{}{split}{}",
            row.at, row.operation, row.elapsed_ms, row.exit, row.admin
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_contains_only_structured_metadata() {
        let op = rchat_client::api::OPS
            .iter()
            .find(|op| op.id == "health")
            .unwrap();
        let row = Record::completed(op, std::time::Duration::from_millis(7), Exit::Ok);
        let mut csv = Vec::new();
        print(&mut csv, std::slice::from_ref(&row), Some(Export::Csv)).unwrap();
        assert!(
            String::from_utf8(csv)
                .unwrap()
                .ends_with(",health,7,0,false\n")
        );
        let mut json = Vec::new();
        print(&mut json, &[row], Some(Export::Json)).unwrap();
        let rows: Vec<Record> = serde_json::from_slice(&json).unwrap();
        assert_eq!(rows[0].operation, "health");
    }
}
