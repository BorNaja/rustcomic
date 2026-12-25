//! Files kept in the cache directory, named by a hash of what they were fetched from.

use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

/// FNV-1a: the same in every build, unlike the hasher of the standard library
fn hash(key: &str) -> u64 {
    key.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

#[derive(Debug, Clone)]
pub struct DiskCache {
    pub dir: PathBuf,
    pub extension: &'static str,
}

impl DiskCache {
    pub fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{:016x}.{}", hash(key), self.extension))
    }

    /// The bytes stored for `key`. With a `ttl`, only if written that recently;
    /// without one, a hit counts as a use, so that it is evicted late.
    pub fn read(&self, key: &str, ttl: Option<Duration>) -> Option<Vec<u8>> {
        let path = self.path(key);
        if let Some(ttl) = ttl {
            let age = fs::metadata(&path).ok()?.modified().ok()?.elapsed().unwrap_or_default();
            if age > ttl {
                return None;
            }
        }
        let bytes = fs::read(&path).ok()?;
        if ttl.is_none() {
            let _ = File::options().write(true).open(&path).and_then(|f| f.set_modified(SystemTime::now()));
        }
        Some(bytes)
    }

    /// Written whole or not at all. A cache that cannot be written is no error.
    pub fn write(&self, key: &str, bytes: &[u8]) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = self.dir.join(format!("{}-{n}.tmp", std::process::id()));
        let written = fs::create_dir_all(&self.dir)
            .and_then(|()| fs::write(&temp, bytes))
            .and_then(|()| fs::rename(&temp, self.path(key)));
        if written.is_err() {
            let _ = fs::remove_file(&temp);
        }
    }

    pub fn remove(&self, key: &str) {
        let _ = fs::remove_file(self.path(key));
    }

    /// Delete the files used longest ago until at most `max` bytes are left
    pub fn evict(&self, max: u64) {
        let Ok(entries) = fs::read_dir(&self.dir) else { return };
        let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == self.extension || x == "tmp"))
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                Some((meta.modified().ok()?, meta.len(), e.path()))
            })
            .collect();
        files.sort_by_key(|f| std::cmp::Reverse(f.0));
        let mut kept = 0;
        for (_, size, path) in files {
            kept += size;
            if kept > max {
                let _ = fs::remove_file(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::tests::temp_dir;

    #[test]
    fn eviction_keeps_the_newest_files() {
        let cache = DiskCache { dir: temp_dir(), extension: "img" };
        let age = |key: &str, secs| {
            let time = SystemTime::now() - Duration::from_secs(secs);
            File::options().write(true).open(cache.path(key)).unwrap().set_modified(time).unwrap();
        };
        for (key, secs) in [("old", 300), ("mid", 200), ("new", 100)] {
            cache.write(key, &[0; 10]);
            age(key, secs);
        }
        // A read makes the oldest the newest
        assert!(cache.read("old", None).is_some());
        cache.evict(25);
        let left = ["old", "mid", "new"].map(|k| cache.path(k).exists());
        assert_eq!(left, [true, false, true]);
        // An expired entry is a miss
        assert!(cache.read("new", Some(Duration::from_secs(10))).is_none());
        fs::remove_dir_all(&cache.dir).unwrap();
    }
}
