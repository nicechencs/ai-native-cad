use std::{
    borrow::Cow,
    collections::{BTreeSet, HashSet},
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::{
        RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::{ContainerError, FileIdentity, SHARDED_ENTRY_GRAPH_PATH};

use super::{GRAPHS_DIR, directory_shards, optional_io};

pub(crate) static DIRECTORY_IO: RwLock<()> = RwLock::new(());

pub(crate) fn poisoned() -> ContainerError {
    io::Error::other("a directory storage operation panicked").into()
}

/// Prepare replacements and backups before updating any live project file.
pub(super) fn commit<'a>(
    root: &Path,
    entries: impl IntoIterator<Item = (PathBuf, Option<Cow<'a, [u8]>>)>,
) -> Result<(), ContainerError> {
    fs::create_dir_all(root)?;
    let mut stage = Stage::new(root)?;
    let entries: Vec<_> = entries.into_iter().collect();
    let write_paths: BTreeSet<_> = entries
        .iter()
        .filter(|(_, bytes)| bytes.is_some())
        .map(|(path, _)| path.clone())
        .collect();
    let mut changes = Vec::new();
    let mut old_shards = BTreeSet::new();
    let mut moved_shards = HashSet::new();
    if write_paths.contains(&root.join(SHARDED_ENTRY_GRAPH_PATH)) {
        // Compare exact directory entries so a spelling-only change still removes the old name.
        // Moving stale shards first lets the replacement install its requested spelling on NTFS.
        for name in directory_shards(root)? {
            let target = root.join(name);
            if !write_paths.contains(&target) {
                moved_shards.insert(FileIdentity::from_path(&target)?);
                changes.push(Change {
                    target: target.clone(),
                    replacement: None,
                    backup: Some(stage.path.join(format!(".tmp-case-{}", changes.len()))),
                });
            }
            old_shards.insert(target);
        }
    }
    let graphs_dir = root.join(GRAPHS_DIR);
    for (target, bytes) in entries {
        if bytes.is_none() && old_shards.contains(&target) {
            continue;
        }
        // A new spelling may resolve to a stale shard until the preceding move runs.
        let follows_stale_shard = bytes.is_some()
            && target.parent() == Some(graphs_dir.as_path())
            && !old_shards.contains(&target)
            && !moved_shards.is_empty()
            && optional_io(FileIdentity::from_path(&target))?
                .is_some_and(|id| moved_shards.contains(&id));
        changes.push(Change::prepare(
            &stage.path,
            changes.len(),
            target,
            bytes.as_deref(),
            follows_stale_shard,
        )?);
    }

    for (index, change) in changes.iter().enumerate() {
        if let Err(save_error) = change.apply() {
            let mut rollback_error = None;
            for applied in changes[..index].iter().rev() {
                if let Err(error) = applied.rollback() {
                    rollback_error.get_or_insert(error);
                }
            }
            if let Some(error) = rollback_error {
                stage.clean_up = false;
                return Err(io::Error::other(format!(
                    "directory save failed ({save_error}) and could not roll back ({error}); backups are in {}",
                    stage.path.display()
                ))
                .into());
            }
            return Err(save_error.into());
        }
    }
    Ok(())
}

struct Change {
    target: PathBuf,
    replacement: Option<PathBuf>,
    backup: Option<PathBuf>,
}

impl Change {
    fn prepare(
        stage: &Path,
        index: usize,
        target: PathBuf,
        bytes: Option<&[u8]>,
        follows_stale_shard: bool,
    ) -> io::Result<Self> {
        let replacement = if let Some(bytes) = bytes {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let replacement = stage.join(format!("{index}.new"));
            fs::write(&replacement, bytes)?;
            Some(replacement)
        } else {
            None
        };
        let backup = if follows_stale_shard {
            None
        } else {
            match fs::symlink_metadata(&target) {
                Ok(_) => {
                    let backup = stage.join(format!("{index}.backup"));
                    if replacement.is_some() && fs::hard_link(&target, &backup).is_err() {
                        fs::copy(&target, &backup)?;
                    }
                    Some(backup)
                }
                Err(error) if error.kind() == ErrorKind::NotFound && replacement.is_some() => None,
                Err(error) => return Err(error),
            }
        };
        Ok(Self {
            target,
            replacement,
            backup,
        })
    }

    fn apply(&self) -> io::Result<()> {
        match &self.replacement {
            Some(path) => fs::rename(path, &self.target),
            None => fs::rename(
                &self.target,
                self.backup.as_ref().expect("removal has a backup path"),
            ),
        }
    }

    fn rollback(&self) -> io::Result<()> {
        match &self.backup {
            Some(path) => fs::rename(path, &self.target),
            None => fs::remove_file(&self.target),
        }
    }
}

struct Stage {
    path: PathBuf,
    clean_up: bool,
}

impl Stage {
    fn new(root: &Path) -> io::Result<Self> {
        static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);
        loop {
            let id = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!(".aicad-stage-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => {
                    return Ok(Self {
                        path,
                        clean_up: true,
                    });
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if self.clean_up {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}
