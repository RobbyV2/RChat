//! The ids and names a statement binds to stay within what the gate decided: each key is
//! made only from a gate value, borrows it, and binds like the id or name it holds.

use std::marker::PhantomData;

use sqlx::encode::IsNull;
use sqlx::error::BoxDynError;
use sqlx::{Any, Database, Encode, Type};

use super::{DmAccess, DmWrite, ResolvedChannel, ResolvedMessage, ServerAccess};

macro_rules! id_key {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct $name<'a>(i64, PhantomData<&'a ()>);

        impl $name<'_> {
            pub fn id(self) -> i64 {
                self.0
            }

            #[cfg(test)]
            pub fn fixture(id: i64) -> Self {
                $name(id, PhantomData)
            }
        }

        impl Type<Any> for $name<'_> {
            fn type_info() -> <Any as Database>::TypeInfo {
                <i64 as Type<Any>>::type_info()
            }
        }

        impl Encode<'_, Any> for $name<'_> {
            fn encode_by_ref(
                &self,
                buf: &mut <Any as Database>::ArgumentBuffer,
            ) -> Result<IsNull, BoxDynError> {
                <i64 as Encode<'_, Any>>::encode_by_ref(&self.0, buf)
            }
        }
    };
}

id_key!(
    /// A channel the gate resolved.
    ChannelKey
);
id_key!(
    /// A message the gate resolved.
    MessageKey
);
id_key!(
    /// A DM the viewer takes part in.
    DmKey
);

/// A server the gate opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerKey<'a>(&'a str);

impl<'a> ServerKey<'a> {
    pub fn name(self) -> &'a str {
        self.0
    }

    /// The key of a server under the name it is being made or renamed with.
    pub fn named(_: &crate::api::servers::Naming, name: &'a str) -> Self {
        ServerKey(name)
    }

    /// The key of a server the gate is deciding about.
    pub(in crate::api::access) fn deciding(name: &'a str) -> Self {
        ServerKey(name)
    }

    #[cfg(test)]
    pub fn fixture(name: &'a str) -> Self {
        ServerKey(name)
    }
}

impl Type<Any> for ServerKey<'_> {
    fn type_info() -> <Any as Database>::TypeInfo {
        <&str as Type<Any>>::type_info()
    }
}

impl Encode<'_, Any> for ServerKey<'_> {
    fn encode_by_ref(
        &self,
        buf: &mut <Any as Database>::ArgumentBuffer,
    ) -> Result<IsNull, BoxDynError> {
        <String as Encode<'_, Any>>::encode(self.0.to_string(), buf)
    }
}

impl ServerAccess {
    pub fn key(&self) -> ServerKey<'_> {
        ServerKey(self.name())
    }
}

impl ResolvedChannel {
    pub fn key(&self) -> ChannelKey<'_> {
        ChannelKey(self.id(), PhantomData)
    }
}

impl ResolvedMessage {
    pub fn key(&self) -> MessageKey<'_> {
        MessageKey(self.scope().id(), PhantomData)
    }
}

impl DmAccess {
    pub fn key(&self) -> DmKey<'_> {
        DmKey(self.id(), PhantomData)
    }
}

impl DmWrite {
    pub fn key(&self) -> DmKey<'_> {
        DmKey(self.id(), PhantomData)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn keys_bind_like_what_they_hold() {
        let (state, path) = crate::api::test_util::temp_state("keys_bind").await;
        let key = MessageKey(41, PhantomData);
        let back: i64 = sqlx::query_scalar("SELECT $1")
            .bind(key)
            .fetch_one(&state.db)
            .await
            .expect("id");
        assert_eq!(back, 41);
        let name: String = sqlx::query_scalar("SELECT $1")
            .bind(ServerKey("club"))
            .fetch_one(&state.db)
            .await
            .expect("name");
        assert_eq!(name, "club");
        crate::api::test_util::done(state, path).await;
    }
}
