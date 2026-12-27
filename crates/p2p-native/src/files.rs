//! One sealed device record per verified block. The browser uses the same device-record
//! address. Native blocks stay sealed whichever rooms share the underlying file.
use crate::{IdentityStorage, blocking, local, vault::sync_parent};
use rchat_crypto::{hash::sha256, record::Version};
use rchat_p2p::{
    files::{blocks, metadata},
    host::Local,
    proto::{
        bytes::{bytes_of, hex},
        hashing::{BLOCK, HASH_PAGE, blob_root_of, block_count},
        rng::SystemRng,
    },
    store::{Table, sealed},
};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::PathBuf,
};
use tempfile::NamedTempFile;

/// Hash pages joined in block order, pinned to the advertised root and byte count.
pub struct Manifest {
    root: String,
    size: u64,
    hashes: Vec<u8>,
}

impl Manifest {
    pub fn new(root: &str, size: u64, hashes: Vec<u8>) -> Result<Self, Local> {
        if !blocks::fits(size)
            || hashes.len() as u64 != block_count(size) * 32
            || blob_root_of(size, &hashes) != root
        {
            return Err(Local::new("invalid P2P block hashes"));
        }
        Ok(Self {
            root: root.into(),
            size,
            hashes,
        })
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Store with the signed size and root to reopen encrypted blocks after a restart.
    pub fn hashes(&self) -> &[u8] {
        &self.hashes
    }

    pub(crate) fn page(&self, from: u32, limit: usize) -> Option<serde_json::Value> {
        if u64::from(from) >= block_count(self.size) {
            return None;
        }
        let start = from as usize / HASH_PAGE * HASH_PAGE * 32;
        metadata::page(self.size, &self.hashes[start..], from, limit)
    }

    fn block(&self, index: u32) -> Result<(usize, [u8; 32]), Local> {
        let length =
            blocks::length(self.size, index).ok_or_else(|| Local::new("invalid block number"))?;
        Ok((
            length as usize,
            self.hashes.as_chunks::<32>().0[index as usize],
        ))
    }
}

fn verify(bytes: &[u8], len: usize, hash: [u8; 32]) -> Result<(), Local> {
    if bytes.len() != len || sha256(bytes) != hash {
        return Err(Local::new("incorrect P2P block"));
    }
    Ok(())
}

impl IdentityStorage {
    /// Seal and index a file supplied in memory. For streaming transfers use
    /// put_block with the authenticated Manifest instead.
    pub async fn stage_file(&self, bytes: Vec<u8>) -> Result<Manifest, Local> {
        let (manifest, bytes) = blocking(move || {
            let size = bytes.len() as u64;
            let hashes: Vec<_> = bytes.chunks(BLOCK as usize).flat_map(sha256).collect();
            let root = blob_root_of(size, &hashes);
            Ok((Manifest::new(&root, size, hashes)?, bytes))
        })
        .await?;
        for (index, block) in bytes.chunks(BLOCK as usize).enumerate() {
            self.put_block(&manifest, index as u32, block.to_vec())
                .await?;
        }
        Ok(manifest)
    }

    // Lowercase hex keeps two distinct base64url roots distinct on case-insensitive disks.
    fn folder(&self, root: &str) -> Result<PathBuf, Local> {
        let id = bytes_of::<32>(root).ok_or_else(|| Local::new("invalid P2P file root"))?;
        Ok(self.vault.directory().join(format!("file-{}", hex(&id))))
    }

    /// A restarted transfer can request blocks in any order. Rewriting a verified part
    /// also migrates it to the current device key.
    pub async fn put_block(
        &self,
        file: &Manifest,
        index: u32,
        bytes: Vec<u8>,
    ) -> Result<(), Local> {
        let (len, hash) = file.block(index)?;
        let bytes = blocking(move || {
            verify(&bytes, len, hash)?;
            Ok(bytes)
        })
        .await?;
        let key = sealed::part_key(&file.root, index);
        let sealed = sealed::seal(
            &self.vault,
            &SystemRng,
            Table::BlobParts.name(),
            &key,
            "",
            bytes,
        )
        .await?;
        let folder = self.folder(&file.root)?;
        let lease = self.store.clone();
        blocking(move || {
            let _lease = lease;
            match fs::create_dir(&folder) {
                Ok(()) => sync_parent(&folder)?,
                Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
                Err(e) => return Err(local(e)),
            }
            let path = folder.join(index.to_string());
            let mut out = NamedTempFile::new_in(folder).map_err(local)?;
            out.write_all(&sealed).map_err(local)?;
            out.as_file().sync_all().map_err(local)?;
            out.persist(&path).map_err(local)?;
            sync_parent(&path)
        })
        .await
    }

