//! Local filesystem adapter implementing `core_model::FileSystemSource`.

use async_trait::async_trait;
use bytes::Bytes;
use core_model::{FileSystemSource, RemoteEntry, SourceError, SourceId, SourceKind};
use std::io::SeekFrom;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

pub struct LocalSource {
    id: SourceId,
    root: PathBuf,
}

impl LocalSource {
    pub fn new(id: SourceId, root: impl Into<PathBuf>) -> Self {
        Self {
            id,
            root: root.into(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Safely resolve a logical path relative to `root`, preventing path traversal.
    fn resolve(&self, logical_path: &str) -> Result<PathBuf, SourceError> {
        let trimmed = logical_path.trim_start_matches(['/', '\\']);
        let mut full = self.root.clone();
        for comp in Path::new(trimmed).components() {
            match comp {
                Component::Normal(p) => full.push(p),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(SourceError::InvalidConfig(format!(
                        "illegal path traversal in '{logical_path}'"
                    )));
                }
            }
        }
        Ok(full)
    }

    fn to_logical_path(&self, full: &Path) -> String {
        let rel = full.strip_prefix(&self.root).unwrap_or(full);
        let joined = rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        format!("/{joined}")
    }
}

#[async_trait]
impl FileSystemSource for LocalSource {
    fn source_id(&self) -> &SourceId {
        &self.id
    }

    fn kind(&self) -> SourceKind {
        SourceKind::Local
    }

    async fn test_connection(&self) -> Result<(), SourceError> {
        let meta = fs::metadata(&self.root)
            .await
            .map_err(|e| SourceError::NotFound(format!("{}: {e}", self.root.display())))?;
        if !meta.is_dir() {
            return Err(SourceError::InvalidConfig(format!(
                "{} is not a directory",
                self.root.display()
            )));
        }
        Ok(())
    }

    async fn list_dir(&self, path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
        let dir_path = self.resolve(path)?;
        let mut rd = fs::read_dir(&dir_path)
            .await
            .map_err(|e| SourceError::Io(e.to_string()))?;
        let mut entries = Vec::new();
        while let Some(entry) = rd
            .next_entry()
            .await
            .map_err(|e| SourceError::Io(e.to_string()))?
        {
            let full = entry.path();
            let meta = match entry.metadata().await {
                Ok(m) => m,
                Err(_) => continue,
            };
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64);
            entries.push(RemoteEntry {
                path: self.to_logical_path(&full),
                name: entry.file_name().to_string_lossy().into_owned(),
                is_dir: meta.is_dir(),
                size: if meta.is_file() {
                    Some(meta.len())
                } else {
                    None
                },
                etag: None,
                mtime,
                content_type: None,
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
        let full = self.resolve(path)?;
        let meta = fs::metadata(&full)
            .await
            .map_err(|e| SourceError::NotFound(format!("{path}: {e}")))?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        let name = full
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(RemoteEntry {
            path: self.to_logical_path(&full),
            name,
            is_dir: meta.is_dir(),
            size: if meta.is_file() {
                Some(meta.len())
            } else {
                None
            },
            etag: None,
            mtime,
            content_type: None,
        })
    }

    async fn read_range(&self, path: &str, offset: u64, len: u64) -> Result<Bytes, SourceError> {
        let full = self.resolve(path)?;
        let mut file = fs::File::open(&full)
            .await
            .map_err(|e| SourceError::NotFound(format!("{path}: {e}")))?;
        file.seek(SeekFrom::Start(offset))
            .await
            .map_err(|e| SourceError::Io(e.to_string()))?;
        let mut buf = vec![0u8; len as usize];
        let mut total = 0usize;
        while total < buf.len() {
            let n = file
                .read(&mut buf[total..])
                .await
                .map_err(|e| SourceError::Io(e.to_string()))?;
            if n == 0 {
                break;
            }
            total += n;
        }
        buf.truncate(total);
        Ok(Bytes::from(buf))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn test_local_source_list_and_range() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("song.flac"), b"0123456789ABCDEF").unwrap();
        let src = LocalSource::new(SourceId::new(), dir.path());
        src.test_connection().await.unwrap();
        let list = src.list_dir("/").await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].path, "/song.flac");
        let slice = src.read_range("/song.flac", 4, 6).await.unwrap();
        assert_eq!(&slice[..], b"456789");
    }
}
