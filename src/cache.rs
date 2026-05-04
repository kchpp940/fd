use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::filetypes::FileTypes;

const CACHE_VERSION: u32 = 1;
const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct FileTypesSnapshot {
    pub files: bool,
    pub directories: bool,
    pub symlinks: bool,
    pub block_devices: bool,
    pub char_devices: bool,
    pub sockets: bool,
    pub pipes: bool,
    pub executables_only: bool,
    pub empty_only: bool,
}

impl From<&FileTypes> for FileTypesSnapshot {
    fn from(ft: &FileTypes) -> Self {
        Self {
            files: ft.files,
            directories: ft.directories,
            symlinks: ft.symlinks,
            block_devices: ft.block_devices,
            char_devices: ft.char_devices,
            sockets: ft.sockets,
            pipes: ft.pipes,
            executables_only: ft.executables_only,
            empty_only: ft.empty_only,
        }
    }
}

impl Default for FileTypesSnapshot {
    fn default() -> Self {
        Self {
            files: false,
            directories: false,
            symlinks: false,
            block_devices: false,
            char_devices: false,
            sockets: false,
            pipes: false,
            executables_only: false,
            empty_only: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub version: u32,
    pub root_paths: Vec<PathBuf>,
    pub patterns: Vec<String>,
    pub case_sensitive: bool,
    pub ignore_hidden: bool,
    pub read_fdignore: bool,
    pub read_vcsignore: bool,
    pub read_parent_ignore: bool,
    pub read_global_ignore: bool,
    pub require_git_to_read_vcsignore: bool,
    pub follow_links: bool,
    pub one_file_system: bool,
    pub max_depth: Option<usize>,
    pub min_depth: Option<usize>,
    pub prune: bool,
    pub file_types: Option<FileTypesSnapshot>,
    pub exclude_patterns: Vec<String>,
    pub ignore_files: Vec<PathBuf>,
    pub ignore_contain: Vec<String>,
    pub full_path: bool,
}

impl Default for CacheKey {
    fn default() -> Self {
        Self {
            version: CACHE_VERSION,
            root_paths: Vec::new(),
            patterns: Vec::new(),
            case_sensitive: false,
            ignore_hidden: true,
            read_fdignore: true,
            read_vcsignore: true,
            read_parent_ignore: true,
            read_global_ignore: true,
            require_git_to_read_vcsignore: true,
            follow_links: false,
            one_file_system: false,
            max_depth: None,
            min_depth: None,
            prune: false,
            file_types: None,
            exclude_patterns: Vec::new(),
            ignore_files: Vec::new(),
            ignore_contain: Vec::new(),
            full_path: false,
        }
    }
}

impl CacheKey {
    pub fn compute_hash(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.hash(&mut hasher);
        hasher.finish()
    }

    pub fn cache_file_name(&self) -> String {
        format!("fd_cache_{:016x}.json", self.compute_hash())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorySnapshot {
    pub path: PathBuf,
    pub modified_time: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheData {
    pub key: CacheKey,
    pub created_at: u64,
    pub ttl_seconds: u64,
    pub root_snapshots: Vec<DirectorySnapshot>,
    pub paths: Vec<PathBuf>,
}

impl CacheData {
    pub fn new(key: CacheKey, paths: Vec<PathBuf>) -> Self {
        let created_at = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let root_snapshots = key
            .root_paths
            .iter()
            .filter_map(|path| {
                path.metadata().ok().and_then(|meta| {
                    meta.modified().ok().map(|mtime| {
                        let modified_time = mtime
                            .duration_since(SystemTime::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs();
                        DirectorySnapshot {
                            path: path.clone(),
                            modified_time,
                        }
                    })
                })
            })
            .collect();

        Self {
            key,
            created_at,
            ttl_seconds: DEFAULT_CACHE_TTL.as_secs(),
            root_snapshots,
            paths,
        }
    }

    pub fn is_expired(&self) -> bool {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        now > self.created_at + self.ttl_seconds
    }

    pub fn has_directory_changed(&self) -> bool {
        for snapshot in &self.root_snapshots {
            if let Ok(meta) = snapshot.path.metadata() {
                if let Ok(current_mtime) = meta.modified() {
                    let current_secs = current_mtime
                        .duration_since(SystemTime::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    if current_secs != snapshot.modified_time {
                        return true;
                    }
                }
            } else {
                return true;
            }
        }
        false
    }

    pub fn is_valid(&self, current_key: &CacheKey) -> bool {
        if self.key.version != current_key.version {
            return false;
        }
        if self.key != *current_key {
            return false;
        }
        if self.is_expired() {
            return false;
        }
        if self.has_directory_changed() {
            return false;
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct CacheManager {
    cache_dir: PathBuf,
    enabled: bool,
}

impl CacheManager {
    pub fn new(cache_dir: PathBuf, enabled: bool) -> Self {
        Self { cache_dir, enabled }
    }

    pub fn default_cache_dir() -> Option<PathBuf> {
        etcetera::choose_base_strategy()
            .ok()
            .map(|base| base.cache_dir().join("fd"))
    }

    pub fn clear(cache_dir: Option<&Path>) -> std::io::Result<()> {
        let cache_dir = cache_dir
            .map(|p| p.to_path_buf())
            .or_else(Self::default_cache_dir)
            .unwrap_or_else(|| PathBuf::from("/tmp/fd_cache"));

        if !cache_dir.exists() {
            return Ok(());
        }

        for entry in std::fs::read_dir(&cache_dir)? {
            if let Ok(entry) = entry {
                let path = entry.path();
                if path.is_file()
                    && path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("fd_cache_"))
                {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }

        Ok(())
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    fn ensure_cache_dir(&self) -> std::io::Result<()> {
        if !self.cache_dir.exists() {
            std::fs::create_dir_all(&self.cache_dir)?;
        }
        Ok(())
    }

    pub fn get(&self, key: &CacheKey) -> Option<CacheData> {
        if !self.enabled {
            return None;
        }

        let cache_file = self.cache_dir.join(key.cache_file_name());
        if !cache_file.exists() {
            return None;
        }

        let content = match std::fs::read_to_string(&cache_file) {
            Ok(c) => c,
            Err(_) => return None,
        };

        let data: CacheData = match serde_json::from_str(&content) {
            Ok(d) => d,
            Err(_) => {
                let _ = std::fs::remove_file(&cache_file);
                return None;
            }
        };

        if data.is_valid(key) {
            Some(data)
        } else {
            let _ = std::fs::remove_file(&cache_file);
            None
        }
    }

    pub fn set(&self, key: &CacheKey, paths: Vec<PathBuf>) -> std::io::Result<()> {
        if !self.enabled {
            return Ok(());
        }

        self.ensure_cache_dir()?;

        let data = CacheData::new(key.clone(), paths);
        let cache_file = self.cache_dir.join(key.cache_file_name());

        let temp_file = cache_file.with_extension("tmp");
        let json = serde_json::to_string_pretty(&data)?;

        std::fs::write(&temp_file, json)?;
        std::fs::rename(&temp_file, &cache_file)?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cache_key_hash_consistency() {
        let key1 = CacheKey {
            version: CACHE_VERSION,
            root_paths: vec![PathBuf::from("/test")],
            patterns: vec!["foo".to_string()],
            ..Default::default()
        };

        let key2 = CacheKey {
            version: CACHE_VERSION,
            root_paths: vec![PathBuf::from("/test")],
            patterns: vec!["foo".to_string()],
            ..Default::default()
        };

        assert_eq!(key1.compute_hash(), key2.compute_hash());
    }

    #[test]
    fn test_cache_key_different_patterns() {
        let key1 = CacheKey {
            version: CACHE_VERSION,
            root_paths: vec![PathBuf::from("/test")],
            patterns: vec!["foo".to_string()],
            ..Default::default()
        };

        let key2 = CacheKey {
            version: CACHE_VERSION,
            root_paths: vec![PathBuf::from("/test")],
            patterns: vec!["bar".to_string()],
            ..Default::default()
        };

        assert_ne!(key1.compute_hash(), key2.compute_hash());
    }

    #[test]
    fn test_cache_data_expired() {
        let key = CacheKey::default();
        let mut data = CacheData::new(key, Vec::new());
        data.created_at = 0;
        data.ttl_seconds = 1;
        assert!(data.is_expired());
    }
}
