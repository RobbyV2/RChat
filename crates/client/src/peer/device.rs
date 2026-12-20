//! A slot stores secrets and the signed event log under the native vault.
//! Transfers use the same tagged rows and device rotation as the web client.
use super::*;
use rchat_p2p_native::{
    IdentityStorage,
    core::{
        host::Local,
        node::{contacts::State, hello},
        proto::{
            bytes::{b64u, bytes_of, from_b64u},
            canonical::canonical,
            handshake::Me,
            keys::{self, KeyPair},
            rng::{Rng, SystemRng},
        },
        store::{Key, Record, Store, Table, Write, sealed},
        transfer::{
            account, dump,
            section::{Cost, Opened, Policy},
        },
    },
};
use serde::{Serialize, de::DeserializeOwned};
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::{Zeroize, Zeroizing};

pub(super) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
type Row = (String, Value, Option<Value>);
pub(super) struct Device {
    pub ik: KeyPair,
    pub dk: KeyPair,
    pub storage: IdentityStorage,
    pub hello: Value,
    pub rows: Vec<Row>,
}
impl Drop for Device {
    fn drop(&mut self) {
        self.ik.sk.zeroize();
        self.dk.sk.zeroize();
        for (_, row, _) in self.rows.iter_mut().filter(|(table, _, _)| table == "self") {
            for key in ["ik", "dk"] {
                if let Value::String(seed) = &mut row[key]["sk"]["$b"] {
                    seed.zeroize();
                }
            }
        }
    }
}

fn key(pair: &KeyPair) -> Value {
    json!({"sk":{"$b":b64u(&pair.sk)},"pk":{"$b":b64u(&pair.pk)}})
}
fn fresh() -> KeyPair {
    KeyPair::from_seed(SystemRng.bytes())
}
fn pair(row: &Value, name: &str) -> Result<KeyPair> {
    Ok(KeyPair::from_seed(
        row[name]["sk"]["$b"]
            .as_str()
            .and_then(bytes_of)
            .ok_or(Error::Content)?,
    ))
}
fn create(mode: Start, limits: &limits::Local) -> Result<Vec<Row>> {
    let rows = match mode {
        Start::Create(name) => {
            let (ik, dk) = (fresh(), fresh());
            let at = now();
            let cert = keys::sign_cert(&ik, &dk.pk, at, "native").ok_or(Error::Content)?;
            let profile = keys::sign_profile(&ik, &name, at, None).ok_or(Error::Content)?;
            let me = json!({"id":"me","created":at,"ik":key(&ik),"dk":key(&dk),"profile":profile,
                "cert":cert,"certs":[cert],"revocations":[],"suffix":0});
            vec![("self".into(), me, None)]
        }
        Start::Import(section, pass) => {
            Policy::new(limits)
                .open(&section, pass.expose(), None)
                .map_err(|_| Error::Content)?
                .rows
        }
        Start::Paired(raw) => {
            let mut rows = Vec::new();
            dump::read(
                raw.expose(),
                limits.whole("transfer.dumpMax") as usize,
                |name, row, index| {
                    if account::transferable(name) {
                        rows.push((name.into(), row.clone(), index.cloned()));
                    }
                    Ok(())
                },
            )
            .map_err(|_| Error::Content)?;
            rows
        }
        Start::Open => return Err(Error::Storage),
    };
    Ok(rows)
}

async fn read<T: DeserializeOwned>(storage: &IdentityStorage, id: &str) -> Result<T> {
    let record = storage
        .store
        .read((Table::Meta, Key::text(id)))
        .await
        .map_err(storage_error)?
        .ok_or(Error::Storage)?;
    let wire = record
        .value()
        .as_str()
        .and_then(from_b64u)
        .ok_or(Error::Storage)?;
    let raw = Zeroizing::new(
        sealed::open(&storage.vault, "meta", id, "", &wire)
            .await
            .map_err(storage_error)?
            .ok_or(Error::Storage)?,
    );
    serde_json::from_slice(&raw).map_err(|_| Error::Storage)
}
fn storage_error(_: Local) -> Error {
    Error::Storage
}
async fn put(storage: &IdentityStorage, id: &str, payload: &impl Serialize) -> Result<Write> {
    let raw = serde_json::to_vec(payload).map_err(|_| Error::Encode)?;
    let wire = sealed::seal(&storage.vault, &SystemRng, "meta", id, "", raw)
        .await
        .map_err(storage_error)?;
    Ok(Write::Put(
        Record::new(Table::Meta, Key::text(id), json!(b64u(&wire))).map_err(storage_error)?,
    ))
}

