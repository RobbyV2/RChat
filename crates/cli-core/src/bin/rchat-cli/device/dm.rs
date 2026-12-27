//! Maintain an existing encrypted DM without opening a conversation or sending a message.
use super::{Client, Device, Exit, Result, api, device_error, input, name, requests};

pub(super) fn id(value: &str) -> std::result::Result<i64, &'static str> {
    let digits = value.strip_prefix("dm:").unwrap_or(value);
    digits
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0 && digits.bytes().all(|b| b.is_ascii_digit()))
        .ok_or("Use an existing DM id from rchat-cli dms.")
}

#[derive(Clone, Copy)]
pub(super) enum Change {
    Rotate,
    Resync,
}

pub(super) async fn confirm(
    client: &Client,
    id: i64,
    change: Change,
    ask: impl FnOnce(&str) -> Result<String>,
) -> Result<()> {
    let page = client
        .api()
        .list_dms(&api::ListDmsParams {
            ids: Some(id.to_string()),
            ..Default::default()
        })
        .send()
        .await
        .map_err(requests::failure)?;
    let [dm] = page.value.as_slice() else {
        eprintln!("No unique DM on this account. Check rchat-cli dms.");
        return Err(Exit::Missing);
    };
    if dm.id != id || page.next_cursor.is_some() || dm.closed {
        eprintln!("The instance did not return the requested open DM.");
        return Err(Exit::Refused);
    }
    let action = match change {
        Change::Rotate => "rotate this device's keys in",
        Change::Resync => {
            eprintln!("Rejoining may leave earlier messages unreadable.");
            "rejoin"
        }
    };
    if ask(&format!(
        "Type {id} to {action} DM {id} with @{}, or press Enter to cancel.",
        name(&dm.other.username)
    ))? != id.to_string()
    {
        return Err(Exit::Cancelled);
    }
    Ok(())
}

pub(super) async fn run(
    client: &Client,
    device: &mut Device,
    id: i64,
    change: Change,
) -> Result<()> {
    confirm(client, id, change, input).await?;
    if !device.ready().await.map_err(device_error)? {
        eprintln!("This device needs approval before it can change this DM.");
        return Err(Exit::Refused);
    }
    match change {
        Change::Rotate => {
            if !device.rotate_dm(id).await.map_err(device_error)? {
                eprintln!(
                    "Could not confirm a key rotation for DM {id}. Check access and try again later."
                );
                return Err(Exit::Conflict);
            }
            eprintln!("Rotated this device's keys in DM {id}.");
        }
        Change::Resync => {
            // Rejoining can leave a group paused. Check that it is live before reporting success.
            if !device.resync_dm(id).await.map_err(device_error)?
                || !device.joined_dm(id).await.map_err(device_error)?
            {
                eprintln!("This device could not resume DM {id}. Check access in RChat.");
                return Err(Exit::Conflict);
            }
            eprintln!("This device is connected to DM {id} again.");
        }
    }
    Ok(())
}
