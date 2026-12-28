use crate::{
    Client, Error, Result, Secret,
    api::{
        AccountPassword, AuthResp, AvatarKind, ExchangeReq, ExchangeResp, LoginReq, Me, RecoverReq,
        RegisterReq, SecondFactorReq,
    },
    storage::Storage,
};
use rchat_crypto::{
    random,
    record::{self, Header, Version},
};
use std::{
    fs,
    io::{self, Write},
};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

pub struct SignedIn {
    pub client: Client,
    pub user: Me,
}

pub enum SecondFactor {
    Code(Secret<String>),
    RecoveryCode(Secret<String>),
}

impl Client {
    /// Return a separate signed-in client. A second proof is requested only after the
    /// instance accepts the password. Returning None leaves its original refusal intact.
    pub async fn sign_in<F, Fut>(
        &self,
        username: &str,
        password: Secret<String>,
        second: F,
    ) -> Result<SignedIn>
    where
        F: FnOnce(Vec<String>) -> Fut,
        Fut: Future<Output = Option<SecondFactor>>,
    {
        self.authenticated_login(username, Some(password), None, second)
            .await
    }

    /// Sign in with the account's seven ordered words, using the same second-factor flow.
    pub async fn sign_in_words<F, Fut>(
        &self,
        username: &str,
        words: Secret<Vec<String>>,
        second: F,
    ) -> Result<SignedIn>
    where
        F: FnOnce(Vec<String>) -> Fut,
        Fut: Future<Output = Option<SecondFactor>>,
    {
        if words.expose().len() != 7 {
            return Err(Error::Credential);
        }
        self.authenticated_login(username, None, Some(words), second)
            .await
    }

    async fn authenticated_login<F, Fut>(
        &self,
        username: &str,
        password: Option<Secret<String>>,
        words: Option<Secret<Vec<String>>>,
        second: F,
    ) -> Result<SignedIn>
    where
        F: FnOnce(Vec<String>) -> Fut,
        Fut: Future<Output = Option<SecondFactor>>,
    {
        if self.session().is_some() {
            return Err(Error::Credential);
        }
        let body = LoginReq {
            username: username.into(),
            password: password.map(|s| Some(s.expose().clone())),
            code: None,
            device: None,
            remember: None,
            words: words.map(|s| Some(s.expose().clone())),
        };
        let result = self.api().login(&body).send().await.map(|r| r.value);
        self.finish_login(username, result, second).await
    }

    /// Exchange a verifier-bound browser sign-in for this instance only.
    pub async fn sign_in_oidc<F, Fut>(
        &self,
        username: &str,
        code: Secret<String>,
        verifier: Secret<String>,
        second: F,
    ) -> Result<SignedIn>
    where
        F: FnOnce(Vec<String>) -> Fut,
        Fut: Future<Output = Option<SecondFactor>>,
    {
        if self.session().is_some() {
            return Err(Error::Credential);
        }
        let req = ExchangeReq {
            code: code.expose().clone(),
            verifier: verifier.expose().clone(),
            username: Some(Some(username.to_owned())),
            confirm_as: None,
        };
        let result = match self.api().exchange(&req).send().await {
            Ok(reply) => match reply.value {
                ExchangeResp::Session { token, user, .. } => {
                    return Ok(SignedIn {
                        client: self.signed(&Secret::new(token))?,
                        user: *user,
                    });
                }
                ExchangeResp::PickUsername { .. } => return Err(Error::Content),
                ExchangeResp::Linked { .. } => return Err(Error::Credential),
            },
            Err(error) => Err(error),
        };
        self.finish_login(username, result, second).await
    }

    /// Submit a signature over a recovery challenge, never the backup phrase itself.
    pub async fn recover<F, Fut>(
        &self,
        username: &str,
        nonce: Secret<String>,
        signature: Secret<String>,
        password: Secret<String>,
        second: F,
    ) -> Result<SignedIn>
    where
        F: FnOnce(Vec<String>) -> Fut,
        Fut: Future<Output = Option<SecondFactor>>,
    {
        if self.session().is_some() {
            return Err(Error::Credential);
        }
        let body = RecoverReq {
            username: username.to_owned(),
            nonce: nonce.expose().clone(),
            sig: signature.expose().clone(),
            new: AccountPassword {
                password: Some(Some(password.expose().clone())),
                words: None,
            },
        };
        let result = self.api().recover(&body).send().await.map(|r| r.value);
        self.finish_login(username, result, second).await
    }

