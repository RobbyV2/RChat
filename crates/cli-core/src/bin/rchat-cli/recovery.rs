//! Account recovery signs a fresh, account-bound challenge locally with the
//! same BIP39 account key as the web app. Never send the phrase to the site.
use super::{Client, Exit, Result, Secret, api, input, name, requests, secret};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use bip39::{Language, Mnemonic};
use rchat_crypto::{Suite, hash::Hash, kdf, sig::SigningKey};
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

pub(super) fn phrase_seed(phrase: &str) -> Result<Secret<[u8; 64]>> {
    if phrase.len() > 4096 {
        return Err(Exit::Usage);
    }
    let cleaned = Zeroizing::new(
        phrase
            .nfkd()
            .filter(|c| {
                !matches!(*c as u32,
                    0xad | 0x61c | 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x206f | 0xfeff
                )
            })
            .flat_map(char::to_lowercase)
            .collect::<String>(),
    );
    let mut expanded = Zeroizing::new(String::with_capacity(128));
    let language = Language::English;
    for token in cleaned
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|p| !p.is_empty())
    {
        let position = token.strip_suffix(['.', ')']).unwrap_or(token);
        if (1..=2).contains(&position.len()) && position.bytes().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let word = if language.find_word(token).is_some() {
            token
        } else if token.len() >= 4
            && let [full] = language.words_by_prefix(token)
        {
            *full
        } else {
            return Err(Exit::Usage);
        };
        if !expanded.is_empty() {
            expanded.push(' ');
        }
        expanded.push_str(word);
    }
    let words = Mnemonic::parse_in_normalized(language, &expanded).map_err(|_| Exit::Usage)?;
    if words.word_count() != 12 {
        return Err(Exit::Usage);
    }
    Ok(Secret::new(words.to_seed_normalized("")))
}

fn account_key(phrase: &str) -> Result<SigningKey> {
    let seed = phrase_seed(phrase)?;
    let derived = Zeroizing::new(
        kdf::hkdf(Hash::Sha256, seed.expose(), &[], b"rchat-account-v1", 32)
            .map_err(|_| Exit::Error)?,
    );
    Ok(SigningKey::from_seed(
        Suite::C1,
        derived.as_slice().try_into().map_err(|_| Exit::Error)?,
    ))
}

fn sign(key: &SigningKey, username: &str, challenge: &api::Challenge) -> Result<Secret<String>> {
    if challenge.username != username
        || username.contains('\0')
        || !URL_SAFE_NO_PAD
            .decode(&challenge.nonce)
            .is_ok_and(|nonce| nonce.len() == 32)
    {
        return Err(Exit::Refused);
    }
    let message = Zeroizing::new(format!(
        "rchat-recovery1\0recover\0{username}\0{}\0",
        challenge.nonce
    ));
    Ok(Secret::new(
        URL_SAFE_NO_PAD.encode(key.sign(message.as_bytes()).raw()),
    ))
}

pub(super) async fn prepare(
    client: &Client,
    username: &str,
) -> Result<(Secret<String>, Secret<String>, Secret<String>)> {
    let username = username.to_lowercase();
    eprintln!("Resetting the password signs out every other session on this account.");
    if input(&format!(
        "Type {} to reset its password on {}.",
        name(&username),
        client.origin()
    ))? != username
    {
        return Err(Exit::Cancelled);
    }
    let key = account_key(secret("Twelve-word backup phrase  ")?.expose()).inspect_err(|_| {
        eprintln!("Check the twelve words and their order.");
    })?;
    let password = secret("New account password  ")?;
    if password.expose() != secret("Repeat account password  ")?.expose() {
        eprintln!("The passwords do not match.");
        return Err(Exit::Usage);
    }
    let challenge = client
        .api()
        .challenge(&api::ChallengeReq {
            username: username.clone(),
        })
        .send()
        .await
        .map_err(requests::failure)?
        .value;
    if challenge.expires_at <= client.server_time_ms() / 1000 {
        return Err(Exit::Refused);
    }
    let signature = sign(&key, &username, &challenge)?;
    Ok((Secret::new(challenge.nonce), signature, password))
}

#[cfg(test)]
mod tests {
    use super::*;
    const PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    #[test]
    fn web_and_cli_derive_the_same_account_key_and_bind_proofs_to_the_account() {
        // Public account test vector in apps/web/app/lib/__tests__/backup_phrase.test.ts.
        let hex = "3ce6f2b19c948b2c6f3cc5d0f429bab3812866054615593caf48839dec55ca2f";
        let seed = std::array::from_fn(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap());
        let expected = SigningKey::from_seed(Suite::C1, &seed);
        let actual = account_key(&PHRASE.replace("about", "12) AB\u{200b}OU")).unwrap();
        let challenge = api::Challenge {
            username: "alice".into(),
            nonce: URL_SAFE_NO_PAD.encode([42u8; 32]),
            expires_at: 1000,
        };
        let message = ["rchat-recovery1", "recover", "alice", &challenge.nonce, ""].join("\0");
        let proof = sign(&actual, "alice", &challenge).unwrap();
        assert_eq!(
            proof.expose(),
            &URL_SAFE_NO_PAD.encode(expected.sign(message.as_bytes()).raw())
        );
        assert!(sign(&actual, "bob", &challenge).is_err());
        assert!(account_key(&PHRASE.replace("about", "abandon")).is_err());
        assert!(account_key(&PHRASE.replace("about", "ab")).is_err());
        assert!(account_key(&PHRASE.repeat(2)).is_err());
    }
}