    pub async fn read_block(&self, file: &Manifest, index: u32) -> Result<Option<Vec<u8>>, Local> {
        let (len, hash) = file.block(index)?;
        let path = self.folder(&file.root)?.join(index.to_string());
        let bytes = blocking(move || {
            let input = match File::open(path) {
                Ok(f) => f,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(local(e)),
            };
            let expected = len + Version::Device.overhead();
            let mut bytes = Vec::with_capacity(expected);
            input
                .take(expected as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(local)?;
            if bytes.len() != expected {
                return Err(Local::new("damaged P2P block"));
            }
            Ok(Some(bytes))
        })
        .await?;
        let Some(bytes) = bytes else { return Ok(None) };
        let key = sealed::part_key(&file.root, index);
        let plain = sealed::open(&self.vault, Table::BlobParts.name(), &key, "", &bytes)
            .await?
            .ok_or_else(|| Local::new("cannot open P2P block"))?;
        blocking(move || {
            verify(&plain, len, hash)?;
            Ok(Some(plain))
        })
        .await
    }

    pub async fn remove_file(&self, root: &str) -> Result<(), Local> {
        let folder = self.folder(root)?;
        let lease = self.store.clone();
        blocking(move || {
            let _lease = lease;
            match fs::remove_dir_all(&folder) {
                Ok(()) => sync_parent(&folder),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                Err(e) => Err(local(e)),
            }
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_p2p::proto::hashing::BLOCK;
    use tempfile::tempdir;

    #[tokio::test]
    async fn sparse_blocks_resume_rekey_and_drop_after_reopen() {
        let dir = tempdir().unwrap();
        let slot = dir.path().join("slot");
        let data = IdentityStorage::create(&slot).await.unwrap();
        let first = vec![1; BLOCK as usize];
        let tail = vec![2; 31];
        let hashes = [sha256(&first), sha256(&tail)].concat();
        let size = BLOCK + tail.len() as u64;
        let root = blob_root_of(size, &hashes);
        assert!(Manifest::new(&root, size + 1, hashes.clone()).is_err());
        let file = Manifest::new(&root, size, hashes).unwrap();
        data.put_block(&file, 1, tail.clone()).await.unwrap();
        assert!(data.read_block(&file, 0).await.unwrap().is_none());
        assert!(data.put_block(&file, 1, vec![0; 31]).await.is_err());
        assert!(data.put_block(&file, 2, vec![]).await.is_err());
        assert!(data.remove_file("../../").await.is_err());
        let path = data.folder(&root).unwrap().join("1");
        let wire = fs::read(&path).unwrap();
        assert_eq!(&wire[..2], &[0x52, 2]);
        assert_eq!(wire.len(), tail.len() + Version::Device.overhead());
        drop(data);
        let data = IdentityStorage::open(&slot).await.unwrap();
        let part = data.read_block(&file, 1).await.unwrap().unwrap();
        assert_eq!(part, tail);
        data.vault.rotate().await.unwrap();
        data.put_block(&file, 1, part).await.unwrap();
        data.vault.forget(1).await.unwrap();
        data.put_block(&file, 0, first.clone()).await.unwrap();
        assert_eq!(data.read_block(&file, 0).await.unwrap().unwrap(), first);
        assert_eq!(data.read_block(&file, 1).await.unwrap().unwrap(), tail);
        let mut corrupt = fs::read(&path).unwrap();
        corrupt[12] ^= 1;
        fs::write(&path, corrupt).unwrap();
        assert!(data.read_block(&file, 1).await.is_err());
        data.remove_file(&root).await.unwrap();
        assert!(data.read_block(&file, 0).await.unwrap().is_none());
        assert!(data.read_block(&file, 1).await.unwrap().is_none());
    }
}