    async fn finish_login<F, Fut>(
        &self,
        username: &str,
        result: Result<AuthResp>,
        second: F,
    ) -> Result<SignedIn>
    where
        F: FnOnce(Vec<String>) -> Fut,
        Fut: Future<Output = Option<SecondFactor>>,
    {
        let answer = match result {
            Ok(answer) => answer,
            Err(Error::Api(e)) if e.api.status == 401 && e.api.body.second_factor.is_some() => {
                let factor = e.api.body.second_factor.as_ref().expect("checked");
                let Some(proof) = second(factor.methods.clone()).await else {
                    return Err(Error::Api(e));
                };
                let mut body = SecondFactorReq {
                    username: factor.username.as_deref().unwrap_or(username).to_owned(),
                    pending: factor.pending.clone(),
                    code: None,
                    recovery_code: None,
                    phrase: None,
                    remember: None,
                };
                match proof {
                    SecondFactor::Code(value) => body.code = Some(Some(value.expose().clone())),
                    SecondFactor::RecoveryCode(value) => {
                        body.recovery_code = Some(Some(value.expose().clone()))
                    }
                }
                self.api().finish(&body).send().await?.value
            }
            Err(e) => return Err(e),
        };
        self.signed_in(answer)
    }

    /// Create a password account. An optional registration code is submitted only to
    /// the sign-up endpoint. A caller must explicitly save the returned session.
    pub async fn register(
        &self,
        username: &str,
        password: Secret<String>,
        code: Option<Secret<String>>,
    ) -> Result<SignedIn> {
        if self.session().is_some() {
            return Err(Error::Credential);
        }
        let body = RegisterReq {
            username: username.into(),
            avatar_kind: AvatarKind::Identicon,
            avatar_color: None,
            password: Some(Some(password.expose().clone())),
            words: None,
            code: code.map(|s| Some(s.expose().clone())),
        };
        self.signed_in(self.api().register(&body).send().await?.value)
    }

    fn signed_in(&self, answer: AuthResp) -> Result<SignedIn> {
        let token = Secret::new(answer.token);
        let client = self.signed(&token)?;
        Ok(SignedIn {
            client,
            user: answer.user,
        })
    }

    /// Persist only a session established by a sign-in or registration. Personal tokens are caller-owned.
    pub async fn save_session(&self) -> Result<()> {
        if !self.managed() {
            return Err(Error::Credential);
        }
        let token = self.session().ok_or(Error::Credential)?;
        let client = self.clone();
        self.with_storage(move |store, origin| {
            let _lock = store.session_lock()?;
            if !client.managed() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            store.save(origin, &token)
        })
        .await
    }

    /// Open the selected instance's last saved session without contacting the network.
    pub async fn restore_session(&self) -> Result<Option<Client>> {
        if self.session().is_some() {
            return Err(Error::Credential);
        }
        let token = self
            .with_storage(|store, origin| {
                let _lock = store.session_lock()?;
                store.load(origin)
            })
            .await?;
        token.as_ref().map(|token| self.signed(token)).transpose()
    }

    /// Revoke this session, close its gateways and forget the matching saved session.
    /// A later session saved by another client is left alone.
    pub async fn sign_out(&self) -> Result<()> {
        if !self.managed() {
            return Err(Error::Credential);
        }
        let reply = self.api().logout().send().await;
        self.forget_session().await?;
        reply.map(|_| ())
    }

    /// End this managed client locally, without calling the server. Returns
    /// true only when its own saved session was removed. A caller cleaning
    /// up other account data must leave it intact if the session changed.
    pub async fn forget_session(&self) -> Result<bool> {
        if !self.managed() {
            return Err(Error::Credential);
        }
        let token = self.session().ok_or(Error::Credential)?;
        self.end();
        if self.data_dir().is_none() {
            return Ok(false);
        }
        self.with_storage(move |store, origin| {
            let _lock = store.session_lock()?;
            if let Some(saved) = store.load(origin)?
                && saved.expose() == token.expose()
            {
                fs::remove_file(store.0.join(SESSION))?;
                return Ok(true);
            }
            Ok(false)
        })
        .await
    }

