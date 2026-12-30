// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The components a host was given, checked against their SHA-256, and their compiled code, kept on disk: a component is
// compiled once for each engine (wasmtime's version and configuration) and SHA-256, and loaded from the cache after.
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use wasmtime::component::Component;
use wasmtime::{Engine, Result, bail};

/// Why a component was not taken: its bytes are not those its SHA-256 names.
pub const SHA256_MISMATCH: &str = "component の SHA-256 が合いません。";

/// The SHA-256 of `bytes`, as 64 lowercase hex digits.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Whether `s` can name a component: 64 lowercase hex digits.
pub fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Fails unless `bytes` are those `sha256` names.
pub fn verify(bytes: &[u8], sha256: &str) -> Result<()> {
    if sha256_hex(bytes) != sha256 {
        bail!("{SHA256_MISMATCH}");
    }
    Ok(())
}

/// Components and their compiled code, under one folder: `<sha256>.wasm` (as given), and
/// `compiled/<engine>/<sha256>.cwasm`.
pub struct ComponentCache {
    dir: PathBuf,
}

/// A component, and whether it was compiled now (rather than loaded from the cache).
pub struct Loaded {
    pub component: Component,
    pub compiled: bool,
}

impl ComponentCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Where the component of `sha256` is kept as it was given.
    pub fn wasm_path(&self, sha256: &str) -> PathBuf {
        self.dir.join(format!("{sha256}.wasm"))
    }

    /// The bytes of the component of `sha256` that were kept, checked again; none when they are not there (or no
    /// longer right, when they are dropped).
    pub fn kept(&self, sha256: &str) -> Option<Vec<u8>> {
        let path = self.wasm_path(sha256);
        let bytes = std::fs::read(&path).ok()?;
        if verify(&bytes, sha256).is_err() {
            let _ = std::fs::remove_file(&path);
            return None;
        }
        Some(bytes)
    }

    /// Keeps `bytes`, once checked against `sha256`.
    pub fn keep(&self, sha256: &str, bytes: &[u8]) -> Result<()> {
        if !is_sha256(sha256) {
            bail!("SHA-256 の形が正しくありません。");
        }
        verify(bytes, sha256)?;
        write_atomic(&self.wasm_path(sha256), bytes)
    }

    pub(crate) fn compiled_path(&self, engine: &Engine, sha256: &str) -> PathBuf {
        let mut h = DefaultHasher::new();
        engine.precompile_compatibility_hash().hash(&mut h);
        self.dir
            .join("compiled")
            .join(format!("{:016x}", h.finish()))
            .join(format!("{sha256}.cwasm"))
    }

    /// The component of `sha256` from its compiled code in the cache; None when `engine` has not compiled it before.
    pub fn load_compiled(&self, engine: &Engine, sha256: &str) -> Option<Component> {
        if !self.has_compiled(engine, sha256) {
            return None;
        }
        let compiled = self.compiled_path(engine, sha256);
        // SAFETY: the file is one this cache wrote with Component::serialize for an engine of the same version and
        // configuration (its folder), in a folder of the host's own; deserialize_file checks that it is one.
        let component = unsafe { Component::deserialize_file(engine, &compiled) };
        if component.is_err() {
            // Broken (cut short when the host stopped, say): compiled again.
            let _ = std::fs::remove_file(&compiled);
        }
        component.ok()
    }

    /// The component of `sha256` for `engine`: its compiled code from the cache when this engine compiled it before,
    /// else compiled from `bytes` (checked against `sha256` first) and kept. A host compiles in turn (Turns::load).
    pub fn load(&self, engine: &Engine, sha256: &str, bytes: &[u8]) -> Result<Loaded> {
        if !is_sha256(sha256) {
            bail!("SHA-256 の形が正しくありません。");
        }
        if let Some(component) = self.load_compiled(engine, sha256) {
            return Ok(Loaded {
                component,
                compiled: false,
            });
        }
        let compiled = self.compiled_path(engine, sha256);
        verify(bytes, sha256)?;
        let component = Component::new(engine, bytes)?;
        if let Ok(code) = component.serialize() {
            let _ = write_atomic(&compiled, &code);
        }
        Ok(Loaded {
            component,
            compiled: true,
        })
    }

    /// Whether the compiled code of `sha256` for `engine` is in the cache: then `load` needs no bytes.
    pub fn has_compiled(&self, engine: &Engine, sha256: &str) -> bool {
        is_sha256(sha256) && self.compiled_path(engine, sha256).is_file()
    }
}

/// Writes `bytes` to `path` through a file beside it, so that no one reads it half written.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("/"));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: &str = "(component)";

    fn engine() -> Engine {
        Engine::new(&crate::engine::config()).unwrap()
    }

    #[test]
    fn a_component_whose_sha256_does_not_match_is_not_taken() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ComponentCache::new(dir.path());
        let bytes = EMPTY.as_bytes().to_vec();
        let wrong = sha256_hex(b"something else");
        let e = cache.load(&engine(), &wrong, &bytes).err().unwrap();
        assert_eq!(e.to_string(), SHA256_MISMATCH);
        assert!(cache.keep(&wrong, &bytes).is_err());
        assert!(!cache.wasm_path(&wrong).exists());
        assert!(cache.load(&engine(), "abc", &bytes).is_err());
    }

    // 完了の条件 10: the second time, the component of the same hash is loaded from the cache without compiling.
    #[test]
    fn the_same_hash_is_compiled_once_and_loaded_from_the_cache_after() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ComponentCache::new(dir.path());
        let engine = engine();
        let bytes = EMPTY.as_bytes().to_vec();
        let sha = sha256_hex(&bytes);
        cache.keep(&sha, &bytes).unwrap();
        assert_eq!(cache.kept(&sha), Some(bytes.clone()));
        assert!(!cache.has_compiled(&engine, &sha));
        assert!(cache.load(&engine, &sha, &bytes).unwrap().compiled);
        assert!(cache.has_compiled(&engine, &sha));
        // Another cache over the same folder: a host started again.
        let again = ComponentCache::new(dir.path());
        assert!(!again.load(&engine, &sha, &[]).unwrap().compiled);
    }
}
