use std::collections::BTreeSet;

use serde::Deserialize;

use super::{CLASSES, Class, Row, STORES, Store, Tiers, check_rows};

pub enum Scope<'a> {
    Site,
    Server(&'a [(Class, Row)]),
    Room,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowsError {
    Malformed,
    Missing(Class),
    Invalid(Class, &'static str),
}

#[derive(Deserialize)]
struct Table {
    v: u8,
    rows: Vec<WireRow>,
}

#[derive(Deserialize)]
struct WireRow {
    class: Class,
    allowed: Vec<Store>,
    default: Store,
    forced: Option<Store>,
    #[serde(default)]
    clear_when_public: bool,
    tiers: Option<Tiers>,
    #[serde(default)]
    also_pin_remote: bool,
}

pub fn parse_rows(bytes: &[u8], scope: Scope<'_>) -> Result<Vec<(Class, Row)>, RowsError> {
    if bytes.len() > 16384 {
        return Err(RowsError::Malformed);
    }
    let table: Table = serde_json::from_slice(bytes).map_err(|_| RowsError::Malformed)?;
    if table.v != 1 || table.rows.len() > CLASSES.len() {
        return Err(RowsError::Malformed);
    }
    let mut rows = Vec::with_capacity(table.rows.len());
    for WireRow {
        class,
        allowed,
        default,
        forced,
        clear_when_public,
        tiers,
        also_pin_remote,
    } in table.rows
    {
        let count = allowed.len();
        let allowed: BTreeSet<_> = allowed.into_iter().collect();
        if count > STORES.len() || count != allowed.len() {
            return Err(RowsError::Malformed);
        }
        if !matches!(scope, Scope::Site)
            && !matches!(
                class,
                Class::Attachment
                    | Class::VoiceMessage
                    | Class::MemberPicture
                    | Class::ServerPicture
                    | Class::Banner
                    | Class::Emoji
                    | Class::Sticker
                    | Class::HistoryArchive
            )
        {
            return Err(RowsError::Invalid(
                class,
                "Only this site sets this kind of file",
            ));
        }
        rows.push((
            class,
            Row {
                allowed,
                default,
                forced,
                clear_when_public,
                tiers,
                also_pin_remote,
            },
        ));
    }
    let above = match scope {
        Scope::Site => {
            for class in CLASSES {
                if !rows.iter().any(|(c, _)| *c == class) {
                    return Err(RowsError::Missing(class));
                }
            }
            None
        }
        Scope::Server(site) => Some(site),
        Scope::Room => None,
    };
    check_rows(&rows, above, matches!(scope, Scope::Room))
        .map_err(|(class, reason)| RowsError::Invalid(class, reason))?;
    Ok(rows)
}
