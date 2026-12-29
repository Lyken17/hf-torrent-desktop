//! Map torrent file indices to private staging files or verified, read-only blobs.
//! rqbit must never truncate a shared file, even when repairing a cross-file piece.
use std::{
    fs::{File, OpenOptions},
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::RwLock,
};

use anyhow::{Context, Result, ensure};
use librqbit::{
    ManagedTorrentShared, TorrentMetadata,
    storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage},
};

use crate::hub::Snapshot;

#[derive(Clone)]
pub struct DataFile {
    pub path: PathBuf,
    pub read_only: bool,
}

#[derive(Clone)]
pub struct Files {
    pub root: PathBuf,
    pub entries: Vec<DataFile>,
}

impl Files {
    pub fn blobs(snapshot: &Snapshot, root: &Path) -> Self {
        let blobs = root.join("blobs");
        Self {
            root: root.into(),
            entries: snapshot
                .files
                .iter()
                .map(|f| DataFile {
                    path: blobs.join(&f.sha256),
                    read_only: true,
                })
                .collect(),
        }
    }

    pub fn in_dir(snapshot: &Snapshot, root: &Path, read_only: bool) -> Self {
        Self {
            root: root.into(),
            entries: snapshot
                .files
                .iter()
                .map(|f| DataFile {
                    path: root.join(&f.path),
                    read_only,
                })
                .collect(),
        }
    }
}

pub struct Storage(RwLock<Vec<(File, bool)>>);

impl StorageFactory for Files {
    type Storage = Storage;

    fn create(&self, _: &ManagedTorrentShared, metadata: &TorrentMetadata) -> Result<Storage> {
        ensure!(
            self.entries.len() == metadata.file_infos.len(),
            "Unexpected torrent file count"
        );
        let mut files = Vec::new();
        for entry in &self.entries {
            let file = OpenOptions::new()
                .read(true)
                .write(!entry.read_only)
                .create(!entry.read_only)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&entry.path)?;
            let meta = file.metadata()?;
            ensure!(
                meta.is_file() && (entry.read_only || meta.nlink() == 1),
                "Unsafe torrent file"
            );
            files.push((file, entry.read_only));
        }
        Ok(Storage(RwLock::new(files)))
    }

    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

impl TorrentStorage for Storage {
    fn init(&mut self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> Result<()> {
        Ok(())
    }

    fn pread_exact(&self, index: usize, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.0
            .read()
            .unwrap()
            .get(index)
            .context("Unknown torrent file")?
            .0
            .read_exact_at(buf, offset)?;
        Ok(())
    }

    fn pwrite_all(&self, index: usize, offset: u64, buf: &[u8]) -> Result<()> {
        let files = self.0.read().unwrap();
        let (file, read_only) = files.get(index).context("Unknown torrent file")?;
        // v1 pieces can include part of an already verified file. rqbit verifies
        // the assembled piece by reading the unchanged bytes from disk.
        if !read_only {
            file.write_all_at(buf, offset)?;
        }
        Ok(())
    }

    fn ensure_file_length(&self, index: usize, length: u64) -> Result<()> {
        let files = self.0.read().unwrap();
        let (file, read_only) = files.get(index).context("Unknown torrent file")?;
        if *read_only {
            ensure!(
                file.metadata()?.len() == length,
                "Cached weight changed size"
            );
        } else {
            file.set_len(length)?;
        }
        Ok(())
    }

    fn take(&self) -> Result<Box<dyn TorrentStorage>> {
        let files = std::mem::take(&mut *self.0.write().unwrap());
        Ok(Box::new(Self(RwLock::new(files))))
    }

    // Only the transfer worker owns staging files. Removing a torrent retains its data.
    fn remove_file(&self, _: usize, _: &Path) -> Result<()> {
        Ok(())
    }
    fn remove_directory_if_empty(&self, _: &Path) -> Result<()> {
        Ok(())
    }
}