impl Device {
    pub async fn start(path: PathBuf, mode: Start, limits: limits::Local) -> Result<Self> {
        let rotate = matches!(&mode, Start::Import(..) | Start::Paired(..));
        let mut storage = None;
        let mut rows: Vec<Row> = if matches!(mode, Start::Open) {
            let data = IdentityStorage::open(&path).await.map_err(storage_error)?;
            let rows = read(&data, "device").await?;
            storage = Some(data);
            rows
        } else {
            let policy = limits.clone();
            tokio::task::spawn_blocking(move || create(mode, &policy))
                .await
                .map_err(|_| Error::Peer)??
        };
        let mut selves = rows.iter_mut().filter(|(table, _, _)| table == "self");
        let (_, row, _) = selves.next().ok_or(Error::Content)?;
        if selves.next().is_some() || !account::tagged_valid(row) {
            return Err(Error::Content);
        }
        let ik = pair(row, "ik")?;
        let mut dk = pair(row, "dk")?;
        let max = limits.whole("node.helloCerts") as usize;
        if rotate {
            let next = fresh();
            let history = json!({"ik":ik.id(),"dk":dk.id(),"certs":row["certs"],"revocations":row["revocations"]});
            let update = account::rotate(&ik.sk, &next.pk, &history, now(), "native", max)
                .ok_or(Error::Content)?;
            for field in ["cert", "certs", "revocations"] {
                row[field] = update[field].clone();
            }
            row["dk"] = key(&next);
            row["suffix"] = 0.into();
            dk = next;
        }
        let hello = hello::Peer {
            state: Some(State::Mutual),
            ..Default::default()
        }
        .hello(
            &json!({"profile":row["profile"],"certs":row["certs"],"revs":row["revocations"]}),
            max,
        );
        let storage = if let Some(data) = storage {
            data
        } else {
            let data = IdentityStorage::create(path).await.map_err(storage_error)?;
            data.store
                .write(vec![
                    put(&data, "device", &rows).await?,
                    put(&data, "length", &0).await?,
                ])
                .await
                .map_err(storage_error)?;
            data
        };
        Ok(Self {
            ik,
            dk,
            storage,
            hello,
            rows,
        })
    }

    pub fn me(&self, peer: String) -> Me {
        Me {
            peer,
            dk: self.dk.clone(),
            cert: self.hello["certs"][0].clone(),
            hybrid: Some((
                keys::upgrade_statement(&self.ik.sk),
                keys::sign_hcert(&self.ik, &self.dk),
            )),
        }
    }

    pub fn public(&self, host: &str) -> Result<Public> {
        let id = self.ik.id();
        let card = json!({"v":1,"ik":id,"sig_host":host,"name":self.hello["profile"]["name"],"certs":[self.hello["certs"][0]]});
        let raw = canonical(&card).ok_or(Error::Content)?;
        let code = format!("{}{}", card::PREFIX, b64u(&card::store_raw(raw.as_bytes())));
        Ok(Public {
            id,
            device: self.dk.id(),
            card: code,
        })
    }

    pub async fn length(&self) -> Result<u64> {
        read(&self.storage, "length").await
    }
    pub async fn entry<T: DeserializeOwned>(&self, n: u64) -> Result<T> {
        read(&self.storage, &format!("log/{n}")).await
    }
    pub async fn append(&self, n: u64, entry: &impl Serialize) -> Result<()> {
        self.storage
            .store
            .write(vec![
                put(&self.storage, &format!("log/{n}"), entry).await?,
                put(&self.storage, "length", &n).await?,
            ])
            .await
            .map_err(storage_error)
    }
    pub fn export(&self, pass: Secret<String>, mut rows: Vec<Row>, answer: Reply<Value>) {
        // A native edit supersedes the matching imported row. Keep opaque
        // transfer data without rescanning the entire transcript per event.
        fn key(row: &Row) -> Option<(&str, &str)> {
            let field = match row.0.as_str() {
                "contacts" => "ik",
                "rooms" | "events" => "id",
                _ => return None,
            };
            Some((&row.0, row.1[field].as_str()?))
        }
        // A device move updates the remote's certificates, but does not
        // reset a local contact name, verification or browser preferences.
        let contacts: std::collections::HashMap<_, _> = self
            .rows
            .iter()
            .filter(|row| row.0 == "contacts")
            .filter_map(|row| Some((row.1["ik"].as_str()?, row.1.as_object()?)))
            .collect();
        for (table, row, _) in &mut rows {
            if table == "contacts"
                && let Some(previous) = row["ik"].as_str().and_then(|ik| contacts.get(ik))
            {
                for (field, value) in *previous {
                    if !matches!(
                        field.as_str(),
                        "ik" | "host" | "state" | "ignored" | "certs" | "revocations" | "name"
                    ) && (field != "intros" || value.is_array())
                    {
                        row[field] = value.clone();
                    }
                }
            }
        }
        let updated: std::collections::HashSet<_> = rows.iter().filter_map(key).collect();
        let preserved: Vec<_> = self
            .rows
            .iter()
            .filter(|original| key(original).is_none_or(|key| !updated.contains(&key)))
            .cloned()
            .collect();
        rows.extend(preserved);
        tokio::task::spawn_blocking(move || {
            let _ = answer.send(export(pass, rows));
        });
    }
}
fn export(pass: Secret<String>, rows: Vec<Row>) -> Result<Value> {
    let policy = limits::registry().local([]);
    if pass.expose().chars().count() < policy.whole("transfer.passMin") as usize {
        return Err(Error::Content);
    }
    let head = dump::Header::new(&b64u(&SystemRng.bytes::<16>()), now() as u64)
        .map_err(|_| Error::Encode)?;
    let opened = Opened {
        head,
        rows,
        files_key: None,
    };
    Ok(Policy::new(&policy)
        .seal(
            &SystemRng,
            pass.expose(),
            Cost::device(&policy, false),
            &opened,
            false,
        )
        .map_err(|_| Error::Encode)?
        .section)
}