    async fn with_storage<T: Send + 'static>(
        &self,
        action: impl FnOnce(&Storage, &str) -> io::Result<T> + Send + 'static,
    ) -> Result<T> {
        let root = self.data_dir().ok_or(Error::Storage)?.to_owned();
        let origin = self.origin().to_owned();
        let vault = self.storage_vault();
        tokio::task::spawn_blocking(move || {
            let storage = Storage::open(&root, &origin)?.protect_instance(vault)?;
            action(&storage, &origin)
        })
        .await
        .map_err(|_| Error::Storage)?
        .map_err(|_| Error::Storage)
    }
}

const SESSION: &str = "session";
const KEY: &str = "session.key";

impl Storage {
    pub(crate) fn protect_instance(self, vault: crate::storage::Protection) -> io::Result<Self> {
        let _lock = if vault.is_some() {
            Some(self.session_lock()?)
        } else {
            None
        };
        self.protected(vault, &[("client-id", 22), (KEY, 32)])
    }

    fn session_lock(&self) -> io::Result<fs::File> {
        self.lock("session.lock")
    }

    fn key(&self, create: bool) -> io::Result<Zeroizing<[u8; 32]>> {
        let mut key = Zeroizing::new([0u8; 32]);
        if let Some(bytes) = self.read_secret(KEY, 32)? {
            let bytes = Zeroizing::new(bytes);
            if bytes.len() != key.len() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            key.copy_from_slice(&bytes);
        } else if create && !self.0.join(SESSION).try_exists()? {
            random::fill(&mut *key).map_err(|_| io::Error::other("No entropy"))?;
            self.write_secret(KEY, &*key)?;
        } else {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(key)
    }

    fn save(&self, origin: &str, token: &Secret<String>) -> io::Result<()> {
        let header = Header {
            version: Version::Device,
            key_id: 1,
        };
        let bytes = record::seal_random(
            header,
            &*self.key(true)?,
            origin.as_bytes(),
            token.expose().as_bytes(),
        )
        .map_err(|_| io::ErrorKind::InvalidData)?;
        let mut file = NamedTempFile::new_in(&self.0)?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        file.persist(self.0.join(SESSION)).map_err(|e| e.error)?;
        #[cfg(unix)]
        fs::File::open(&self.0)?.sync_all()?;
        Ok(())
    }

    fn load(&self, origin: &str) -> io::Result<Option<Secret<String>>> {
        let Some(bytes) = self.read(SESSION, 8192)? else {
            return Ok(None);
        };
        let plain = record::open(
            Version::Device,
            &*self.key(false)?,
            origin.as_bytes(),
            &bytes,
        )
        .map_err(|_| io::ErrorKind::InvalidData)?;
        Ok(Some(Secret::new(
            String::from_utf8(plain).map_err(|_| io::ErrorKind::InvalidData)?,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_storage_binds_the_origin_and_never_replaces_a_lost_key() {
        let root = tempfile::tempdir().unwrap();
        let origin = "https://chat.example";
        let storage = Storage::open(root.path(), origin).unwrap();
        let secret = Secret::new("a-test-secret-for-session-storage".to_owned());
        storage.save(origin, &secret).unwrap();
        let saved = fs::read(storage.0.join(SESSION)).unwrap();
        assert!(
            !saved
                .windows(secret.expose().len())
                .any(|bytes| bytes == secret.expose().as_bytes())
        );
        assert!(storage.load("https://elsewhere.example").is_err());
        assert_eq!(
            storage.load(origin).unwrap().unwrap().expose(),
            secret.expose()
        );
        fs::remove_file(storage.0.join(KEY)).unwrap();
        assert!(storage.save(origin, &secret).is_err());
        assert!(storage.load(origin).is_err());
        assert!(!storage.0.join(KEY).exists());
    }
}
