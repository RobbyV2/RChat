//! What an upload's bytes become on their way into storage: a photo loses the details written
//! beside its picture unless its uploader keeps them.

use std::sync::{Arc, LazyLock};

use tokio::sync::Semaphore;

use super::{Buffered, Held};
use crate::api::ApiError;

/// What an upload asks of the photo details in its file.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    serde::Deserialize,
    serde::Serialize,
    utoipa::ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PhotoDetails {
    /// Taken out before the file is stored.
    #[default]
    Remove,
    /// Stored as sent.
    Keep,
}

/// The bytes of an upload as they are stored, with the room its body took in the upload buffer.
/// Only a treatment makes one, and storing an upload takes one, so every stored file went
/// through a treatment.
pub(crate) struct Stored {
    data: Vec<u8>,
    /// Only the device-sealed treatment may write an envelope placement.
    end_to_end: bool,
    _held: Option<Held>,
}

impl Stored {
    pub(crate) fn end_to_end(&self) -> bool {
        self.end_to_end
    }
}

impl std::ops::Deref for Stored {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.data
    }
}

/// What happens to the photo details of a file on its way into storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Details {
    /// Taken out.
    Remove,
    /// Left in, by the uploader's choice.
    Keep,
    /// The file is ciphertext made on the sending device: nothing in it reads.
    Sealed,
}

pub(crate) const UNREADABLE_PHOTO: &str =
    "This photo can't be read, so its details can't be removed";

/// Photos losing their details at once in this process. Each is in memory twice while it does,
/// so this bounds what that adds to the upload buffer.
static CLEANING: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(2)));

impl Details {
    /// The treatment of an upload: `sealed` for ciphertext made on the sending device, else as
    /// its uploader asks.
    pub(crate) fn of(sealed: bool, asked: PhotoDetails) -> Details {
        match (sealed, asked) {
            (true, _) => Details::Sealed,
            (false, PhotoDetails::Keep) => Details::Keep,
            (false, PhotoDetails::Remove) => Details::Remove,
        }
    }

    /// What is stored for the upload `body`. A photo whose structure does not read is refused:
    /// its details cannot be told from its picture.
    pub(crate) async fn stored(self, body: Buffered) -> Result<Stored, ApiError> {
        let Buffered { data, _held } = body;
        self.kept(data, Some(_held)).await
    }

    /// What is stored for `data`, bytes that took no room in the upload buffer.
    #[cfg(test)]
    pub(crate) async fn stored_bytes(self, data: &[u8]) -> Result<Stored, ApiError> {
        self.kept(data.to_vec(), None).await
    }

    /// `data` as it is stored. The details of a photo are taken out off the request threads. The
    /// room the upload holds and its turn stay with that work until it ends, also when the
    /// request is gone by then; the bytes the upload came in go as soon as the file without
    /// its details is made.
    async fn kept(self, data: Vec<u8>, held: Option<Held>) -> Result<Stored, ApiError> {
        let head = &data[..data.len().min(rchat_media_strip::HEAD)];
        if self != Details::Remove || rchat_media_strip::Kind::of(head).is_none() {
            return Ok(Stored {
                data,
                end_to_end: self == Details::Sealed,
                _held: held,
            });
        }
        let turn = Arc::clone(&CLEANING)
            .acquire_owned()
            .await
            .map_err(ApiError::internal)?;
        tokio::task::spawn_blocking(move || {
            let _turn = turn;
            let data = match rchat_media_strip::strip(&data) {
                Ok(Some(clean)) => clean,
                Ok(None) => data,
                Err(_) => return Err(ApiError::invalid(UNREADABLE_PHOTO, "file")),
            };
            Ok(Stored {
                data,
                end_to_end: false,
                _held: held,
            })
        })
        .await
        .map_err(ApiError::internal)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHOTO: &[u8] = include_bytes!("../../../../../assets/strip_cases/turned.jpg");

    fn holds(data: &[u8], text: &str) -> bool {
        data.windows(text.len()).any(|part| part == text.as_bytes())
    }

    #[tokio::test]
    async fn a_photo_is_stored_without_its_details_unless_they_are_kept_or_sealed() {
        assert!(holds(PHOTO, "SecretCam"));
        let clean = Details::Remove.stored_bytes(PHOTO).await.expect("clean");
        assert!(clean.len() < PHOTO.len() && !holds(&clean, "SecretCam"));
        for kept in [Details::Keep, Details::Sealed] {
            assert_eq!(&*kept.stored_bytes(PHOTO).await.expect("kept"), PHOTO);
        }
        let text = Details::Remove.stored_bytes(b"plain text").await;
        assert_eq!(&*text.expect("text"), b"plain text");
    }

    #[tokio::test]
    async fn a_photo_that_does_not_read_is_refused() {
        let cut = &PHOTO[..5];
        assert!(Details::Remove.stored_bytes(cut).await.is_err());
        assert_eq!(&*Details::Keep.stored_bytes(cut).await.expect("kept"), cut);
    }

    #[test]
    fn ciphertext_is_never_read_and_the_uploader_chooses_otherwise() {
        assert_eq!(Details::of(true, PhotoDetails::Remove), Details::Sealed);
        assert_eq!(Details::of(true, PhotoDetails::Keep), Details::Sealed);
        assert_eq!(Details::of(false, PhotoDetails::default()), Details::Remove);
        assert_eq!(Details::of(false, PhotoDetails::Keep), Details::Keep);
    }
}
